//! Разбор записи параметров SECU-3 v4.9 (профиль `TOWN_V49`) из EEPROM.
//!
//! Профиль подтверждён дампами `town_003_params.bin` и `town_0060_params.bin`
//! и историческим `sources/tables.h` коммита `91569f4` (этап 040 в
//! `secu3app_rs`). В EEPROM лежит запись с абсолютного смещения 1:
//! 576 байт payload C `params_t` и двухбайтовый CRC-16 в конце.
//!
//! CRC считается отражённым полиномом `0xA001` с начальным значением
//! `0xFFFF` и хранится little-endian. Это тот же алгоритм, что `crc16()` в
//! прошивке C.
//!
//! Модуль только читает и разбирает байты. Он ничего не пишет ни в EEPROM,
//! ни в flash и не применяет параметры к двигателю.

/// Размер завершающего CRC-16 в байтах.
pub const PARAMETER_CRC_SIZE: usize = 2;
/// Абсолютное смещение записи параметров в EEPROM.
pub const TOWN_V49_RECORD_OFFSET: usize = 1;
/// Размер payload без CRC.
pub const TOWN_V49_PAYLOAD_SIZE: usize = 576;
/// Полный размер записи: payload плюс CRC.
pub const TOWN_V49_RECORD_SIZE: usize = TOWN_V49_PAYLOAD_SIZE + PARAMETER_CRC_SIZE;
/// Минимальная длина образа EEPROM, из которого можно взять запись.
pub const TOWN_V49_EEPROM_MIN: usize = TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE;

/// Начальное число захватов до поиска пропуска для v4.9.
///
/// Значение `fw_data.exdata.ckps_skip_trig` по умолчанию из `tables.c` v4.9.
/// Оно не входит в `params_t` и не читается из EEPROM.
pub const TOWN_V49_SKIP_TEETH: u16 = 5;
/// Q8-множитель порога пропуска для колеса 60-2 в v4.9.
///
/// Поле `ckps_mttf` в v4.9 ещё отсутствует, поэтому порог задан профилем.
pub const TOWN_V49_MISSING_THRESHOLD_FACTOR: u16 = 640;

/// Смещение `ckps_cogs_btdc` в payload.
pub const COGS_BTDC_OFFSET: usize = 108;
/// Смещение `ckps_ignit_cogs` в payload.
pub const IGNIT_COGS_OFFSET: usize = 109;
/// Смещение `ckps_engine_cyl` в payload.
pub const ENGINE_CYL_OFFSET: usize = 110;
/// Смещение `ckps_cogs_num` в payload.
pub const COGS_NUM_OFFSET: usize = 111;
/// Смещение `ckps_miss_num` в payload.
pub const MISS_NUM_OFFSET: usize = 112;
/// Смещение `inj_config[2]` в payload.
pub const INJ_CONFIG_OFFSET: usize = 231;
/// Смещение `inj_timing[2]` в payload.
pub const INJ_TIMING_OFFSET: usize = 271;
/// Смещение `inj_timing_crk[2]` в payload.
pub const INJ_TIMING_CRK_OFFSET: usize = 281;
/// Смещение `inj_anglespec` в payload.
pub const INJ_ANGLE_SPEC_OFFSET: usize = 321;

/// Минимальное число зубьев, поддерживаемое декодером CKPS.
pub const MIN_WHEEL_TEETH: u16 = 16;
/// Максимальное число зубьев, поддерживаемое декодером CKPS.
pub const MAX_WHEEL_TEETH: u16 = 200;
/// Максимальное число логических каналов.
pub const MAX_CKPS_CHANNELS: u8 = 8;

/// Ошибка чтения или разбора записи параметров.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterError {
    /// Данных меньше, чем нужно.
    TooShort {
        /// Фактическая длина.
        len: usize,
        /// Требуемая длина.
        need: usize,
    },
    /// Сохранённый CRC не совпал с вычисленным.
    ChecksumMismatch {
        /// CRC из последних двух байтов записи.
        stored: u16,
        /// CRC, вычисленный по payload.
        computed: u16,
    },
    /// Поле выходит за границы payload.
    FieldOutOfRange {
        /// Смещение поля.
        offset: usize,
        /// Требуемый размер поля.
        need: usize,
    },
    /// Размер входных данных не соответствует ни payload, ни записи, ни образу.
    InvalidInputLength {
        /// Фактическая длина.
        len: usize,
    },
}

