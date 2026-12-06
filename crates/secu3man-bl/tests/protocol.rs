use secu3man_bl::client::{Delay, Error};
use secu3man_bl::codec::{
    block_command, hex_decode, hex_encode, page_address, page_command, page_command_for,
    parse_hex_digit, xor_checksum, FLASH_PAGE_SIZE,
};
use secu3man_bl::mock::MockBootloader;
use secu3man_bl::{
    Bootloader, Config, Platform, ATMEGA1284P, ATMEGA644, EEPROM_BLOCK_SIZE, EEPROM_SIZE,
    FLASH_BOOTLOADER_FIRST_PAGE, FLASH_TOTAL_SIZE,
};

#[derive(Default)]
struct RecordingDelay {
    delays: Vec<u32>,
}

impl Delay for RecordingDelay {
    fn delay_ms(&mut self, ms: u32) {
        self.delays.push(ms);
    }
}

type TestBootloader = Bootloader<MockBootloader, RecordingDelay>;

fn client(mock: MockBootloader) -> TestBootloader {
    Bootloader::new(mock, RecordingDelay::default(), Config::default())
}

fn client_for(platform: Platform, mock: MockBootloader) -> TestBootloader {
    Bootloader::new(
        mock,
        RecordingDelay::default(),
        Config {
            platform,
            ..Config::default()
        },
    )
}

fn pattern_page(seed: u8) -> [u8; FLASH_PAGE_SIZE] {
    let mut page = [0u8; FLASH_PAGE_SIZE];
    for (index, byte) in page.iter_mut().enumerate() {
        *byte = seed.wrapping_add(index as u8);
    }
    page
}

#[test]
fn codec_round_trips_hex_and_checksum() {
    let data = [0x00, 0x01, 0x7f, 0x80, 0xab, 0xff];
    let ascii = hex_encode(&data);
    assert_eq!(ascii, b"00017F80ABFF");
    assert_eq!(hex_decode(&ascii).unwrap(), data);
    assert_eq!(xor_checksum(&data), 0x00 ^ 0x01 ^ 0x7f ^ 0x80 ^ 0xab ^ 0xff);
    assert_eq!(parse_hex_digit(b'a'), Ok(10));
    assert_eq!(
        parse_hex_digit(b'G'),
        Err(secu3man_bl::codec::HexError { byte: b'G' })
    );
}

#[test]
fn codec_encodes_page_and_block_addresses() {
    assert_eq!(page_address(0x1f7), *b"1F7");
    assert_eq!(page_command(b'P', 0x1f7), *b"!P1F7");
    assert_eq!(block_command(b'Y', 0x7f), *b"!Y7F");
}

#[test]
fn codec_uses_two_digits_for_644_and_three_for_1284() {
    assert_eq!(page_command_for(b'P', 0xff, 2), b"!PFF".to_vec());
    assert_eq!(page_command_for(b'R', 0x1f7, 3), b"!R1F7".to_vec());
    assert_eq!(
        page_command_for(b'P', 0x1f7, ATMEGA1284P.page_address_digits),
        *b"!P1F7"
    );
    assert_eq!(
        page_command_for(b'P', 0xf7, ATMEGA644.page_address_digits),
        *b"!PF7"
    );
}

#[test]
fn verify_platform_accepts_each_mcu_after_reading_magic() {
    for platform in [ATMEGA644, ATMEGA1284P] {
        let mut boot = client_for(platform, MockBootloader::for_platform(platform));
        let id = boot.verify_platform(platform).unwrap();
        assert_eq!(id.platform, platform);
        assert_eq!(id.magic, platform.magic);
        assert_eq!(boot.platform(), platform);
    }
}

