use secu3man_bl::client::{Bootloader, Config, Delay};
use secu3man_bl::mock::MockBootloader;
use secu3man_bl::params::{
    crc16, parse_eeprom, parse_eeprom_or_record, parse_record, plan_record_write,
    record_from_input, validate_record, CkpsCompatibilityError, ParameterError, ParameterInputKind,
    TOWN_V49_EEPROM_MIN, TOWN_V49_MISSING_THRESHOLD_FACTOR, TOWN_V49_PAYLOAD_SIZE,
    TOWN_V49_RECORD_OFFSET, TOWN_V49_RECORD_SIZE, TOWN_V49_SKIP_TEETH,
};

const TOWN_003: &[u8] = include_bytes!("testdata/town_003_params.bin");
const TOWN_0060: &[u8] = include_bytes!("testdata/town_0060_params.bin");

struct NoDelay;

impl Delay for NoDelay {
    fn delay_ms(&mut self, _ms: u32) {}
}

#[test]
fn crc16_matches_c_reference_vector() {
    assert_eq!(crc16(b"123456789"), 0x4b37);
}

#[test]
fn town_v49_parses_real_60_2_dump() {
    let params = parse_eeprom(TOWN_003).expect("CRC и поля Town_003 должны разбираться");

    assert_eq!(params.crc, 0x3f6e);
    assert_eq!(params.wheel_teeth, 60);
    assert_eq!(params.missing_teeth, 2);
    assert_eq!(params.channel_count, 4);
    assert_eq!(params.base_tdc_cog, 20);
    assert_eq!(params.ignition_cogs, 10);
    assert_eq!(
        params.missing_threshold_factor,
        TOWN_V49_MISSING_THRESHOLD_FACTOR
    );
    assert_eq!(params.skip_teeth, TOWN_V49_SKIP_TEETH);
    assert_eq!(params.injection_timing_running_x16, [0, 0]);
    assert_eq!(params.injection_timing_cranking_x16, [0, 0]);
    assert_eq!(params.injection_angle_spec, 0);
    assert_eq!(params.injection_config, [0x12, 0x12]);
    assert_eq!(params.injection_mode_name(0), Some("одновременный"));
    assert_eq!(params.injection_squirts(0), Some(2));
    assert_eq!(params.injection_angle_mode_name(0), Some("начало"));
    assert_eq!(params.missing_threshold(), 2.5);
    assert_eq!(params.check_ckps(), Ok(()));
}

#[test]
fn town_v49_parses_distributor_dump_and_rejects_geometry() {
    let params = parse_eeprom(TOWN_0060).expect("CRC и поля Town_0060 должны разбираться");

    assert_eq!(params.wheel_teeth, 4);
    assert_eq!(params.missing_teeth, 0);
    assert_eq!(params.channel_count, 4);
    assert_eq!(params.base_tdc_cog, 1);
    assert_eq!(params.ignition_cogs, 10);
    assert_eq!(
        params.check_ckps(),
        Err(CkpsCompatibilityError::UnsupportedWheelGeometry(4))
    );
}

#[test]
fn town_v49_rejects_corrupted_crc() {
    let mut record =
        TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE].to_vec();
    record[0] ^= 0xff;

    assert!(matches!(
        parse_record(&record),
        Err(ParameterError::ChecksumMismatch { .. })
    ));
}

#[test]
fn town_v49_rejects_short_data() {
    assert_eq!(
        parse_record(&[0u8; 10]),
        Err(ParameterError::TooShort {
            len: 10,
            need: TOWN_V49_RECORD_SIZE,
        })
    );
    assert!(matches!(
        parse_eeprom(&TOWN_003[..100]),
        Err(ParameterError::TooShort { .. })
    ));
    assert!(matches!(
        validate_record(&[0u8]),
        Err(ParameterError::TooShort { .. })
    ));
}

#[test]
fn parse_eeprom_or_record_accepts_both_shapes() {
    let record = &TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE];

    let from_eeprom = parse_eeprom_or_record(TOWN_003).unwrap();
    let from_record = parse_eeprom_or_record(record).unwrap();
    assert_eq!(from_eeprom, from_record);
    assert_eq!(from_record.crc, 0x3f6e);
}

#[test]
fn eeprom_read_through_client_then_parse() {
    let mut boot = Bootloader::new(
        MockBootloader::with_eeprom(TOWN_003),
        NoDelay,
        Config::default(),
    );
    let image = boot.read_eeprom().unwrap();

    assert_eq!(image.len(), secu3man_bl::EEPROM_SIZE);
    assert_eq!(&image[..TOWN_003.len()], TOWN_003);

    let params = parse_eeprom(&image).unwrap();
    assert_eq!(params.wheel_teeth, 60);
    assert_eq!(params.check_ckps(), Ok(()));
}