impl core::fmt::Display for ParameterError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooShort { len, need } => {
                write!(f, "данных {len} байт, нужно минимум {need}")
            }
            Self::ChecksumMismatch { stored, computed } => write!(
                f,
                "CRC-16 записи 0x{stored:04X}, а по payload 0x{computed:04X}"
            ),
            Self::FieldOutOfRange { offset, need } => {
                write!(f, "поле по смещению {offset} требует {need} байт")
            }
            Self::InvalidInputLength { len } => write!(
                f,
                "размер {len} байт: ожидается payload {TOWN_V49_PAYLOAD_SIZE}, \
                 запись {TOWN_V49_RECORD_SIZE} или образ EEPROM не меньше {TOWN_V49_EEPROM_MIN}"
            ),
        }
    }
}

impl std::error::Error for ParameterError {}

/// Причина, по которой CKPS-геометрия не подходит декодеру.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CkpsCompatibilityError {
    /// Число зубьев вне поддерживаемого диапазона.
    UnsupportedWheelGeometry(u8),
    /// Число отсутствующих зубьев не меньше числа зубьев.
    MissingTeethOutOfRange {
        /// Число отсутствующих зубьев.
        missing: u8,
        /// Число зубьев на оборот.
        wheel: u8,
    },
    /// Число каналов вне диапазона 1…8.
    ChannelCountOutOfRange(u8),
    /// Базовый зуб ВМТ выходит за два оборота.
    BaseTdcCogOutOfRange {
        /// Базовый зуб ВМТ.
        cog: u8,
        /// Допустимый предел.
        limit: u16,
    },
}

impl core::fmt::Display for CkpsCompatibilityError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedWheelGeometry(wheel) => write!(
                f,
                "колесо {wheel} зубьев не поддерживается (нужно {MIN_WHEEL_TEETH}…{MAX_WHEEL_TEETH})"
            ),
            Self::MissingTeethOutOfRange { missing, wheel } => {
                write!(f, "пропусков {missing} при колесе {wheel} зубьев")
            }
            Self::ChannelCountOutOfRange(count) => {
                write!(f, "каналов {count}, допустимо 1…{MAX_CKPS_CHANNELS}")
            }
            Self::BaseTdcCogOutOfRange { cog, limit } => {
                write!(f, "базовый зуб ВМТ {cog} больше предела {limit}")
            }
        }
    }
}

impl std::error::Error for CkpsCompatibilityError {}

/// Параметры SECU-3 v4.9, нужные декодеру CKPS и впрыску.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TownV49Parameters {
    /// CRC-16, прочитанный из записи.
    pub crc: u16,
    /// `ckps_cogs_num`: число позиций зубьев на оборот.
    pub wheel_teeth: u8,
    /// `ckps_miss_num`: число отсутствующих зубьев.
    pub missing_teeth: u8,
    /// `ckps_engine_cyl`: число логических каналов.
    pub channel_count: u8,
    /// `ckps_cogs_btdc`: базовый номер зуба ВМТ.
    pub base_tdc_cog: u8,
    /// `ckps_ignit_cogs`: длительность импульса зажигания в зубах.
    pub ignition_cogs: u8,
    /// Q8-множитель порога пропуска из профиля v4.9.
    pub missing_threshold_factor: u16,
    /// Начальное число захватов до поиска пропуска.
    pub skip_teeth: u16,
    /// `inj_timing[2]`: углы работы, бензин/газ, градусы ×16.
    pub injection_timing_running_x16: [i16; 2],
    /// `inj_timing_crk[2]`: углы прокрутки, бензин/газ, градусы ×16.
    pub injection_timing_cranking_x16: [i16; 2],
    /// `inj_anglespec`: младшая тетрада — бензин, старшая — газ.
    pub injection_angle_spec: u8,
    /// `inj_config[2]`: старшая тетрада — режим, младшая — число впрысков.
    pub injection_config: [u8; 2],
}