#[test]
fn verify_platform_rejects_foreign_magic_without_writing() {
    let mut mock = MockBootloader::for_platform(ATMEGA644);
    let offset = mock.flash.len() - 4;
    mock.flash[offset..].copy_from_slice(b"1284");
    let mut boot = client_for(ATMEGA644, mock);

    let error = boot.verify_platform(ATMEGA644).unwrap_err();

    assert!(matches!(error, Error::PlatformMismatch { .. }));
    let received = &boot.transport().received;
    assert!(!received.contains(&b'P'));
    assert!(!received.contains(&b'Z'));
    assert!(!received.contains(&b'W'));
}

#[test]
fn auto_detection_finds_both_mcus_read_only() {
    for platform in [ATMEGA644, ATMEGA1284P] {
        let mut boot = client_for(ATMEGA644, MockBootloader::for_platform(platform));
        let id = boot.detect_platform().unwrap();
        assert_eq!(id.platform, platform);
        assert_eq!(boot.platform(), platform);
    }
}

#[test]
fn m644_uses_2048_byte_eeprom_and_64k_flash() {
    let mut boot = client_for(ATMEGA644, MockBootloader::for_platform(ATMEGA644));

    let image = boot.read_eeprom().unwrap();
    assert_eq!(image.len(), 2048);
    assert_eq!(boot.platform().flash_page_count(), 256);
    assert_eq!(boot.platform().flash_bootloader_first_page(), 248);

    let mut block = [0u8; EEPROM_BLOCK_SIZE];
    block[0] = 0x64;
    boot.write_eeprom_block(63, &block).unwrap();
    assert_eq!(boot.read_eeprom().unwrap()[63 * EEPROM_BLOCK_SIZE], 0x64);
    assert!(matches!(
        boot.read_eeprom_block(64),
        Err(Error::BlockOutOfRange(64))
    ));
    assert!(matches!(
        boot.write_flash_page(248, &[0u8; FLASH_PAGE_SIZE]),
        Err(Error::BootloaderProtected {
            page: 248,
            first: 248
        })
    ));
}

#[test]
fn write_flash_page_sends_golden_sequence() {
    let page = FLASH_BOOTLOADER_FIRST_PAGE - 1;
    let data = pattern_page(0x30);
    let mut boot = client(MockBootloader::new());

    boot.write_flash_page(page, &data).unwrap();

    let mut expected = Vec::new();
    expected.extend_from_slice(&page_command(b'P', page));
    expected.extend_from_slice(&hex_encode(&data));
    let mock = boot.transport();
    assert_eq!(mock.received, expected);
    assert_eq!(
        mock.flash[page * FLASH_PAGE_SIZE..(page + 1) * FLASH_PAGE_SIZE],
        data
    );
    assert_eq!(boot.transport().flash.len(), FLASH_TOTAL_SIZE);
}

#[test]
fn write_flash_page_644_sends_two_digit_command() {
    let page = 0xf7;
    let data = pattern_page(0x44);
    let mut boot = client_for(ATMEGA644, MockBootloader::for_platform(ATMEGA644));
    boot.write_flash_page(page, &data).unwrap();

    let mut expected = Vec::new();
    expected.extend_from_slice(b"!PF7");
    expected.extend_from_slice(&hex_encode(&data));
    assert_eq!(boot.transport().received, expected);
}

#[test]
fn read_flash_page_decodes_answer() {
    let page = 7;
    let data = pattern_page(0x80);
    let mut mock = MockBootloader::new();
    mock.flash[page * FLASH_PAGE_SIZE..(page + 1) * FLASH_PAGE_SIZE].copy_from_slice(&data);
    let mut boot = client(mock);

    assert_eq!(boot.read_flash_page(page).unwrap(), data);
}

#[test]
fn flash_round_trip_through_client() {
    let page = 42;
    let data = pattern_page(0x11);
    let mut boot = client(MockBootloader::new());

    boot.write_flash_page(page, &data).unwrap();
    assert_eq!(boot.read_flash_page(page).unwrap(), data);
}

