//! Протокол загрузчика SECU-3 для ATmega644 и ATmega1284P.
//!
//! Формат команд взят из `seculdr.asm` v2.2 (`ashabelnikov/secu3bld`) и
//! `secu3man/sources/io-core/BootLoader.cpp`:
//!
//! | команда | направление | смысл |
//! |---|---|---|
//! | `!P` + 2/3 HEX (страница) + 512 HEX | → | записать страницу 256 байт |
//! | `!R` + 2/3 HEX (страница) | →← | прочитать страницу |
//! | `!Y` + 2 HEX (блок) | →← | прочитать 32 байта EEPROM |
//! | `!Z` + 2 HEX (блок) + 64 HEX | → | записать 32 байта EEPROM |
//! | `!J` / `!W` | →← | весь EEPROM классическим режимом |
//! | `!I` | →← | 24-байтовая строка версии |
//! | `!T` | →← | выход из загрузчика (`<` `@`) |
//!
//! Ответ начинается с `<`; числа и данные передаются ASCII HEX, контрольная
//! сумма — XOR двоичных байт, два ASCII HEX-символа.
//!
//! Клиент не пишет в последние 2 КиБ flash: там находится сам загрузчик.
//! Платформа задаётся профилем [`ATMEGA644`] или [`ATMEGA1284P`] и
//! проверяется по четырём байтам в конце flash.

pub mod client;
pub mod codec;
pub mod mock;
pub mod params;

pub use client::{Bootloader, Config, Delay, Error, Identification, StdDelay, Transport};
pub use codec::{
    page_command_for, Platform, ALL_PLATFORMS, ATMEGA1284P, ATMEGA644, EEPROM_BLOCK_COUNT,
    EEPROM_BLOCK_SIZE, EEPROM_SIZE, FLASH_APP_SIZE, FLASH_BOOTLOADER_FIRST_PAGE,
    FLASH_BOOTLOADER_SIZE, FLASH_PAGE_COUNT, FLASH_PAGE_SIZE, FLASH_TOTAL_SIZE, SIGNATURE_LEN,
};
pub use params::{
    parse_eeprom, parse_eeprom_or_record, parse_record, plan_record_write, record_from_input,
    CkpsCompatibilityError, ParameterError, ParameterInputKind, RecordWritePlan, TownV49Parameters,
};