/// CRC-16 прошивки SECU-3: отражённый полином `0xA001`, старт `0xFFFF`.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Проверяет CRC записи, у которой последние два байта — little-endian CRC.
pub fn validate_record(record: &[u8]) -> Result<(), ParameterError> {
    if record.len() < PARAMETER_CRC_SIZE {
        return Err(ParameterError::TooShort {
            len: record.len(),
            need: PARAMETER_CRC_SIZE,
        });
    }

    let payload_len = record.len() - PARAMETER_CRC_SIZE;
    let stored = u16::from_le_bytes([record[payload_len], record[payload_len + 1]]);
    let computed = crc16(&record[..payload_len]);
    if stored != computed {
        return Err(ParameterError::ChecksumMismatch { stored, computed });
    }
    Ok(())
}

/// Разбирает запись `TOWN_V49` начиная с её первого байта (без смещения 1).
pub fn parse_record(record: &[u8]) -> Result<TownV49Parameters, ParameterError> {
    if record.len() < TOWN_V49_RECORD_SIZE {
        return Err(ParameterError::TooShort {
            len: record.len(),
            need: TOWN_V49_RECORD_SIZE,
        });
    }
    let record = &record[..TOWN_V49_RECORD_SIZE];
    validate_record(record)?;

    let payload = &record[..TOWN_V49_PAYLOAD_SIZE];
    let crc = u16::from_le_bytes([
        record[TOWN_V49_PAYLOAD_SIZE],
        record[TOWN_V49_PAYLOAD_SIZE + 1],
    ]);

    Ok(TownV49Parameters {
        crc,
        wheel_teeth: read_u8(payload, COGS_NUM_OFFSET)?,
        missing_teeth: read_u8(payload, MISS_NUM_OFFSET)?,
        channel_count: read_u8(payload, ENGINE_CYL_OFFSET)?,
        base_tdc_cog: read_u8(payload, COGS_BTDC_OFFSET)?,
        ignition_cogs: read_u8(payload, IGNIT_COGS_OFFSET)?,
        missing_threshold_factor: TOWN_V49_MISSING_THRESHOLD_FACTOR,
        skip_teeth: TOWN_V49_SKIP_TEETH,
        injection_timing_running_x16: [
            read_i16(payload, INJ_TIMING_OFFSET)?,
            read_i16(payload, INJ_TIMING_OFFSET + 2)?,
        ],
        injection_timing_cranking_x16: [
            read_i16(payload, INJ_TIMING_CRK_OFFSET)?,
            read_i16(payload, INJ_TIMING_CRK_OFFSET + 2)?,
        ],
        injection_angle_spec: read_u8(payload, INJ_ANGLE_SPEC_OFFSET)?,
        injection_config: [
            read_u8(payload, INJ_CONFIG_OFFSET)?,
            read_u8(payload, INJ_CONFIG_OFFSET + 1)?,
        ],
    })
}

/// Разбирает образ EEPROM: запись берётся с абсолютного смещения 1.
///
/// Подходит и полный 4-килобайтный дамп, и его начало длиной 579 байт,
/// которое лежит в тестовых фикстурах.
pub fn parse_eeprom(image: &[u8]) -> Result<TownV49Parameters, ParameterError> {
    let record = image
        .get(TOWN_V49_RECORD_OFFSET..TOWN_V49_EEPROM_MIN)
        .ok_or(ParameterError::TooShort {
            len: image.len(),
            need: TOWN_V49_EEPROM_MIN,
        })?;
    parse_record(record)
}

/// Разбирает либо образ EEPROM (579 байт и больше), либо голую запись 578 байт.
pub fn parse_eeprom_or_record(data: &[u8]) -> Result<TownV49Parameters, ParameterError> {
    if data.len() > TOWN_V49_RECORD_SIZE {
        parse_eeprom(data)
    } else {
        parse_record(data)
    }
}

/// Что именно было во входном файле для записи параметров.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterInputKind {
    /// Голый payload 576 байт без CRC; CRC будет вычислен.
    Payload,
    /// Готовая запись 578 байт с проверенным CRC.
    Record,
    /// Образ EEPROM: запись берётся с absolute offset 1.
    Eeprom,
}

