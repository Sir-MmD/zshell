//! Serial ports.

use super::{narrow, wide};
use crate::os::Line;
use std::io::{Error, ErrorKind, Result};
use tokio::net::windows::named_pipe::NamedPipeClient;
use windows_sys::Win32::Devices::Communication::{COMMTIMEOUTS, ClearCommBreak, DCB, EVENPARITY, GetCommState, MARKPARITY, NOPARITY, ODDPARITY, ONE5STOPBITS, ONESTOPBIT, SPACEPARITY, SetCommBreak, SetCommState, SetCommTimeouts, SetupComm, TWOSTOPBITS};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED, ERROR_FILE_NOT_FOUND, ERROR_GEN_FAILURE, ERROR_NO_SUCH_DEVICE, ERROR_OPERATION_ABORTED, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumValueW, RegOpenKeyExW};

/// The serial ports of this computer, as the drivers write them down.
pub fn ports() -> Vec<String> {
    let mut all = vec![];
    let path = wide(r"HARDWARE\DEVICEMAP\SERIALCOMM");
    // SAFETY: the buffers are on this stack and as long as they say, and the key is closed once.
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS { return all }
        for i in 0.. {
            let (mut name, mut value) = ([0u16; 256], [0u16; 128]);
            let (mut n, mut bytes) = (name.len() as u32, (value.len() * 2 - 2) as u32);
            if RegEnumValueW(key, i, name.as_mut_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut(), value.as_mut_ptr().cast(), &mut bytes) != ERROR_SUCCESS { break }
            all.push(narrow(&value));
        }
        RegCloseKey(key);
    }
    all.sort_by_key(|p| (p.len(), p.clone()));
    all
}

/// The port. Reading and writing in the background works for it just as for a pipe, which tokio knows.
pub struct Port { pipe: NamedPipeClient, handle: HANDLE }

// SAFETY: the handle is a number that any thread may use.
unsafe impl Send for Port {}
// SAFETY: as above.
unsafe impl Sync for Port {}

impl Port {
    pub fn open(path: &str, line: &Line) -> std::result::Result<Port, String> {
        let name = wide(&if path.starts_with(r"\\") { path.to_string() } else { format!(r"\\.\{path}") });
        // SAFETY: the name ends with a zero and lives until the call is over.
        let handle = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, std::ptr::null_mut()) };
        if handle == INVALID_HANDLE_VALUE {
            let e = Error::last_os_error();
            return Err(match e.raw_os_error().unwrap_or(0) as u32 {
                ERROR_FILE_NOT_FOUND => format!("There is no port {path}. Is the cable plugged in?"),
                ERROR_ACCESS_DENIED => format!("Another program uses {path}."),
                _ => format!("Could not open {path}: {e}"),
            });
        }
        if let Err(e) = set_up(handle, line) {
            // SAFETY: the handle was just opened and is not used after this.
            unsafe { CloseHandle(handle) };
            return Err(match e.kind() { ErrorKind::InvalidInput => format!("{path} does not know this speed, or another of these settings."), _ => format!("Could not set up {path}: {e}") });
        }
        // SAFETY: the handle is open for work in the background, and from here on belongs to the pipe alone.
        let pipe = unsafe { NamedPipeClient::from_raw_handle(handle.cast()) }.map_err(|e| e.to_string())?;
        Ok(Port { pipe, handle })
    }

    pub async fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        loop {
            self.pipe.readable().await?;
            match self.pipe.try_read(buffer) { Err(e) if e.kind() == ErrorKind::WouldBlock => {} done => return done }
        }
    }

    pub async fn write(&self, bytes: &[u8]) -> Result<usize> {
        loop {
            self.pipe.writable().await?;
            match self.pipe.try_write(bytes) { Err(e) if e.kind() == ErrorKind::WouldBlock => {} done => return done }
        }
    }

    /// Holds the line down, or lets it go.
    pub fn hold(&self, down: bool) {
        // SAFETY: the port is open for as long as this value lives.
        unsafe { if down { SetCommBreak(self.handle) } else { ClearCommBreak(self.handle) } };
    }

    /// Whether an error means that the port was pulled out.
    pub fn gone(e: &Error) -> bool {
        const GONE: [u32; 7] = [ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_GEN_FAILURE, ERROR_OPERATION_ABORTED, ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED, ERROR_NO_SUCH_DEVICE];
        e.raw_os_error().is_some_and(|n| GONE.contains(&(n as u32)))
    }
}

fn set_up(handle: HANDLE, line: &Line) -> Result<()> {
    let checked = |done: i32| if done != 0 { Ok(()) } else { Err(Error::last_os_error()) };
    // SAFETY: the port is open, and both structures are plain ones on this stack.
    unsafe {
        let mut d: DCB = std::mem::zeroed();
        d.DCBlength = size_of::<DCB>() as u32;
        checked(GetCommState(handle, &mut d))?;
        d.BaudRate = line.speed;
        d.ByteSize = line.data;
        d.StopBits = match line.stop.as_str() { "1" => ONESTOPBIT, "1.5" => ONE5STOPBITS, _ => TWOSTOPBITS };
        d.Parity = match line.parity.as_str() { "Odd" => ODDPARITY, "Even" => EVENPARITY, "Mark" => MARKPARITY, "Space" => SPACEPARITY, _ => NOPARITY };
        // The bits: binary 0, parity 1, CTS 2, DSR 3, DTR on 4, XON out 8, XON in 9, RTS on 12, RTS by itself 13.
        d._bitfield = 1 | 1 << 4 | u32::from(d.Parity != NOPARITY) << 1 | match line.flow.as_str() {
            "XON/XOFF" => 1 << 8 | 1 << 9 | 1 << 12,
            "RTS/CTS" => 1 << 2 | 1 << 13,
            _ => 1 << 12,
        };
        (d.XonChar, d.XoffChar, d.XonLim, d.XoffLim) = (0x11, 0x13, 2048, 512);
        SetupComm(handle, 16 * 1024, 16 * 1024);
        checked(SetCommState(handle, &d))?;
        // Reading waits for the first byte as long as it takes, and then only for bytes that come right behind it.
        checked(SetCommTimeouts(handle, &COMMTIMEOUTS { ReadIntervalTimeout: 1, ReadTotalTimeoutMultiplier: 0, ReadTotalTimeoutConstant: 0, WriteTotalTimeoutMultiplier: 0, WriteTotalTimeoutConstant: 0 }))
    }
}
