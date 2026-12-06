//! Кодек протокола загрузчика SECU-3.
//!
//! Формат подтверждён исходником `seculdr.asm` (v2.2, репозиторий
//! `ashabelnikov/secu3bld`) и менеджером `secu3man/sources/io-core/BootLoader.cpp`.
//!
//! Команда всегда начинается с `!`, ответ — с `<`. Числа передаются как ASCII
//! HEX, контрольная сумма — XOR всех двоичных байт данных, тоже двумя ASCII
//! HEX-символами.

/// Размер страницы flash (одинаков у ATmega644 и ATmega1284P).
pub const FLASH_PAGE_SIZE: usize = 256;
/// Полный размер flash ATmega1284P.
pub const FLASH_TOTAL_SIZE: usize = 128 * 1024;
/// Размер секции загрузчика в конце flash (одинаков у 644 и 1284).
pub const FLASH_BOOTLOADER_SIZE: usize = 2048;
/// Размер секции приложения ATmega1284P: загрузчик занимает последние 2 КиБ.
pub const FLASH_APP_SIZE: usize = FLASH_TOTAL_SIZE - FLASH_BOOTLOADER_SIZE;
/// Число страниц flash ATmega1284P.
pub const FLASH_PAGE_COUNT: usize = FLASH_TOTAL_SIZE / FLASH_PAGE_SIZE;
/// Первая страница загрузчика ATmega1284P (запись в неё запрещена).
pub const FLASH_BOOTLOADER_FIRST_PAGE: usize = FLASH_APP_SIZE / FLASH_PAGE_SIZE;
/// Размер EEPROM ATmega1284P.
pub const EEPROM_SIZE: usize = 4096;
/// Размер блока блочного режима EEPROM (`!Y`/`!Z`).
pub const EEPROM_BLOCK_SIZE: usize = 32;
/// Число блоков EEPROM ATmega1284P.
pub const EEPROM_BLOCK_COUNT: usize = EEPROM_SIZE / EEPROM_BLOCK_SIZE;
/// Длина строки `!I`.
pub const SIGNATURE_LEN: usize = 24;

/// Профиль микроконтроллера, под который собран загрузчик.
///
/// Загрузчик `seculdr.asm` v2.2 поддерживает ATmega644 и ATmega1284P. У них
/// одинаковые страница (256 байт) и секция загрузчика (2 КиБ), но разные
/// объёмы flash/EEPROM и **разная длина адреса страницы**: 644 адресует
/// страницы двумя HEX-цифрами (`!R F8`), 1284 — тремя (`!R 1F8`, старшая
/// цифра уходит в `RAMPZ`). Ошибка в длине адреса приводит к чтению/записи
/// чужой страницы, поэтому профиль задаётся явно и проверяется по magic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    /// Человекочитаемое имя.
    pub name: &'static str,
    /// Размер страницы flash в байтах.
    pub flash_page_size: usize,
    /// Полный размер flash в байтах.
    pub flash_total_size: usize,
    /// Размер секции загрузчика в конце flash.
    pub flash_bootloader_size: usize,
    /// Размер EEPROM в байтах.
    pub eeprom_size: usize,
    /// Число HEX-цифр в номере страницы flash: 2 или 3.
    pub page_address_digits: usize,
    /// Четыре байта в самом конце flash, по которым менеджер различает платформу.
    pub magic: [u8; 4],
}

impl Platform {
    /// Число страниц flash.
    pub const fn flash_page_count(&self) -> usize {
        self.flash_total_size / self.flash_page_size
    }

    /// Размер секции приложения (всё, кроме загрузчика).
    pub const fn flash_app_size(&self) -> usize {
        self.flash_total_size - self.flash_bootloader_size
    }

    /// Первая страница секции загрузчика.
    pub const fn flash_bootloader_first_page(&self) -> usize {
        self.flash_app_size() / self.flash_page_size
    }

    /// Число блоков EEPROM по 32 байта.
    pub const fn eeprom_block_count(&self) -> usize {
        self.eeprom_size / EEPROM_BLOCK_SIZE
    }

    /// Номер последней страницы flash.
    pub const fn last_flash_page(&self) -> usize {
        self.flash_page_count() - 1
    }

    /// Смещение magic-строки внутри последней страницы.
    pub const fn magic_offset_in_last_page(&self) -> usize {
        self.flash_page_size - self.magic.len()
    }

    /// Команда `!R`/`!P` с номером страницы в формате этой платформы.
    pub fn page_command(&self, kind: u8, page: usize) -> Vec<u8> {
        page_command_for(kind, page, self.page_address_digits)
    }

    /// Извлекает magic-строку из последней страницы flash.
    pub fn magic_from_last_page(&self, page: &[u8]) -> Option<[u8; 4]> {
        let offset = self.magic_offset_in_last_page();
        page.get(offset..offset + 4)
            .and_then(|slice| slice.try_into().ok())
    }
}

