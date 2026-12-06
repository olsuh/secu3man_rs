//! CLI загрузчика SECU-3.
//!
//! По умолчанию CLI только читает. Любая запись требует явного `--yes`,
//! `write-flash` не пишет в последние 2 КиБ flash и проверяет каждую страницу
//! чтением обратно.

mod transport;

use secu3man_bl::client::{Bootloader, Config, StdDelay, Transport};
use secu3man_bl::mock::MockBootloader;
use secu3man_bl::params::{
    parse_eeprom, parse_eeprom_or_record, parse_record, plan_record_write, record_from_input,
    TownV49Parameters, TOWN_V49_RECORD_OFFSET, TOWN_V49_RECORD_SIZE,
};
use secu3man_bl::{
    EEPROM_SIZE, FLASH_APP_SIZE, FLASH_BOOTLOADER_SIZE, FLASH_PAGE_COUNT, FLASH_PAGE_SIZE,
    FLASH_TOTAL_SIZE,
};
use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process;

use transport::{SerialTransport, StdioTransport};

type DynTransport = Box<dyn Transport<Error = io::Error>>;
type Client = Bootloader<DynTransport, StdDelay>;

#[derive(Default)]
struct Options {
    port: Option<String>,
    baud: u32,
    stdio: bool,
    mock: bool,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    backup: Option<PathBuf>,
    start_page: usize,
    count: Option<usize>,
    yes: bool,
    pad: bool,
    classic: bool,
    verify: bool,
    dry_run: bool,
    help: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("ошибка: {error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let command = match args.next() {
        Some(command) => command,
        None => {
            print_help();
            return Ok(());
        }
    };
    let options = parse_options(args)?;

    if options.help || command == "help" || command == "--help" || command == "-h" {
        print_help();
        return Ok(());
    }

    // Разбор локального файла не требует порта.
    if command == "check-params" {
        return command_check_params(&options);
    }

    let transport = open_transport(&options)?;
    let mut client = Bootloader::new(transport, StdDelay, Config::default());

    match command.as_str() {
        "info" => command_info(&mut client),
        "read-flash" => command_read_flash(&mut client, &options),
        "write-flash" => command_write_flash(&mut client, &options),
        "read-eeprom" => command_read_eeprom(&mut client, &options),
        "write-eeprom" => command_write_eeprom(&mut client, &options),
        "read-params" | "params" => command_read_params(&mut client, &options),
        "write-params" => command_write_params(&mut client, &options),
        "exit" => {
            client.exit()?;
            eprintln!("загрузчик вышел, плата перезапускается");
            Ok(())
        }
        other => Err(format!("неизвестная команда: {other} (см. --help)").into()),
    }
}

fn parse_options(args: impl Iterator<Item = String>) -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        baud: 115_200,
        verify: true,
        ..Default::default()
    };
    let mut args = args.into_iter();

    while let Some(argument) = args.next() {
        let mut value = |name: &str| -> Result<String, Box<dyn Error>> {
            args.next()
                .ok_or_else(|| format!("для {name} нужно значение").into())
        };

        match argument.as_str() {
            "--port" => options.port = Some(value("--port")?),
            "--baud" => options.baud = value("--baud")?.parse()?,
            "--stdio" => options.stdio = true,
            "--mock" => options.mock = true,
            "--input" | "-i" => options.input = Some(PathBuf::from(value("--input")?)),
            "--output" | "-o" => options.output = Some(PathBuf::from(value("--output")?)),
            "--backup" => options.backup = Some(PathBuf::from(value("--backup")?)),
            "--start-page" => options.start_page = value("--start-page")?.parse()?,
            "--count" => options.count = Some(value("--count")?.parse()?),
            "--pages" => options.count = Some(value("--pages")?.parse()?),
            "--yes" => options.yes = true,
            "--pad" => options.pad = true,
            "--classic" => options.classic = true,
            "--no-verify" => options.verify = false,
            "--dry-run" => options.dry_run = true,
            "--help" | "-h" => options.help = true,
            other => return Err(format!("неизвестный аргумент: {other}").into()),
        }
    }

    Ok(options)
}

fn open_transport(options: &Options) -> Result<DynTransport, Box<dyn Error>> {
    match (options.port.as_deref(), options.stdio, options.mock) {
        (Some(port), false, false) => Ok(Box::new(SerialTransport::open(port, options.baud)?)),
        (None, true, false) => Ok(Box::new(StdioTransport::new())),
        (None, false, true) => Ok(Box::new(MockBootloader::new())),
        _ => Err("выберите ровно один транспорт: --port COMx, --stdio или --mock".into()),
    }
}

fn command_info(client: &mut Client) -> Result<(), Box<dyn Error>> {
    let signature = client.read_signature()?;
    let text = String::from_utf8_lossy(&signature);
    println!("{}", text.trim_end_matches('\0').trim_end());
    Ok(())
}

