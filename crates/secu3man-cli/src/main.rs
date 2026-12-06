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
    Identification, Platform, ATMEGA1284P, ATMEGA644, EEPROM_BLOCK_SIZE, FLASH_PAGE_SIZE,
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

struct Options {
    port: Option<String>,
    baud: u32,
    stdio: bool,
    mock: bool,
    platform: Platform,
    auto_detect: bool,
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

impl Default for Options {
    fn default() -> Self {
        Self {
            port: None,
            baud: 9_600,
            stdio: false,
            mock: false,
            // По умолчанию — SECU-3 Lite: ATmega644, 2 КиБ EEPROM.
            platform: ATMEGA644,
            auto_detect: false,
            input: None,
            output: None,
            backup: None,
            start_page: 0,
            count: None,
            yes: false,
            pad: false,
            classic: false,
            verify: true,
            dry_run: false,
            help: false,
        }
    }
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

    // Автоопределение выполняет только чтение. Ошибка в нём не должна
    // приводить к записи по чужому профилю, поэтому для записи и выхода из
    // загрузчика требуется явный --mcu.
    if options.auto_detect
        && matches!(
            command.as_str(),
            "write-flash" | "write-eeprom" | "write-params" | "exit"
        )
    {
        return Err("--mcu auto разрешён только для чтения; \
                    для записи или выхода укажите --mcu 644 или --mcu 1284"
            .into());
    }

    let transport = open_transport(&options)?;
    let mut client = Bootloader::new(
        transport,
        StdDelay,
        Config {
            platform: options.platform,
            ..Config::default()
        },
    );

    // Сбрасываем возможный пакет ручного старта загрузчика (`@u...`).
    let _ = client.transport_mut().discard_input();

