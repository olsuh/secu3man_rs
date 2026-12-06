use secu3man_bl::client::{Bootloader, Config, Delay};
use secu3man_bl::mock::MockBootloader;
use secu3man_bl::params::{
    crc16, parse_eeprom, parse_eeprom_or_record, parse_record, validate_record,
    CkpsCompatibilityError, ParameterError, TOWN_V49_MISSING_THRESHOLD_FACTOR,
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