impl ParameterInputKind {
    /// Короткое описание для журнала CLI.
    pub fn description(self) -> &'static str {
        match self {
            Self::Payload => "payload 576 байт, CRC будет вычислен",
            Self::Record => "готовая запись 578 байт с верным CRC",
            Self::Eeprom => "образ EEPROM, запись с offset 1",
        }
    }
}

/// Приводит входной файл к записи `TOWN_V49` с проверенным CRC.
///
/// Поддерживаются три формы:
/// - payload 576 байт — CRC считается и дописывается;
/// - запись 578 байт — CRC обязан сойтись;
/// - образ EEPROM 579 байт и больше — берётся запись с offset 1, CRC обязан
///   сойтись.
pub fn record_from_input(
    input: &[u8],
) -> Result<([u8; TOWN_V49_RECORD_SIZE], ParameterInputKind), ParameterError> {
    match input.len() {
        TOWN_V49_PAYLOAD_SIZE => {
            let mut record = [0u8; TOWN_V49_RECORD_SIZE];
            record[..TOWN_V49_PAYLOAD_SIZE].copy_from_slice(input);
            let crc = crc16(&record[..TOWN_V49_PAYLOAD_SIZE]);
            record[TOWN_V49_PAYLOAD_SIZE..].copy_from_slice(&crc.to_le_bytes());
            Ok((record, ParameterInputKind::Payload))
        }
        TOWN_V49_RECORD_SIZE => {
            validate_record(input)?;
            let mut record = [0u8; TOWN_V49_RECORD_SIZE];
            record.copy_from_slice(input);
            Ok((record, ParameterInputKind::Record))
        }
        len if len > TOWN_V49_RECORD_SIZE => {
            let record = input
                .get(TOWN_V49_RECORD_OFFSET..TOWN_V49_EEPROM_MIN)
                .ok_or(ParameterError::InvalidInputLength { len })?;
            validate_record(record)?;
            let mut copy = [0u8; TOWN_V49_RECORD_SIZE];
            copy.copy_from_slice(record);
            Ok((copy, ParameterInputKind::Eeprom))
        }
        len => Err(ParameterError::InvalidInputLength { len }),
    }
}

/// План записи параметров: итоговый образ EEPROM и только изменённые блоки.
///
/// Байт 0 EEPROM и хвост последнего блока за пределами записи сохраняются из
/// текущего образа. Записывать нужно ровно `blocks`; `image` служит эталоном
/// для проверки чтением обратно.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordWritePlan {
    /// Полный образ EEPROM после записи.
    pub image: Vec<u8>,
    /// Изменённые блоки `(номер, 32 байта)` в порядке возрастания.
    pub blocks: Vec<(usize, [u8; crate::codec::EEPROM_BLOCK_SIZE])>,
}

/// Строит план записи записи `TOWN_V49` поверх текущего образа EEPROM.
///
/// Достаточно любого EEPROM, в который помещается запись: и 2 КиБ
/// (ATmega644 / SECU-3 Lite), и 4 КиБ (ATmega1284P / SECU-3T). Образ должен
/// содержать последний блок CRC целиком (минимум 608 байт). Хвост EEPROM за
/// записью сохраняется как есть.
pub fn plan_record_write(current: &[u8], record: &[u8]) -> Result<RecordWritePlan, ParameterError> {
    if current.len() < TOWN_V49_EEPROM_MIN {
        return Err(ParameterError::TooShort {
            len: current.len(),
            need: TOWN_V49_EEPROM_MIN,
        });
    }
    if record.len() != TOWN_V49_RECORD_SIZE {
        return Err(ParameterError::InvalidInputLength { len: record.len() });
    }
    validate_record(record)?;

    let block_size = crate::codec::EEPROM_BLOCK_SIZE;
    let first_block = TOWN_V49_RECORD_OFFSET / block_size;
    let last_block = (TOWN_V49_EEPROM_MIN - 1) / block_size;
    // CRC попадает в последний блок. Чтобы сохранить байты этого блока за
    // записью, образ EEPROM должен содержать блок целиком.
    let needed = (last_block + 1) * block_size;
    if current.len() < needed {
        return Err(ParameterError::TooShort {
            len: current.len(),
            need: needed,
        });
    }

    let mut image = current.to_vec();
    image[TOWN_V49_RECORD_OFFSET..TOWN_V49_EEPROM_MIN].copy_from_slice(record);

    let mut blocks = Vec::new();
    for block in first_block..=last_block {
        let start = block * block_size;
        let end = start + block_size;
        if image[start..end] != current[start..end] {
            let mut data = [0u8; crate::codec::EEPROM_BLOCK_SIZE];
            data.copy_from_slice(&image[start..end]);
            blocks.push((block, data));
        }
    }

    Ok(RecordWritePlan { image, blocks })
}

