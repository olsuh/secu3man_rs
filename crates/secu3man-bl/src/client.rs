//! Синхронный клиент протокола загрузчика SECU-3.

use crate::codec::{
    block_command, hex_decode_into, hex_encode, page_command, xor_checksum, ANSWER_PREFIX,
    EEPROM_BLOCK_COUNT, EEPROM_BLOCK_SIZE, EEPROM_SIZE, FLASH_BOOTLOADER_FIRST_PAGE,
    FLASH_PAGE_COUNT, FLASH_PAGE_SIZE, SIGNATURE_LEN,
};
use core::fmt;

/// Байтовый транспорт (COM-порт, stdio, mock).
pub trait Transport {
    /// Ошибка транспорта.
    type Error: fmt::Debug;

    /// Записывает все байты.
    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error>;
    /// Читает ровно `buf.len()` байт.
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), Self::Error>;
    /// Сбрасывает буфер передачи.
    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Отбрасывает уже принятые, но не прочитанные байты.
    ///
    /// Вызывается перед повтором, чтобы хвост неудачного ответа не был принят
    /// за начало нового.
    fn discard_input(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Задержки протокола, заменяемые в тестах.
pub trait Delay {
    /// Пауза в миллисекундах.
    fn delay_ms(&mut self, ms: u32);
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    type Error = T::Error;

    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        (**self).write_all(data)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), Self::Error> {
        (**self).read_exact(buf)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        (**self).flush()
    }

    fn discard_input(&mut self) -> Result<(), Self::Error> {
        (**self).discard_input()
    }
}

/// Реальные задержки через `std::thread::sleep`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdDelay;

impl Delay for StdDelay {
    fn delay_ms(&mut self, ms: u32) {
        if ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(u64::from(ms)));
        }
    }
}

/// Настройки протокола.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Число попыток на одну операцию (включая первую).
    pub retries: u8,
    /// Пауза перед повтором, мс.
    pub retry_delay_ms: u32,
    /// Пауза после `!P` до отправки данных: загрузчик стирает страницу.
    pub flash_erase_delay_ms: u32,
    /// Пауза после `!Z` до чтения ответа.
    pub eeprom_block_delay_ms: u32,
    /// Пауза после каждой пары HEX-символов в классическом режиме `!W`.
    pub eeprom_byte_delay_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            retries: 3,
            retry_delay_ms: 100,
            // В менеджере FLASH_PG_ERASE_DELAY = 30 мс; берём запас.
            flash_erase_delay_ms: 35,
            // 32 байта EEPROM пишутся примерно 109 мс; берём запас.
            eeprom_block_delay_ms: 140,
            eeprom_byte_delay_ms: 16,
        }
    }
}

/// Ошибка протокола или транспорта.
#[derive(Debug)]
pub enum Error<E> {
    /// Ошибка транспорта.
    Transport(E),
    /// Загрузчик ответил не `<`.
    BadAnswer(u8),
    /// Не HEX-символ в ответе.
    BadHex(u8),
    /// Неверная контрольная сумма.
    Checksum {
        /// Ожидаемая сумма.
        expected: u8,
        /// Принятая сумма.
        actual: u8,
    },
    /// Номер страницы вне flash.
    PageOutOfRange(usize),
    /// Попытка записи в секцию загрузчика.
    BootloaderProtected(usize),
    /// Номер блока EEPROM вне диапазона.
    BlockOutOfRange(usize),
    /// Неверный размер данных.
    InvalidLength {
        /// Фактический размер.
        actual: usize,
        /// Ожидаемый размер или правило.
        expected: &'static str,
    },
}

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "транспорт: {error}"),
            Self::BadAnswer(byte) => {
                write!(f, "ответ загрузчика начинается с 0x{byte:02X}, а не с '<'")
            }
            Self::BadHex(byte) => write!(f, "в ответе не HEX-символ: 0x{byte:02X}"),
            Self::Checksum { expected, actual } => {
                write!(
                    f,
                    "контрольная сумма 0x{actual:02X}, ожидалась 0x{expected:02X}"
                )
            }
            Self::PageOutOfRange(page) => write!(f, "страница {page} вне flash"),
            Self::BootloaderProtected(page) => write!(
                f,
                "страница {page} принадлежит загрузчику (>= {FLASH_BOOTLOADER_FIRST_PAGE})"
            ),
            Self::BlockOutOfRange(block) => write!(f, "блок EEPROM {block} вне диапазона"),
            Self::InvalidLength { actual, expected } => {
                write!(f, "неверный размер данных: {actual} ({expected})")
            }
        }
    }
}

impl<E: fmt::Display + fmt::Debug> std::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        None
    }
}

fn read_answer<T: Transport>(transport: &mut T) -> Result<(), Error<T::Error>> {
    let mut byte = [0u8; 1];
    transport.read_exact(&mut byte).map_err(Error::Transport)?;
    if byte[0] != ANSWER_PREFIX {
        return Err(Error::BadAnswer(byte[0]));
    }
    Ok(())
}

