//! Эмулятор загрузчика SECU-3 для тестов и демонстрации без платы.
//!
//! Эмулятор разбирает поток команд побайтово, поэтому клиент может отправлять
//! команду и данные отдельными вызовами `write_all`, как на реальном порту.
//! Профиль платформы задаёт размеры flash/EEPROM и длину адреса страницы.

use crate::client::Transport;
use crate::codec::{
    hex_decode_into, hex_encode, Platform, ATMEGA1284P, EEPROM_BLOCK_SIZE, FLASH_PAGE_SIZE,
    SIGNATURE_LEN,
};
use std::collections::VecDeque;
use std::io;

/// Строка `!I`, которую отправляет `seculdr.asm` v2.2.
pub const MOCK_SIGNATURE: &[u8; SIGNATURE_LEN] = b"SECU-3 BLDR v2.2.[08.26]";

/// Эмулятор загрузчика.
pub struct MockBootloader {
    /// Профиль эмулируемого микроконтроллера.
    pub platform: Platform,
    /// Содержимое flash.
    pub flash: Vec<u8>,
    /// Содержимое EEPROM.
    pub eeprom: Vec<u8>,
    /// Всё, что клиент отправил, в порядке отправки.
    pub received: Vec<u8>,
    /// Испортить контрольную сумму следующего ответа.
    pub corrupt_next_checksum: bool,
    responses: VecDeque<u8>,
    pending: Vec<u8>,
}

impl Default for MockBootloader {
    fn default() -> Self {
        Self::new()
    }
}

impl MockBootloader {
    /// Создаёт эмулятор ATmega1284P с flash и EEPROM, заполненными `0xFF`.
    pub fn new() -> Self {
        Self::for_platform(ATMEGA1284P)
    }

    /// Создаёт эмулятор указанной платформы.
    pub fn for_platform(platform: Platform) -> Self {
        let mut flash = vec![0xffu8; platform.flash_total_size];
        let offset = platform.flash_total_size - platform.magic.len();
        flash[offset..].copy_from_slice(&platform.magic);
        Self {
            platform,
            flash,
            eeprom: vec![0xff; platform.eeprom_size],
            received: Vec::new(),
            corrupt_next_checksum: false,
            responses: VecDeque::new(),
            pending: Vec::new(),
        }
    }

    /// Загружает образ flash для ATmega1284P (дополняется `0xFF`).
    pub fn with_flash(image: &[u8]) -> Self {
        Self::with_flash_for_platform(ATMEGA1284P, image)
    }

    /// Загружает образ flash для указанной платформы.
    pub fn with_flash_for_platform(platform: Platform, image: &[u8]) -> Self {
        let mut mock = Self::for_platform(platform);
        let count = image.len().min(mock.flash.len());
        mock.flash[..count].copy_from_slice(&image[..count]);
        // Magic в конце flash всегда соответствует профилю, иначе проверка
        // платформы не сможет пройти.
        let offset = mock.flash.len() - platform.magic.len();
        mock.flash[offset..].copy_from_slice(&platform.magic);
        mock
    }

    /// Загружает образ EEPROM для ATmega1284P (дополняется `0xFF`).
    pub fn with_eeprom(image: &[u8]) -> Self {
        Self::with_eeprom_for_platform(ATMEGA1284P, image)
    }

    /// Загружает образ EEPROM для указанной платформы.
    pub fn with_eeprom_for_platform(platform: Platform, image: &[u8]) -> Self {
        let mut mock = Self::for_platform(platform);
        let count = image.len().min(mock.eeprom.len());
        mock.eeprom[..count].copy_from_slice(&image[..count]);
        mock
    }

    fn respond(&mut self, bytes: &[u8]) {
        self.responses.extend(bytes);
    }

    fn respond_data(&mut self, data: &[u8]) {
        let mut answer = Vec::with_capacity(1 + data.len() * 2 + 2);
        answer.push(b'<');
        answer.extend_from_slice(&hex_encode(data));
        answer.extend_from_slice(&hex_encode(&[self.next_checksum(data)]));
        self.respond(&answer);
    }

    fn respond_checksum(&mut self, data: &[u8]) {
        let mut answer = Vec::with_capacity(3);
        answer.push(b'<');
        answer.extend_from_slice(&hex_encode(&[self.next_checksum(data)]));
        self.respond(&answer);
    }

    fn next_checksum(&mut self, data: &[u8]) -> u8 {
        let mut checksum = crate::codec::xor_checksum(data);
        if self.corrupt_next_checksum {
            checksum ^= 0xff;
            self.corrupt_next_checksum = false;
        }
        checksum
    }