/// ATmega644 — SECU-3 Lite: 64 КиБ flash, 2 КиБ EEPROM, 2 HEX-цифры адреса.
pub const ATMEGA644: Platform = Platform {
    name: "ATmega644 (SECU-3 Lite)",
    flash_page_size: FLASH_PAGE_SIZE,
    flash_total_size: 64 * 1024,
    flash_bootloader_size: FLASH_BOOTLOADER_SIZE,
    eeprom_size: 2048,
    page_address_digits: 2,
    magic: [b'6', b'4', b'4', b' '],
};

/// ATmega1284P — SECU-3T: 128 КиБ flash, 4 КиБ EEPROM, 3 HEX-цифры адреса.
pub const ATMEGA1284P: Platform = Platform {
    name: "ATmega1284P (SECU-3T)",
    flash_page_size: FLASH_PAGE_SIZE,
    flash_total_size: 128 * 1024,
    flash_bootloader_size: FLASH_BOOTLOADER_SIZE,
    eeprom_size: 4096,
    page_address_digits: 3,
    magic: [b'1', b'2', b'8', b'4'],
};

/// Все поддерживаемые профили.
pub const ALL_PLATFORMS: [Platform; 2] = [ATMEGA644, ATMEGA1284P];

/// Символ начала команды.
pub const COMMAND_PREFIX: u8 = b'!';
/// Символ начала ответа загрузчика.
pub const ANSWER_PREFIX: u8 = b'<';

/// Ошибка разбора HEX.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HexError {
    /// Встреченный символ.
    pub byte: u8,
}

/// XOR-контрольная сумма протокола.
pub fn xor_checksum(data: &[u8]) -> u8 {
    data.iter().fold(0, |acc, byte| acc ^ byte)
}

/// Преобразует полубайт (0…15) в ASCII-символ HEX (верхний регистр).
pub fn hex_digit(value: u8) -> u8 {
    debug_assert!(value < 16);
    match value {
        0..=9 => b'0' + value,
        _ => b'A' + (value - 10),
    }
}

/// Разбирает ASCII-символ HEX.
pub fn parse_hex_digit(byte: u8) -> Result<u8, HexError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(HexError { byte }),
    }
}

/// Кодирует двоичные данные в ASCII HEX.
pub fn hex_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 2);
    for &byte in data {
        out.push(hex_digit(byte >> 4));
        out.push(hex_digit(byte & 0x0f));
    }
    out
}

/// Декодирует ASCII HEX в буфер того же размера.
pub fn hex_decode_into(ascii: &[u8], out: &mut [u8]) -> Result<(), HexError> {
    debug_assert_eq!(ascii.len(), out.len() * 2);
    for (target, pair) in out.iter_mut().zip(ascii.chunks_exact(2)) {
        *target = (parse_hex_digit(pair[0])? << 4) | parse_hex_digit(pair[1])?;
    }
    Ok(())
}

/// Декодирует ASCII HEX в новый `Vec`.
pub fn hex_decode(ascii: &[u8]) -> Result<Vec<u8>, HexError> {
    if ascii.len() % 2 != 0 {
        return Err(HexError {
            byte: *ascii.last().unwrap_or(&0),
        });
    }

    let mut out = vec![0u8; ascii.len() / 2];
    hex_decode_into(ascii, &mut out)?;
    Ok(out)
}

/// Адрес страницы в том виде, в каком его ждёт ATmega1284P.
///
/// Загрузчик читает первый символ как `RAMPZ`, затем два символа как младший
/// байт номера страницы. Для 128 КиБ это просто три HEX-цифры номера страницы.
pub fn page_address(page: usize) -> [u8; 3] {
    debug_assert!(page < FLASH_PAGE_COUNT);
    [
        hex_digit(((page >> 8) & 0x0f) as u8),
        hex_digit(((page >> 4) & 0x0f) as u8),
        hex_digit((page & 0x0f) as u8),
    ]
}

/// Формирует команду `!R`/`!P` с трёхзначным адресом страницы (ATmega1284P).
pub fn page_command(kind: u8, page: usize) -> [u8; 5] {
    let address = page_address(page);
    [COMMAND_PREFIX, kind, address[0], address[1], address[2]]
}

/// Формирует команду `!R`/`!P` с адресом страницы нужной длины.
///
/// `digits` равно 2 для ATmega644 и 3 для ATmega1284P. Для 644 отбрасывается
/// старшая цифра (она всегда ноль при корректном номере страницы).
pub fn page_command_for(kind: u8, page: usize, digits: usize) -> Vec<u8> {
    debug_assert!(digits == 2 || digits == 3);
    let address = page_address(page);
    let mut command = Vec::with_capacity(2 + digits);
    command.push(COMMAND_PREFIX);
    command.push(kind);
    command.extend_from_slice(&address[3 - digits..]);
    command
}

/// Формирует команду `!Y`/`!Z` с номером блока EEPROM.
///
/// Команда всегда содержит две HEX-цифры; допустимость номера блока для
/// конкретного МК проверяет клиент (`Platform::eeprom_block_count`).
pub fn block_command(kind: u8, block: usize) -> [u8; 4] {
    debug_assert!(block <= 0xff);
    [
        COMMAND_PREFIX,
        kind,
        hex_digit(((block >> 4) & 0x0f) as u8),
        hex_digit((block & 0x0f) as u8),
    ]
}