#[test]
fn full_4k_image_with_record_at_offset_one_parses() {
    let mut image = vec![0xffu8; secu3man_bl::EEPROM_SIZE];
    image[..TOWN_003.len()].copy_from_slice(TOWN_003);

    let params = parse_eeprom(&image).unwrap();
    assert_eq!(params.wheel_teeth, 60);
    assert_eq!(params.missing_teeth, 2);
}

fn record_with_crc(payload: &[u8]) -> Vec<u8> {
    let mut record = payload.to_vec();
    record.extend_from_slice(&crc16(payload).to_le_bytes());
    record
}

#[test]
fn record_from_input_accepts_payload_record_and_eeprom() {
    let record = &TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE];
    let payload = &record[..TOWN_V49_PAYLOAD_SIZE];

    let (from_payload, kind) = record_from_input(payload).unwrap();
    assert_eq!(kind, ParameterInputKind::Payload);
    assert_eq!(&from_payload[..], record);

    let (from_record, kind) = record_from_input(record).unwrap();
    assert_eq!(kind, ParameterInputKind::Record);
    assert_eq!(&from_record[..], record);

    let (from_eeprom, kind) = record_from_input(TOWN_003).unwrap();
    assert_eq!(kind, ParameterInputKind::Eeprom);
    assert_eq!(&from_eeprom[..], record);
}

#[test]
fn record_from_input_rejects_bad_length_and_crc() {
    assert_eq!(
        record_from_input(&[0u8; TOWN_V49_RECORD_SIZE - 1]),
        Err(ParameterError::InvalidInputLength {
            len: TOWN_V49_RECORD_SIZE - 1,
        })
    );

    let mut record =
        TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE].to_vec();
    record[0] ^= 0xff;
    assert!(matches!(
        record_from_input(&record),
        Err(ParameterError::ChecksumMismatch { .. })
    ));
}

#[test]
fn plan_record_write_touches_only_changed_blocks_and_preserves_edges() {
    let mut current = vec![0xaau8; secu3man_bl::EEPROM_SIZE];
    current[..TOWN_003.len()].copy_from_slice(TOWN_003);

    let mut payload =
        TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_PAYLOAD_SIZE].to_vec();
    // ckps_cogs_num: 60 -> 36, это байт 112 EEPROM (блок 3).
    payload[111] = 36;
    let new_record = record_with_crc(&payload);

    let plan = plan_record_write(&current, &new_record).unwrap();
    let blocks: Vec<usize> = plan.blocks.iter().map(|(block, _)| *block).collect();
    assert_eq!(
        blocks,
        vec![3, 18],
        "CRC лежит в блоке 18, поле — в блоке 3"
    );

    assert_eq!(plan.image[0], current[0], "байт 0 EEPROM не трогается");
    assert_eq!(
        &plan.image[TOWN_V49_EEPROM_MIN..],
        &current[TOWN_V49_EEPROM_MIN..],
        "хвост EEPROM за записью сохраняется"
    );
    assert_eq!(
        &plan.image[TOWN_V49_RECORD_OFFSET..TOWN_V49_EEPROM_MIN],
        &new_record[..]
    );
    assert_eq!(&plan.image[..32], &current[..32], "блок 0 не меняется");
}

#[test]
fn plan_record_write_works_on_2k_eeprom_and_requires_last_block() {
    let record = &TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_RECORD_SIZE];

    let current = vec![0xffu8; 2048];
    let plan = plan_record_write(&current, record).unwrap();
    assert_eq!(plan.image.len(), 2048);
    assert!(plan.blocks.iter().all(|(block, _)| *block <= 18));

    let too_short = vec![0xffu8; 579];
    assert_eq!(
        plan_record_write(&too_short, record),
        Err(ParameterError::TooShort {
            len: 579,
            need: 608
        })
    );

    let exact = vec![0xffu8; 608];
    assert_eq!(plan_record_write(&exact, record).unwrap().image.len(), 608);
}

#[test]
fn write_plan_through_mock_matches_readback() {
    let mut current = vec![0xffu8; secu3man_bl::EEPROM_SIZE];
    current[..TOWN_003.len()].copy_from_slice(TOWN_003);

    let mut payload =
        TOWN_003[TOWN_V49_RECORD_OFFSET..TOWN_V49_RECORD_OFFSET + TOWN_V49_PAYLOAD_SIZE].to_vec();
    payload[111] = 36;
    let new_record = record_with_crc(&payload);
    let plan = plan_record_write(&current, &new_record).unwrap();

    let mut boot = Bootloader::new(
        MockBootloader::with_eeprom(&current),
        NoDelay,
        Config::default(),
    );
    for (block, data) in &plan.blocks {
        boot.write_eeprom_block(*block, data).unwrap();
    }

    let readback = boot.read_eeprom().unwrap();
    assert_eq!(readback, plan.image);
    let params = parse_eeprom(&readback).unwrap();
    assert_eq!(params.wheel_teeth, 36);
    assert_eq!(
        params.crc,
        u16::from_le_bytes([new_record[576], new_record[577]])
    );
}