    fn process(&mut self) {
        loop {
            if self.pending.len() < 2 {
                return;
            }
            if self.pending[0] != b'!' {
                self.pending.remove(0);
                continue;
            }

            let digits = self.platform.page_address_digits;
            match self.pending[1] {
                b'I' => {
                    if self.pending.len() < 2 {
                        return;
                    }
                    self.pending.drain(..2);
                    let mut answer = vec![b'<'];
                    answer.extend_from_slice(MOCK_SIGNATURE);
                    self.respond(&answer);
                }
                b'T' => {
                    self.pending.drain(..2);
                    self.respond(b"<@");
                }
                b'R' => {
                    let command_len = 2 + digits;
                    if self.pending.len() < command_len {
                        return;
                    }
                    let page = decode_page(&self.pending[2..command_len], digits);
                    self.pending.drain(..command_len);
                    match page {
                        Some(page) if page < self.platform.flash_page_count() => {
                            let start = page * FLASH_PAGE_SIZE;
                            let data = self.flash[start..start + FLASH_PAGE_SIZE].to_vec();
                            self.respond_data(&data);
                        }
                        _ => self.respond(b"<?"),
                    }
                }
                b'P' => {
                    let command_len = 2 + digits;
                    let total_len = command_len + FLASH_PAGE_SIZE * 2;
                    if self.pending.len() < total_len {
                        return;
                    }
                    let page = decode_page(&self.pending[2..command_len], digits);
                    let mut data = vec![0u8; FLASH_PAGE_SIZE];
                    let decoded =
                        hex_decode_into(&self.pending[command_len..total_len], &mut data).is_ok();
                    self.pending.drain(..total_len);

                    match (page, decoded) {
                        (Some(page), true) if page < self.platform.flash_page_count() => {
                            let start = page * FLASH_PAGE_SIZE;
                            self.flash[start..start + FLASH_PAGE_SIZE].copy_from_slice(&data);
                            self.respond_checksum(&data);
                        }
                        _ => self.respond(b"<?"),
                    }
                }
                b'J' => {
                    self.pending.drain(..2);
                    let data = self.eeprom.clone();
                    self.respond_data(&data);
                }
                b'Y' => {
                    if self.pending.len() < 4 {
                        return;
                    }
                    let block =
                        decode_block(&self.pending[2..4], self.platform.eeprom_block_count());
                    self.pending.drain(..4);
                    match block {
                        Some(block) => {
                            let start = block * EEPROM_BLOCK_SIZE;
                            let data = self.eeprom[start..start + EEPROM_BLOCK_SIZE].to_vec();
                            self.respond_data(&data);
                        }
                        None => self.respond(b"<?"),
                    }
                }
                b'Z' => {
                    let total_len = 4 + EEPROM_BLOCK_SIZE * 2;
                    if self.pending.len() < total_len {
                        return;
                    }
                    let block =
                        decode_block(&self.pending[2..4], self.platform.eeprom_block_count());
                    let mut data = vec![0u8; EEPROM_BLOCK_SIZE];
                    let decoded = hex_decode_into(&self.pending[4..total_len], &mut data).is_ok();
                    self.pending.drain(..total_len);

                    match (block, decoded) {
                        (Some(block), true) => {
                            let start = block * EEPROM_BLOCK_SIZE;
                            self.eeprom[start..start + EEPROM_BLOCK_SIZE].copy_from_slice(&data);
                            self.respond_checksum(&data);
                        }
                        _ => self.respond(b"<?"),
                    }
                }
                b'W' => {
                    let total_len = 2 + self.platform.eeprom_size * 2;
                    if self.pending.len() < total_len {
                        return;
                    }
                    let mut data = vec![0u8; self.platform.eeprom_size];
                    let decoded = hex_decode_into(&self.pending[2..total_len], &mut data).is_ok();
                    self.pending.drain(..total_len);

                    if decoded {
                        self.eeprom.copy_from_slice(&data);
                        self.respond_checksum(&data);
                    } else {
                        self.respond(b"<?");
                    }
                }
                _ => {
                    self.pending.drain(..2);
                    self.respond(b"<?");
                }
            }
        }
    }
}

fn decode_page(ascii: &[u8], digits: usize) -> Option<usize> {
    if ascii.len() != digits {
        return None;
    }
    let mut page = 0usize;
    for &byte in ascii {
        page = (page << 4) | usize::from(crate::codec::parse_hex_digit(byte).ok()?);
    }
    Some(page)
}

fn decode_block(ascii: &[u8], block_count: usize) -> Option<usize> {
    let block = decode_page(ascii, 2)?;
    (block < block_count).then_some(block)
}

impl Transport for MockBootloader {
    type Error = io::Error;

    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.received.extend_from_slice(data);
        self.pending.extend_from_slice(data);
        self.process();
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), Self::Error> {
        if self.responses.len() < buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "эмулятор не подготовил достаточно байт ответа",
            ));
        }
        for target in buf {
            *target = self.responses.pop_front().expect("длина проверена");
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn discard_input(&mut self) -> Result<(), Self::Error> {
        self.responses.clear();
        Ok(())
    }
}
