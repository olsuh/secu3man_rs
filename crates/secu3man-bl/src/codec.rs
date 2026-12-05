//! Кодек протокола загрузчика SECU-3.
//!
//! Формат подтверждён исходником `seculdr.asm` (v2.2, репозиторий
//! `ashabelnikov/secu3bld`) и менеджером `secu3man/sources/io-core/BootLoader.cpp`.
//!
//! Команда всегда начинается с `!`, ответ — с `<`. Числа передаются как ASCII
//! HEX, контрольная сумма — XOR всех двоичных байт данных, тоже двумя ASCII
//! HEX-символами.

/// Размер страницы flash ATmega1284P.
pub const FLASH_PAGE_SIZE: usize = 256;
/// Полный размер flash ATmega1284P.
pub const FLASH_TOTAL_SIZE: usize = 128 * 1024;
/// Размер секции загрузчика в конце flash.
pub const FLASH_BOOTLOADER_SIZE: usize = 2048;
/// Размер секции приложения: загрузчик занимает последние 2 КиБ.
pub const FLASH_APP_SIZE: usize = FLASH_TOTAL_SIZE - FLASH_BOOTLOADER_SIZE;
/// Число страниц flash.
pub const FLASH_PAGE_COUNT: usize = FLASH_TOTAL_SIZE / FLASH_PAGE_SIZE;
/// Первая страница загрузчика (запись в неё запрещена).
pub const FLASH_BOOTLOADER_FIRST_PAGE: usize = FLASH_APP_SIZE / FLASH_PAGE_SIZE;
/// Размер EEPROM ATmega1284P.
pub const EEPROM_SIZE: usize = 4096;
/// Размер блока блочного режима EEPROM (`!Y`/`!Z`).
pub const EEPROM_BLOCK_SIZE: usize = 32;
/// Число блоков EEPROM.
pub const EEPROM_BLOCK_COUNT: usize = EEPROM_SIZE / EEPROM_BLOCK_SIZE;
/// Длина строки `!I`.
pub const SIGNATURE_LEN: usize = 24;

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

/// Формирует команду `!R`/`!P` с адресом страницы.
pub fn page_command(kind: u8, page: usize) -> [u8; 5] {
    let address = page_address(page);
    [COMMAND_PREFIX, kind, address[0], address[1], address[2]]
}

/// Формирует команду `!Y`/`!Z` с номером блока EEPROM.
pub fn block_command(kind: u8, block: usize) -> [u8; 4] {
    debug_assert!(block < EEPROM_BLOCK_COUNT);
    [
        COMMAND_PREFIX,
        kind,
        hex_digit(((block >> 4) & 0x0f) as u8),
        hex_digit((block & 0x0f) as u8),
    ]
}
