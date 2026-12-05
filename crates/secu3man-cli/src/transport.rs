//! Транспорты CLI: COM-порт Windows, stdio и встроенный эмулятор.

use secu3man_bl::Transport;
use std::io::{self, Read, Write};

/// Поток stdin/stdout. Удобно, когда порт открывает внешний мост.
pub struct StdioTransport {
    input: io::Stdin,
    output: io::Stdout,
}

impl StdioTransport {
    /// Создаёт транспорт поверх stdin/stdout.
    pub fn new() -> Self {
        Self {
            input: io::stdin(),
            output: io::stdout(),
        }
    }
}

impl Default for StdioTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for StdioTransport {
    type Error = io::Error;

    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.output.write_all(data)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.input.read_exact(buf)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.output.flush()
    }
}

#[cfg(windows)]
mod windows_serial {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    type Handle = *mut c_void;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

    const PURGE_TXCLEAR: u32 = 0x0004;
    const PURGE_RXCLEAR: u32 = 0x0008;
    const ERROR_OPERATION_ABORTED: u32 = 995;

    #[repr(C)]
    struct Dcb {
        dcb_length: u32,
        baud_rate: u32,
        flags: u32,
        w_reserved: u16,
        xon_lim: u16,
        xoff_lim: u16,
        byte_size: u8,
        parity: u8,
        stop_bits: u8,
        xon_char: u8,
        xoff_char: u8,
        error_char: u8,
        eof_char: u8,
        evt_char: u8,
        w_reserved1: u16,
    }

    #[repr(C)]
    struct CommTimeouts {
        read_interval_timeout: u32,
        read_total_timeout_multiplier: u32,
        read_total_timeout_constant: u32,
        write_total_timeout_multiplier: u32,
        write_total_timeout_constant: u32,
    }

    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn SetCommState(handle: Handle, dcb: *const Dcb) -> i32;
        fn SetCommTimeouts(handle: Handle, timeouts: *const CommTimeouts) -> i32;
        fn PurgeComm(handle: Handle, flags: u32) -> i32;
        fn ReadFile(
            handle: Handle,
            buffer: *mut c_void,
            to_read: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            handle: Handle,
            buffer: *const c_void,
            to_write: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    /// COM-порт Windows.
    pub struct SerialTransport {
        handle: Handle,
    }

    impl SerialTransport {
        /// Открывает порт и настраивает 8N1 без управления потоком.
        pub fn open(port: &str, baud: u32) -> io::Result<Self> {
            let mut name: Vec<u16> = format!("\\\\.\\{port}").encode_utf16().collect();
            name.push(0);

            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("не удалось открыть {port}: {}", io::Error::last_os_error()),
                ));
            }

            // fBinary = 1, DTR_CONTROL_ENABLE = 1 (биты 4..5), RTS_CONTROL_ENABLE = 1 (биты 12..13).
            let dcb = Dcb {
                dcb_length: core::mem::size_of::<Dcb>() as u32,
                baud_rate: baud,
                flags: 0x0000_1011,
                w_reserved: 0,
                xon_lim: 0,
                xoff_lim: 0,
                byte_size: 8,
                parity: 0,
                stop_bits: 0,
                xon_char: 0x11,
                xoff_char: 0x13,
                error_char: 0,
                eof_char: 0x1a,
                evt_char: 0,
                w_reserved1: 0,
            };
            let timeouts = CommTimeouts {
                read_interval_timeout: 50,
                read_total_timeout_multiplier: 10,
                read_total_timeout_constant: 1000,
                write_total_timeout_multiplier: 10,
                write_total_timeout_constant: 1000,
            };

            let configured = unsafe {
                SetCommState(handle, &dcb) != 0
                    && SetCommTimeouts(handle, &timeouts) != 0
                    && PurgeComm(handle, PURGE_RXCLEAR | PURGE_TXCLEAR) != 0
            };
            if !configured {
                unsafe {
                    CloseHandle(handle);
                }
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    format!(
                        "не удалось настроить {port}: {}",
                        io::Error::last_os_error()
                    ),
                ));
            }

            Ok(Self { handle })
        }
    }

    impl Drop for SerialTransport {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }

    impl Transport for SerialTransport {
        type Error = io::Error;

        fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error> {
            let mut offset = 0;
            while offset < data.len() {
                let chunk = (data.len() - offset).min(256) as u32;
                let mut written = 0u32;
                let ok = unsafe {
                    WriteFile(
                        self.handle,
                        data[offset..].as_ptr() as *const c_void,
                        chunk,
                        &mut written,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        format!("запись в порт не удалась: {}", io::Error::last_os_error()),
                    ));
                }
                offset += written as usize;
            }
            Ok(())
        }

        fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), Self::Error> {
            let mut offset = 0;
            while offset < buf.len() {
                let chunk = (buf.len() - offset).min(256) as u32;
                let mut received = 0u32;
                let ok = unsafe {
                    ReadFile(
                        self.handle,
                        buf[offset..].as_mut_ptr() as *mut c_void,
                        chunk,
                        &mut received,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let code = unsafe { GetLastError() };
                    let kind = if code == ERROR_OPERATION_ABORTED {
                        io::ErrorKind::TimedOut
                    } else {
                        io::ErrorKind::Other
                    };
                    return Err(io::Error::new(
                        kind,
                        format!("чтение из порта не удалось (код {code})"),
                    ));
                }
                if received == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "порт не ответил за отведённое время",
                    ));
                }
                offset += received as usize;
            }
            Ok(())
        }

        fn flush(&mut self) -> Result<(), Self::Error> {
            // WriteFile синхронный; отдельный flush не нужен.
            Ok(())
        }

        fn discard_input(&mut self) -> Result<(), Self::Error> {
            unsafe {
                PurgeComm(self.handle, PURGE_RXCLEAR);
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod windows_serial {
    use super::*;

    /// Заглушка COM-порта на не-Windows платформах.
    pub struct SerialTransport;

    impl SerialTransport {
        /// Всегда возвращает ошибку.
        pub fn open(_port: &str, _baud: u32) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "COM-транспорт реализован только для Windows",
            ))
        }
    }

    impl Transport for SerialTransport {
        type Error = io::Error;

        fn write_all(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "нет COM-порта"))
        }

        fn read_exact(&mut self, _buf: &mut [u8]) -> Result<(), Self::Error> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "нет COM-порта"))
        }
    }
}

pub use windows_serial::SerialTransport;