fn read_checksum<T: Transport>(transport: &mut T, data: &[u8]) -> Result<(), Error<T::Error>> {
    let mut ascii = [0u8; 2];
    let mut decoded = [0u8; 1];
    transport.read_exact(&mut ascii).map_err(Error::Transport)?;
    hex_decode_into(&ascii, &mut decoded).map_err(|error| Error::BadHex(error.byte))?;

    let expected = xor_checksum(data);
    if decoded[0] != expected {
        return Err(Error::Checksum {
            expected,
            actual: decoded[0],
        });
    }
    Ok(())
}

fn read_hex_data<T: Transport>(transport: &mut T, out: &mut [u8]) -> Result<(), Error<T::Error>> {
    let mut ascii = vec![0u8; out.len() * 2];
    transport.read_exact(&mut ascii).map_err(Error::Transport)?;
    hex_decode_into(&ascii, out).map_err(|error| Error::BadHex(error.byte))
}

/// Клиент загрузчика.
pub struct Bootloader<T: Transport, D: Delay> {
    transport: T,
    delay: D,
    config: Config,
}

impl<T: Transport, D: Delay> Bootloader<T, D> {
    /// Создаёт клиент.
    pub fn new(transport: T, delay: D, config: Config) -> Self {
        Self {
            transport,
            delay,
            config,
        }
    }

    /// Доступ к настройкам.
    pub fn config(&self) -> Config {
        self.config
    }

    /// Доступ к транспорту (для диагностики и тестов).
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Доступ к транспорту.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    fn with_retries<R>(
        &mut self,
        mut operation: impl FnMut(&mut T, &mut D, &Config) -> Result<R, Error<T::Error>>,
    ) -> Result<R, Error<T::Error>> {
        let attempts = self.config.retries.max(1);
        let mut last = None;

        for attempt in 0..attempts {
            if attempt > 0 {
                self.delay.delay_ms(self.config.retry_delay_ms);
                // Хвост неудачного ответа не должен попасть в новую попытку.
                let _ = self.transport.discard_input();
            }

            match operation(&mut self.transport, &mut self.delay, &self.config) {
                Ok(value) => return Ok(value),
                Err(error) => last = Some(error),
            }
        }

        Err(last.expect("retries >= 1"))
    }

    /// Читает 24-байтовую строку `!I`.
    pub fn read_signature(&mut self) -> Result<[u8; SIGNATURE_LEN], Error<T::Error>> {
        self.with_retries(|transport, _delay, _config| {
            transport.write_all(b"!I").map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            read_answer(transport)?;

            let mut signature = [0u8; SIGNATURE_LEN];
            transport
                .read_exact(&mut signature)
                .map_err(Error::Transport)?;
            Ok(signature)
        })
    }

    /// Читает страницу flash.
    pub fn read_flash_page(
        &mut self,
        page: usize,
    ) -> Result<[u8; FLASH_PAGE_SIZE], Error<T::Error>> {
        if page >= FLASH_PAGE_COUNT {
            return Err(Error::PageOutOfRange(page));
        }

        self.with_retries(|transport, _delay, _config| {
            transport
                .write_all(&page_command(b'R', page))
                .map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            read_answer(transport)?;

            let mut data = [0u8; FLASH_PAGE_SIZE];
            read_hex_data(transport, &mut data)?;
            read_checksum(transport, &data)?;
            Ok(data)
        })
    }

    /// Читает диапазон страниц flash.
    pub fn read_flash(
        &mut self,
        start_page: usize,
        count: usize,
    ) -> Result<Vec<u8>, Error<T::Error>> {
        let end = start_page
            .checked_add(count)
            .ok_or(Error::PageOutOfRange(start_page))?;
        if end > FLASH_PAGE_COUNT {
            return Err(Error::PageOutOfRange(end - 1));
        }

        let mut out = Vec::with_capacity(count * FLASH_PAGE_SIZE);
        for page in start_page..end {
            out.extend_from_slice(&self.read_flash_page(page)?);
        }
        Ok(out)
    }

    /// Записывает страницу flash.
    ///
    /// Запись в секцию загрузчика запрещена на уровне клиента.
    pub fn write_flash_page(
        &mut self,
        page: usize,
        data: &[u8; FLASH_PAGE_SIZE],
    ) -> Result<(), Error<T::Error>> {
        if page >= FLASH_PAGE_COUNT {
            return Err(Error::PageOutOfRange(page));
        }
        if page >= FLASH_BOOTLOADER_FIRST_PAGE {
            return Err(Error::BootloaderProtected(page));
        }

        self.with_retries(|transport, delay, config| {
            transport
                .write_all(&page_command(b'P', page))
                .map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            delay.delay_ms(config.flash_erase_delay_ms);

            transport
                .write_all(&hex_encode(data))
                .map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;

            read_answer(transport)?;
            read_checksum(transport, data)
        })
    }