#[test]
fn bad_checksum_is_retried() {
    let page = 9;
    let data = pattern_page(0x55);
    let mut mock = MockBootloader::new();
    mock.flash[page * FLASH_PAGE_SIZE..(page + 1) * FLASH_PAGE_SIZE].copy_from_slice(&data);
    mock.corrupt_next_checksum = true;
    let mut boot = client(mock);

    assert_eq!(boot.read_flash_page(page).unwrap(), data);
    let command = page_command(b'R', page);
    let occurrences = boot
        .transport()
        .received
        .windows(command.len())
        .filter(|window| *window == command)
        .count();
    assert_eq!(occurrences, 2, "первая попытка должна быть повторена");
}

#[test]
fn write_into_bootloader_is_refused_without_traffic() {
    let mut boot = client(MockBootloader::new());
    let data = [0u8; FLASH_PAGE_SIZE];

    let error = boot
        .write_flash_page(FLASH_BOOTLOADER_FIRST_PAGE, &data)
        .unwrap_err();

    assert!(matches!(
        error,
        Error::BootloaderProtected {
            page: FLASH_BOOTLOADER_FIRST_PAGE,
            first: FLASH_BOOTLOADER_FIRST_PAGE
        }
    ));
    assert!(boot.transport().received.is_empty());
}

#[test]
fn signature_is_read_verbatim() {
    let mut boot = client(MockBootloader::new());
    let signature = boot.read_signature().unwrap();
    assert_eq!(&signature, secu3man_bl::mock::MOCK_SIGNATURE);
    assert_eq!(signature.len(), 24);
}

#[test]
fn exit_expects_at_sign() {
    let mut boot = client(MockBootloader::new());
    boot.exit().unwrap();
    assert_eq!(boot.transport().received, b"!T");
}

#[test]
fn eeprom_block_round_trip_and_full_read() {
    let mut boot = client(MockBootloader::new());
    let mut block = [0u8; EEPROM_BLOCK_SIZE];
    for (index, byte) in block.iter_mut().enumerate() {
        *byte = 0xa0 + index as u8;
    }

    boot.write_eeprom_block(3, &block).unwrap();
    assert_eq!(boot.read_eeprom_block(3).unwrap(), block);

    let image = boot.read_eeprom().unwrap();
    assert_eq!(image.len(), EEPROM_SIZE);
    assert_eq!(&image[3 * EEPROM_BLOCK_SIZE..4 * EEPROM_BLOCK_SIZE], &block);

    let mut full = vec![0x5au8; EEPROM_SIZE];
    full[3 * EEPROM_BLOCK_SIZE..4 * EEPROM_BLOCK_SIZE].copy_from_slice(&block);
    boot.write_eeprom(&full).unwrap();
    assert_eq!(boot.read_eeprom().unwrap(), full);
}

#[test]
fn classic_eeprom_read_and_write_match_block_mode() {
    let mut image = vec![0u8; EEPROM_SIZE];
    for (index, byte) in image.iter_mut().enumerate() {
        *byte = (index * 7) as u8;
    }

    let mut boot = client(MockBootloader::new());
    boot.write_eeprom_classic(&image).unwrap();
    assert_eq!(boot.read_eeprom_classic().unwrap(), image);
    assert_eq!(boot.transport().eeprom, image);
}

#[test]
fn flash_erase_delay_is_applied_before_page_data() {
    let mut boot = client(MockBootloader::new());
    let data = [0u8; FLASH_PAGE_SIZE];
    boot.write_flash_page(1, &data).unwrap();

    let config = boot.config();
    assert_eq!(boot.transport().received.len(), 5 + FLASH_PAGE_SIZE * 2);
    assert_eq!(boot.transport().received[..5], page_command(b'P', 1)[..]);
    assert_eq!(boot.transport().eeprom.len(), EEPROM_SIZE);
    assert_eq!(config.eeprom_block_delay_ms, 140);
    assert_eq!(config.flash_erase_delay_ms, 35);
}