    match command.as_str() {
        "info" => command_info(&mut client),
        "identify" => command_identify(&mut client, &options),
        "read-flash" => {
            verify_device(&mut client, &options)?;
            command_read_flash(&mut client, &options)
        }
        "write-flash" => {
            verify_device(&mut client, &options)?;
            command_write_flash(&mut client, &options)
        }
        "read-eeprom" => {
            verify_device(&mut client, &options)?;
            command_read_eeprom(&mut client, &options)
        }
        "write-eeprom" => {
            verify_device(&mut client, &options)?;
            command_write_eeprom(&mut client, &options)
        }
        "read-params" | "params" => {
            verify_device(&mut client, &options)?;
            command_read_params(&mut client, &options)
        }
        "write-params" => {
            verify_device(&mut client, &options)?;
            command_write_params(&mut client, &options)
        }
        "exit" => {
            verify_device(&mut client, &options)?;
            client.exit()?;
            eprintln!("загрузчик вышел, плата перезапускается");
            Ok(())
        }
        other => Err(format!("неизвестная команда: {other} (см. --help)").into()),
    }
}

fn parse_options(args: impl Iterator<Item = String>) -> Result<Options, Box<dyn Error>> {
    let mut options = Options::default();
    let mut args = args.into_iter();

    while let Some(argument) = args.next() {
        let mut value = |name: &str| -> Result<String, Box<dyn Error>> {
            args.next()
                .ok_or_else(|| format!("для {name} нужно значение").into())
        };

        match argument.as_str() {
            "--port" => options.port = Some(value("--port")?),
            "--baud" => options.baud = value("--baud")?.parse()?,
            "--mcu" | "--platform" => {
                let name = value("--mcu")?;
                if name.eq_ignore_ascii_case("auto") {
                    options.auto_detect = true;
                } else {
                    options.platform = parse_platform(&name)?;
                    options.auto_detect = false;
                }
            }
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

fn parse_platform(value: &str) -> Result<Platform, Box<dyn Error>> {
    match value.to_ascii_lowercase().as_str() {
        "644" | "m644" | "atmega644" | "lite" | "secu3l" => Ok(ATMEGA644),
        "1284" | "m1284" | "atmega1284" | "atmega1284p" | "secu3t" => Ok(ATMEGA1284P),
        other => Err(format!(
            "неизвестный МК: {other}; поддерживаются 644 (SECU-3 Lite) и 1284 (SECU-3T)"
        )
        .into()),
    }
}

fn open_transport(options: &Options) -> Result<DynTransport, Box<dyn Error>> {
    match (options.port.as_deref(), options.stdio, options.mock) {
        (Some(port), false, false) => Ok(Box::new(SerialTransport::open(port, options.baud)?)),
        (None, true, false) => Ok(Box::new(StdioTransport::new())),
        (None, false, true) => Ok(Box::new(MockBootloader::for_platform(options.platform))),
        _ => Err("выберите ровно один транспорт: --port COMx, --stdio или --mock".into()),
    }
}

/// Проверяет загрузчик и платформу только чтением, прежде чем что-то делать.
fn identify_device(
    client: &mut Client,
    options: &Options,
) -> Result<Identification, Box<dyn Error>> {
    if options.auto_detect {
        Ok(client.detect_platform()?)
    } else {
        Ok(client.verify_platform(options.platform)?)
    }
}

fn verify_device(client: &mut Client, options: &Options) -> Result<Identification, Box<dyn Error>> {
    let id = identify_device(client, options)?;
    eprintln!(
        "проверка: {}; {}; flash {} КиБ, EEPROM {} байт",
        id.signature_text(),
        id.platform.name,
        id.platform.flash_total_size / 1024,
        id.platform.eeprom_size
    );
    Ok(id)
}

fn command_identify(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let id = identify_device(client, options)?;
    println!("версия загрузчика: {}", id.signature_text());
    println!("платформа: {}", id.platform.name);
    println!(
        "magic в конце flash: {}",
        String::from_utf8_lossy(&id.magic)
    );
    println!(
        "flash: {} байт, страниц по {}, приложение {} байт",
        id.platform.flash_total_size,
        id.platform.flash_page_size,
        id.platform.flash_app_size()
    );
    println!(
        "EEPROM: {} байт, блоков по {}",
        id.platform.eeprom_size, EEPROM_BLOCK_SIZE
    );
    println!(
        "загрузчик занимает страницы {}..{}; запись в них запрещена",
        id.platform.flash_bootloader_first_page(),
        id.platform.flash_page_count() - 1
    );
    println!("это была только проверка чтением; в устройство ничего не записано.");
    Ok(())
}

fn command_info(client: &mut Client) -> Result<(), Box<dyn Error>> {
    let signature = client.read_signature()?;
    let text = String::from_utf8_lossy(&signature);
    println!("{}", text.trim_end_matches('\0').trim_end());
    Ok(())
}

fn command_read_flash(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let platform = client.platform();
    let page_count = platform.flash_page_count();
    let count = options
        .count
        .unwrap_or_else(|| page_count.saturating_sub(options.start_page));
    if count == 0 {
        return Err("--count должен быть больше нуля".into());
    }
    let end = options
        .start_page
        .checked_add(count)
        .ok_or("диапазон страниц переполнен")?;
    if end > page_count {
        return Err(format!("страницы {}..{end} вне flash", options.start_page).into());
    }

    let page_size = platform.flash_page_size;
    eprintln!(
        "чтение flash: страницы {}..{}, {} байт",
        options.start_page,
        end,
        count * page_size
    );

    let mut image = Vec::with_capacity(count * page_size);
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
    let mut image = fs::read(path)?;
    if image.is_empty() {
        return Err("образ прошивки пуст".into());
    }

    let platform = client.platform();
    let app_size = platform.flash_app_size();
    let total_size = platform.flash_total_size;
    let page_size = platform.flash_page_size;

    if image.len() == total_size {
        let magic = &image[total_size - 4..];
        if magic != platform.magic {
            return Err(format!(
                "образ собран для другой платформы: в конце flash {:?}, ожидалось {:?}",
                String::from_utf8_lossy(magic),
                String::from_utf8_lossy(&platform.magic)
            )
            .into());
        }
        image.truncate(app_size);
        eprintln!(
            "полный образ {total_size} байт: секция загрузчика отброшена, \
             пишется {app_size} байт приложения"
        );
    } else if image.len() > app_size {
        return Err(format!(
            "размер образа {} байт: ожидается полный образ {total_size} байт \
             или не больше {app_size} байт секции приложения",
            image.len()
        )
        .into());
    } else {
        eprintln!(
            "внимание: образ {} байт не содержит секцию загрузчика; \
             платформа подтверждена только по самому устройству",
            image.len()
        );
    }

    let partial_tail = image.len() % page_size;
    let page_count = image.len().div_ceil(page_size);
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
        let start = page * page_size;
        let end = start + page_size;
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
    } else if options.verify {
        eprintln!("прошивка записана и проверена");
    } else {
        eprintln!("прошивка записана без проверки чтением (--no-verify)");
    }
    Ok(())
}

fn command_read_eeprom(client: &mut Client, options: &Options) -> Result<(), Box<dyn Error>> {
    let image = if options.classic {
        client.read_eeprom_classic()?
    } else {
        client.read_eeprom()?
    };
    let expected = client.platform().eeprom_size;
    if image.len() != expected {
        return Err(format!(
            "прочитано {} байт EEPROM, а профиль ожидает {expected}",
            image.len()
        )
        .into());
    }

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
    let eeprom_size = client.platform().eeprom_size;
    if image.len() != eeprom_size {
        if options.pad && image.len() < eeprom_size {
            eprintln!("дополняю образ EEPROM до {eeprom_size} байт значением 0xFF");
            image.resize(eeprom_size, 0xff);
        } else {
            return Err(format!(
                "размер EEPROM-образа {} байт, ожидалось {eeprom_size}; \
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
        eprintln!("EEPROM записан и проверен");
    } else {
        eprintln!("EEPROM записан без проверки чтением (--no-verify)");
    }
    Ok(())
}

fn print_help() {
    println!(
        "\
secu3man_rs — загрузчик SECU-3 (протокол seculdr.asm v2.2)

Использование:
  secu3man_rs <команда> --port COMx [--baud 9600] [--mcu 644|1284|auto]
  secu3man_rs <команда> --stdio
  secu3man_rs <команда> --mock

Транспорт (ровно один):
  --port COMx     COM-порт Windows
  --baud N        скорость, по умолчанию 9600 (как у seculdr.asm v2.2)
  --stdio         stdin/stdout (если порт открывает внешний мост)
  --mock          встроенный эмулятор загрузчика

Платформа:
  --mcu 644       ATmega644, SECU-3 Lite: 64 КиБ flash, 2 КиБ EEPROM
  --mcu 1284      ATmega1284P, SECU-3T: 128 КиБ flash, 4 КиБ EEPROM
  --mcu auto      определить только чтением по magic в конце flash
                  (только для чтения; по умолчанию 644, для Lite можно не указывать)

Команды:
  info                          прочитать строку версии (!I), без проверки МК
  identify                      проверить загрузчик и платформу только чтением
  read-flash  -o FILE           прочитать flash (по умолчанию все страницы МК)
              [--start-page N] [--count N]
  write-flash -i FILE --yes     записать прошивку, не заходя в секцию загрузчика
              [--dry-run] [--no-verify]
  read-eeprom -o FILE           прочитать EEPROM (2 или 4 КиБ по профилю)
              [--classic]       классический режим !J вместо блоков !Y
  write-eeprom -i FILE --yes    записать EEPROM целиком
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
  * перед любой операцией, кроме info, проверяется magic платформы;
  * write-flash отказывается писать последние 2048 байт flash (загрузчик);
  * после каждой записанной страницы выполняется чтение обратно;
  * образ короче страницы дополняется сохранением уже лежащих за ним байт;
  * write-params требует --backup и проверяет CRC до и после записи.

Размеры:
  644  (Lite): flash 65536, приложение 63488, страница 256, EEPROM 2048
  1284 (T):    flash 131072, приложение 129024, страница 256, EEPROM 4096"
    );
}