    /// Читает блок EEPROM (`!Y`).
    pub fn read_eeprom_block(
        &mut self,
        block: usize,
    ) -> Result<[u8; EEPROM_BLOCK_SIZE], Error<T::Error>> {
        if block >= EEPROM_BLOCK_COUNT {
            return Err(Error::BlockOutOfRange(block));
        }

        self.with_retries(|transport, _delay, _config| {
            transport
                .write_all(&block_command(b'Y', block))
                .map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            read_answer(transport)?;

            let mut data = [0u8; EEPROM_BLOCK_SIZE];
            read_hex_data(transport, &mut data)?;
            read_checksum(transport, &data)?;
            Ok(data)
        })
    }

    /// Читает весь EEPROM блоками.
    pub fn read_eeprom(&mut self) -> Result<Vec<u8>, Error<T::Error>> {
        let mut out = Vec::with_capacity(EEPROM_SIZE);
        for block in 0..EEPROM_BLOCK_COUNT {
            out.extend_from_slice(&self.read_eeprom_block(block)?);
        }
        Ok(out)
    }

    /// Записывает блок EEPROM (`!Z`).
    pub fn write_eeprom_block(
        &mut self,
        block: usize,
        data: &[u8; EEPROM_BLOCK_SIZE],
    ) -> Result<(), Error<T::Error>> {
        if block >= EEPROM_BLOCK_COUNT {
            return Err(Error::BlockOutOfRange(block));
        }

        self.with_retries(|transport, delay, config| {
            transport
                .write_all(&block_command(b'Z', block))
                .map_err(Error::Transport)?;
            transport
                .write_all(&hex_encode(data))
                .map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;

            delay.delay_ms(config.eeprom_block_delay_ms);
            read_answer(transport)?;
            read_checksum(transport, data)
        })
    }

    /// Записывает EEPROM блоками по 32 байта.
    ///
    /// Длина должна быть кратна 32 и не превышать 4096 байт.
    pub fn write_eeprom(&mut self, data: &[u8]) -> Result<(), Error<T::Error>> {
        if data.len() > EEPROM_SIZE || data.len() % EEPROM_BLOCK_SIZE != 0 {
            return Err(Error::InvalidLength {
                actual: data.len(),
                expected: "кратно 32 и не больше 4096",
            });
        }

        for (block, chunk) in data.chunks_exact(EEPROM_BLOCK_SIZE).enumerate() {
            let mut block_data = [0u8; EEPROM_BLOCK_SIZE];
            block_data.copy_from_slice(chunk);
            self.write_eeprom_block(block, &block_data)?;
        }
        Ok(())
    }

    /// Читает весь EEPROM классической командой `!J` (8192 HEX-символа).
    pub fn read_eeprom_classic(&mut self) -> Result<Vec<u8>, Error<T::Error>> {
        self.with_retries(|transport, _delay, _config| {
            transport.write_all(b"!J").map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            read_answer(transport)?;

            let mut data = vec![0u8; EEPROM_SIZE];
            read_hex_data(transport, &mut data)?;
            read_checksum(transport, &data)?;
            Ok(data)
        })
    }

    /// Записывает весь EEPROM классической командой `!W`.
    ///
    /// Медленно: загрузчик пишет каждый байт примерно 3,4 мс, поэтому клиент
    /// выдерживает паузу после каждой пары HEX-символов.
    pub fn write_eeprom_classic(&mut self, data: &[u8]) -> Result<(), Error<T::Error>> {
        if data.len() != EEPROM_SIZE {
            return Err(Error::InvalidLength {
                actual: data.len(),
                expected: "ровно 4096",
            });
        }

        self.with_retries(|transport, delay, config| {
            transport.write_all(b"!W").map_err(Error::Transport)?;
            for &byte in data {
                transport
                    .write_all(&hex_encode(&[byte]))
                    .map_err(Error::Transport)?;
                delay.delay_ms(config.eeprom_byte_delay_ms);
            }
            transport.flush().map_err(Error::Transport)?;

            read_answer(transport)?;
            read_checksum(transport, data)
        })
    }

    /// Выходит из загрузчика командой `!T`, ожидая `<` и `@`.
    pub fn exit(&mut self) -> Result<(), Error<T::Error>> {
        self.with_retries(|transport, _delay, _config| {
            transport.write_all(b"!T").map_err(Error::Transport)?;
            transport.flush().map_err(Error::Transport)?;
            read_answer(transport)?;

            let mut byte = [0u8; 1];
            transport.read_exact(&mut byte).map_err(Error::Transport)?;
            if byte[0] != b'@' {
                return Err(Error::BadAnswer(byte[0]));
            }
            Ok(())
        })
    }
}