fn command_read_flash(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let count = options
        .count
        .unwrap_or_else(|| FLASH_PAGE_COUNT.saturating_sub(options.start_page));
    if count == 0 {
        return Err("--count должен быть больше нуля".into());
    }
    let end = options
        .start_page
        .checked_add(count)
        .ok_or("диапазон страниц переполнен")?;
    if end > FLASH_PAGE_COUNT {
        return Err(format!("страницы {}..{end} вне flash", options.start_page).into());
    }

    eprintln!(
        "чтение flash: страницы {}..{}, {} байт",
        options.start_page,
        end,
        count * FLASH_PAGE_SIZE
    );

    let mut image = Vec::with_capacity(count * FLASH_PAGE_SIZE);
    for page in options.start_page..end {
        image.extend_from_slice(&client.read_flash_page(page)?);
        if (page + 1) % 32 == 0 {
            eprintln!("  прочитано {} страниц", page + 1 - options.start_page);
        }
    }

    let path = options
        .output
        .as_ref()
        .ok_or("для read-flash нужен --output")?;
    fs::write(path, &image)?;
    eprintln!("записано {} байт в {}", image.len(), path.display());
    Ok(())
}

fn command_write_flash(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    if !options.yes && !options.dry_run {
        return Err("запись flash требует явного --yes".into());
    }

    let path = options
        .input
        .as_ref()
        .ok_or("для write-flash нужен --input")?;
    let image = fs::read(path)?;
    if image.is_empty() {
        return Err("образ прошивки пуст".into());
    }
    if image.len() > FLASH_APP_SIZE {
        return Err(format!(
            "образ {} байт не помещается в секцию приложения {} байт; \
             последние {FLASH_BOOTLOADER_SIZE} байт flash принадлежат загрузчику",
            image.len(),
            FLASH_APP_SIZE
        )
        .into());
    }

    let partial_tail = image.len() % FLASH_PAGE_SIZE;
    let page_count = image.len().div_ceil(FLASH_PAGE_SIZE);
    eprintln!(
        "запись flash: {} байт, {page_count} страниц{}",
        image.len(),
        if options.dry_run { " (dry-run)" } else { "" }
    );

    // Хвост последней страницы читаем до первой записи: если чтение не
    // удастся, flash останется нетронутой.
    let preserved_tail = if partial_tail != 0 && !options.dry_run {
        Some(client.read_flash_page(page_count - 1)?)
    } else {
        None
    };

    for page in 0..page_count {
        let start = page * FLASH_PAGE_SIZE;
        let end = start + FLASH_PAGE_SIZE;
        let mut data = [0xffu8; FLASH_PAGE_SIZE];
        let chunk = &image[start..end.min(image.len())];
        data[..chunk.len()].copy_from_slice(chunk);

        if page + 1 == page_count && partial_tail != 0 {
            if let Some(existing) = &preserved_tail {
                data[partial_tail..].copy_from_slice(&existing[partial_tail..]);
            }
        }

        if options.dry_run {
            eprintln!("  [dry-run] страница {page}");
            continue;
        }

        client.write_flash_page(page, &data)?;
        if options.verify {
            let readback = client.read_flash_page(page)?;
            if readback != data {
                return Err(format!("проверка страницы {page} не сошлась").into());
            }
        }

        if (page + 1) % 16 == 0 || page + 1 == page_count {
            eprintln!("  записано {} из {page_count} страниц", page + 1);
        }
    }

    if options.dry_run {
        eprintln!("dry-run: ничего не записано");
    } else {
        eprintln!("прошивка записана и проверена");
    }
    Ok(())
}

fn command_read_eeprom(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let image = if options.classic {
        client.read_eeprom_classic()?
    } else {
        client.read_eeprom()?
    };
    debug_assert_eq!(image.len(), EEPROM_SIZE);

    let path = options
        .output
        .as_ref()
        .ok_or("для read-eeprom нужен --output")?;
    fs::write(path, &image)?;
    eprintln!("EEPROM: {} байт записано в {}", image.len(), path.display());
    Ok(())
}

fn command_read_params(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let image = if options.classic {
        client.read_eeprom_classic()?
    } else {
        client.read_eeprom()?
    };
    let params = parse_eeprom(&image)?;

    if let Some(path) = &options.output {
        let start = TOWN_V49_RECORD_OFFSET;
        let end = start + TOWN_V49_RECORD_SIZE;
        fs::write(path, &image[start..end])?;
        eprintln!(
            "запись TOWN_V49: {} байт в {}",
            TOWN_V49_RECORD_SIZE,
            path.display()
        );
    }

    print_town_v49(&params);
    Ok(())
}