impl TownV49Parameters {
    /// Проверяет геометрию теми же правилами, что декодер CKPS в прошивке.
    pub fn check_ckps(&self) -> Result<(), CkpsCompatibilityError> {
        let wheel = u16::from(self.wheel_teeth);
        if !(MIN_WHEEL_TEETH..=MAX_WHEEL_TEETH).contains(&wheel) {
            return Err(CkpsCompatibilityError::UnsupportedWheelGeometry(
                self.wheel_teeth,
            ));
        }
        if u16::from(self.missing_teeth) >= wheel {
            return Err(CkpsCompatibilityError::MissingTeethOutOfRange {
                missing: self.missing_teeth,
                wheel: self.wheel_teeth,
            });
        }
        if self.channel_count == 0 || self.channel_count > MAX_CKPS_CHANNELS {
            return Err(CkpsCompatibilityError::ChannelCountOutOfRange(
                self.channel_count,
            ));
        }
        let limit = wheel.saturating_mul(2);
        if u16::from(self.base_tdc_cog) > limit {
            return Err(CkpsCompatibilityError::BaseTdcCogOutOfRange {
                cog: self.base_tdc_cog,
                limit,
            });
        }
        Ok(())
    }

    /// Режим впрыска для индекса топлива: 0 — бензин, 1 — газ.
    pub fn injection_mode_name(&self, fuel: usize) -> Option<&'static str> {
        let nibble = self.injection_config.get(fuel)? >> 4;
        Some(match nibble {
            0 => "центральный (ThrottleBody)",
            1 => "одновременный",
            2 => "попеременный, две группы",
            3 => "полупоследовательный",
            4 => "полностью последовательный",
            5 => "полупоследовательный с отдельными форсунками",
            _ => "неизвестный",
        })
    }

    /// Число впрысков за цикл для индекса топлива: 0 — бензин, 1 — газ.
    pub fn injection_squirts(&self, fuel: usize) -> Option<u8> {
        Some(self.injection_config.get(fuel)? & 0x0f)
    }

    /// Точка импульса для индекса топлива: 0 — бензин, 1 — газ.
    pub fn injection_angle_mode_name(&self, fuel: usize) -> Option<&'static str> {
        let shift = fuel * 4;
        let nibble = (self.injection_angle_spec >> shift) & 0x0f;
        Some(match nibble {
            0 => "начало",
            1 => "середина",
            2 => "конец",
            _ => "неизвестная",
        })
    }

    /// Угол в градусах с одним знаком после запятой из формата ×16.
    pub fn degrees_x16(value: i16) -> f32 {
        f32::from(value) / 16.0
    }

    /// Порог пропуска как число периодов Q8.
    pub fn missing_threshold(&self) -> f32 {
        f32::from(self.missing_threshold_factor) / 256.0
    }
}

fn read_u8(payload: &[u8], offset: usize) -> Result<u8, ParameterError> {
    payload
        .get(offset)
        .copied()
        .ok_or(ParameterError::FieldOutOfRange { offset, need: 1 })
}

fn read_i16(payload: &[u8], offset: usize) -> Result<i16, ParameterError> {
    let bytes = payload
        .get(offset..offset + 2)
        .ok_or(ParameterError::FieldOutOfRange { offset, need: 2 })?;
    Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
}