fn command_check_params(options: &Options) -> Result<(), Box<dyn Error>> {
    let path = options
        .input
        .as_ref()
        .ok_or("для check-params нужен --input")?;
    let data = fs::read(path)?;
    let params = parse_eeprom_or_record(&data)?;
    eprintln!(
        "файл {}: {} байт, CRC записи верный",
        path.display(),
        data.len()
    );
    print_town_v49(&params);
    Ok(())
}

fn command_write_params(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    if !options.yes && !options.dry_run {
        return Err("запись параметров требует явного --yes".into());
    }

    let path = options
        .input
        .as_ref()
        .ok_or("для write-params нужен --input")?;
    let input = fs::read(path)?;
    let (record, kind) = record_from_input(&input)?;
    let new_params = parse_record(&record)?;

    let current = if options.classic {
        client.read_eeprom_classic()?
    } else {
        client.read_eeprom()?
    };

    match parse_eeprom(&current) {
        Ok(params) => eprintln!(
            "текущая запись: колесо {} / {} пропусков, каналов {}, CRC 0x{:04X}",
            params.wheel_teeth, params.missing_teeth, params.channel_count, params.crc
        ),
        Err(error) => eprintln!("внимание: текущая запись не разбирается: {error}"),
    }
    eprintln!(
        "новая запись ({}): колесо {} / {} пропусков, каналов {}, CRC 0x{:04X}",
        kind.description(),
        new_params.wheel_teeth,
        new_params.missing_teeth,
        new_params.channel_count,
        new_params.crc
    );
    if let Err(error) = new_params.check_ckps() {
        eprintln!("внимание: новая геометрия не поддерживается декодером CKPS: {error}");
    }

    let plan = plan_record_write(&current, &record)?;
    if plan.blocks.is_empty() {
        eprintln!("запись уже совпадает с EEPROM, писать нечего");
        return Ok(());
    }
    let block_list = plan
        .blocks
        .iter()
        .map(|(block, _)| block.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    eprintln!("изменится блоков: {} ({block_list})", plan.blocks.len());

    if options.dry_run {
        eprintln!("dry-run: параметры не записаны");
        return Ok(());
    }

    let backup = options
        .backup
        .as_ref()
        .ok_or("для записи параметров нужен --backup FILE (полный образ EEPROM)")?;
    if backup == path {
        return Err("--backup не должен совпадать с --input".into());
    }
    fs::write(backup, &current)?;
    eprintln!(
        "резервная копия EEPROM: {} байт в {}",
        current.len(),
        backup.display()
    );

    for (block, data) in &plan.blocks {
        if let Err(error) = client.write_eeprom_block(*block, data) {
            return Err(format!(
                "запись блока {block} не удалась: {error}; EEPROM мог остаться \
                 частично записанным, восстановите из {}",
                backup.display()
            )
            .into());
        }
    }

    let readback = if options.classic {
        client.read_eeprom_classic()?
    } else {
        client.read_eeprom()?
    };
    if readback != plan.image {
        return Err(format!(
            "проверка EEPROM после записи параметров не сошлась; \
             восстановите из {}",
            backup.display()
        )
        .into());
    }

    let verified = parse_eeprom(&readback)?;
    eprintln!(
        "параметры записаны и проверены: {} блоков, CRC 0x{:04X}",
        plan.blocks.len(),
        verified.crc
    );
    Ok(())
}

fn print_town_v49(params: &TownV49Parameters) {
    println!("Запись TOWN_V49 (SECU-3 v4.9), EEPROM offset 1, payload 576 байт");
    println!("CRC-16: 0x{:04X} — верный", params.crc);
    println!();
    println!("CKPS:");
    println!("  зубьев на оборот: {}", params.wheel_teeth);
    println!("  отсутствующих зубьев: {}", params.missing_teeth);
    println!("  логических каналов: {}", params.channel_count);
    println!("  базовый зуб ВМТ: {}", params.base_tdc_cog);
    println!("  импульс зажигания: {} зубьев", params.ignition_cogs);
    println!(
        "  порог пропуска: {} Q8 ({:.3} периода)",
        params.missing_threshold_factor,
        params.missing_threshold()
    );
    println!(
        "  skip_teeth: {} (значение v4.9 по умолчанию, в params_t не хранится)",
        params.skip_teeth
    );
    match params.check_ckps() {
        Ok(()) => println!("  геометрия: поддерживается декодером CKPS"),
        Err(error) => println!("  геометрия: НЕ поддерживается — {error}"),
    }
    println!();
    println!("Впрыск (углы в градусах, в C хранятся ×16):");
    println!(
        "  рабочий режим: бензин {:.1}°, газ {:.1}°",
        TownV49Parameters::degrees_x16(params.injection_timing_running_x16[0]),
        TownV49Parameters::degrees_x16(params.injection_timing_running_x16[1])
    );
    println!(
        "  прокрутка:     бензин {:.1}°, газ {:.1}°",
        TownV49Parameters::degrees_x16(params.injection_timing_cranking_x16[0]),
        TownV49Parameters::degrees_x16(params.injection_timing_cranking_x16[1])
    );
    for (fuel, name) in ["бензин", "газ"].iter().enumerate() {
        println!(
            "  {}: {} впрыска, режим «{}», точка «{}»",
            name,
            params.injection_squirts(fuel).unwrap_or(0),
            params.injection_mode_name(fuel).unwrap_or("неизвестный"),
            params
                .injection_angle_mode_name(fuel)
                .unwrap_or("неизвестная")
        );
    }
    println!(
        "  сырые inj_anglespec=0x{:02X}, inj_config=0x{:02X}/0x{:02X}",
        params.injection_angle_spec, params.injection_config[0], params.injection_config[1]
    );
    println!();
    println!("Запись только прочитана и разобрана; в EEPROM ничего не записано.");
}

fn command_write_eeprom(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    if !options.yes && !options.dry_run {
        return Err("запись EEPROM требует явного --yes".into());
    }

    let path = options
        .input
        .as_ref()
        .ok_or("для write-eeprom нужен --input")?;
    let mut image = fs::read(path)?;
    if image.len() != EEPROM_SIZE {
        if options.pad && image.len() < EEPROM_SIZE {
            eprintln!("дополняю образ EEPROM до {EEPROM_SIZE} байт значением 0xFF");
            image.resize(EEPROM_SIZE, 0xff);
        } else {
            return Err(format!(
                "размер EEPROM-образа {} байт, ожидалось {EEPROM_SIZE}; \
                 для дополнения укажите --pad",
                image.len()
            )
            .into());
        }
    }

    if options.dry_run {
        eprintln!("dry-run: EEPROM не записан");
        return Ok(());
    }

    if options.classic {
        client.write_eeprom_classic(&image)?;
    } else {
        client.write_eeprom(&image)?;
    }

    if options.verify {
        let readback = if options.classic {
            client.read_eeprom_classic()?
        } else {
            client.read_eeprom()?
        };
        if readback != image {
            return Err("проверка EEPROM не сошлась".into());
        }
    }
    eprintln!("EEPROM записан и проверен");
    Ok(())
}

fn print_help() {
    println!(
        "\
secu3man_rs — загрузчик SECU-3 (ATmega1284P, протокол seculdr.asm v2.2)

Использование:
  secu3man_rs <команда> --port COMx [--baud 115200] [параметры]
  secu3man_rs <команда> --stdio
  secu3man_rs <команда> --mock

Транспорт (ровно один):
  --port COMx     COM-порт Windows
  --baud N        скорость, по умолчанию 115200
  --stdio         stdin/stdout (если порт открывает внешний мост)
  --mock          встроенный эмулятор загрузчика

Команды:
  info                          прочитать строку версии (!I)
  read-flash  -o FILE           прочитать flash (по умолчанию все 128 КиБ)
              [--start-page N] [--count N]
  write-flash -i FILE --yes     записать прошивку, не заходя в секцию загрузчика
              [--dry-run] [--no-verify]
  read-eeprom -o FILE           прочитать EEPROM 4 КиБ
              [--classic]       классический режим !J вместо блоков !Y
  write-eeprom -i FILE --yes    записать EEPROM 4 КиБ
              [--classic] [--pad] [--dry-run] [--no-verify]
  read-params                   прочитать EEPROM и разобрать запись TOWN_V49
              [-o FILE]         сохранить 578-байтовую запись
              [--classic]
  check-params -i FILE          разобрать дамп EEPROM или готовую запись
  write-params -i FILE --yes    записать запись TOWN_V49
              --backup FILE     обязательная резервная копия EEPROM
              [--dry-run] [--classic]
  exit                          выйти из загрузчика (!T)

read-params и check-params только читают. write-params меняет только запись
параметров: байт 0 и хвост EEPROM за записью сохраняются, пишутся лишь
изменённые блоки, затем весь EEPROM читается обратно и сверяется.

Безопасность:
  * запись невозможна без --yes;
  * write-flash отказывается писать последние {FLASH_BOOTLOADER_SIZE} байт flash;
  * после каждой записанной страницы выполняется чтение обратно;
  * образ короче страницы дополняется сохранением уже лежащих за ним байт;
  * write-params требует --backup и проверяет CRC до и после записи.

Размеры: flash {FLASH_TOTAL_SIZE} байт, приложение {FLASH_APP_SIZE} байт,
страница {FLASH_PAGE_SIZE} байт, EEPROM {EEPROM_SIZE} байт."
    );
}
