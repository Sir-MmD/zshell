//! Serial ports.

use crate::os::Line;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use tokio::io::unix::AsyncFd;

/// The serial ports of this computer that lead somewhere.
#[cfg(target_os = "linux")]
pub fn ports() -> Vec<String> {
    let real = |name: &str| {
        // Computers list ports of an older kind that are not there. Their type is 0.
        !name.starts_with("ttyS") || std::fs::read_to_string(format!("/sys/class/tty/{name}/type")).is_ok_and(|t| t.trim() != "0")
    };
    let kinds = ["ttyUSB", "ttyACM", "ttyS", "ttyAMA", "rfcomm", "ttyXRUSB"];
    let names = std::fs::read_dir("/dev").into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    let mut all: Vec<String> = names.filter(|n| kinds.iter().any(|k| n.strip_prefix(k).is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit())))).filter(|n| real(n)).collect();
    all.sort_by_key(|n| (n.trim_end_matches(char::is_numeric).to_string(), n.len(), n.clone()));
    all.into_iter().map(|n| format!("/dev/{n}")).collect()
}

/// macOS has each port twice. The ones that begin with "cu" do not wait for a modem.
#[cfg(target_os = "macos")]
pub fn ports() -> Vec<String> {
    let names = std::fs::read_dir("/dev").into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    let mut all: Vec<String> = names.filter(|n| n.starts_with("cu.") && n != "cu.Bluetooth-Incoming-Port" && n != "cu.debug-console").map(|n| format!("/dev/{n}")).collect();
    all.sort();
    all
}

pub struct Port(AsyncFd<File>);

impl Port {
    pub fn open(path: &str, line: &Line) -> std::result::Result<Port, String> {
        let file = File::options().read(true).write(true).custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK).open(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => format!("There is no port {path}. Is the cable plugged in?"),
            ErrorKind::PermissionDenied => format!("You may not use {path}. Your user has to be in its group, which is uucp or dialout on most systems."),
            _ => format!("Could not open {path}: {e}."),
        })?;
        set_up(file.as_raw_fd(), line).map_err(|e| match e.raw_os_error() {
            Some(libc::ENOTTY) => format!("{path} is not a serial port."),
            Some(libc::EINVAL) => format!("{path} does not know this speed, or another of these settings."),
            _ => format!("Could not set up {path}: {e}."),
        })?;
        // SAFETY: the `AsyncFd` owns the file, so it stays open for as long as it is watched.
        unsafe { AsyncFd::register(file) }.map(Port).map_err(|e| e.to_string())
    }

    /// Zero bytes mean that the port is gone.
    pub async fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        loop {
            match self.0.readable().await?.try_io(|f| f.get_ref().read(buffer)) {
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                Ok(done) => return done,
                Err(_) => {}
            }
        }
    }

    pub async fn write(&self, bytes: &[u8]) -> Result<usize> {
        loop {
            match self.0.writable().await?.try_io(|f| f.get_ref().write(bytes)) {
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                Ok(done) => return done,
                Err(_) => {}
            }
        }
    }

    /// Holds the line down, or lets it go.
    pub fn hold(&self, down: bool) {
        // SAFETY: this switches the line on or off and touches no memory.
        unsafe { libc::ioctl(self.0.get_ref().as_raw_fd(), if down { libc::TIOCSBRK as _ } else { libc::TIOCCBRK as _ }) };
    }

    /// Whether an error means that the port was pulled out.
    pub fn gone(e: &Error) -> bool { matches!(e.raw_os_error(), Some(libc::EIO | libc::ENXIO | libc::ENODEV)) }
}

fn checked(result: i32) -> Result<()> { if result == 0 { Ok(()) } else { Err(Error::last_os_error()) } }

#[cfg(target_os = "linux")]
fn set_up(fd: i32, line: &Line) -> Result<()> {
    // SAFETY: the port is open, and the structure is a plain C one that the kernel fills in first.
    unsafe {
        let mut t: libc::termios2 = std::mem::zeroed();
        checked(libc::ioctl(fd, libc::TCGETS2, &mut t))?;
        (t.c_iflag, t.c_oflag, t.c_lflag) = (0, 0, 0);
        t.c_cflag = libc::CREAD | libc::CLOCAL | libc::BOTHER;
        t.c_cflag |= match line.data { 5 => libc::CS5, 6 => libc::CS6, 7 => libc::CS7, _ => libc::CS8 };
        // One and a half stop bits only exist together with five data bits.
        if line.stop != "1" { t.c_cflag |= libc::CSTOPB }
        t.c_cflag |= match line.parity.as_str() {
            "Odd" => libc::PARENB | libc::PARODD,
            "Even" => libc::PARENB,
            "Mark" => libc::PARENB | libc::PARODD | libc::CMSPAR,
            "Space" => libc::PARENB | libc::CMSPAR,
            _ => 0,
        };
        match line.flow.as_str() {
            "XON/XOFF" => t.c_iflag |= libc::IXON | libc::IXOFF,
            "RTS/CTS" => t.c_cflag |= libc::CRTSCTS,
            _ => {}
        }
        (t.c_ispeed, t.c_ospeed) = (line.speed, line.speed);
        (t.c_cc[libc::VMIN], t.c_cc[libc::VTIME], t.c_cc[libc::VSTART], t.c_cc[libc::VSTOP]) = (1, 0, 0x11, 0x13);
        checked(libc::ioctl(fd, libc::TCSETS2, &t))?;
        // Nobody else should read half of the text.
        libc::ioctl(fd, libc::TIOCEXCL);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn set_up(fd: i32, line: &Line) -> Result<()> {
    if matches!(line.parity.as_str(), "Mark" | "Space") { return Err(Error::new(ErrorKind::Unsupported, "macOS does not know the parity Mark or Space")) }
    // SAFETY: the port is open, and the structure is a plain C one that the system fills in first.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        checked(libc::tcgetattr(fd, &mut t))?;
        (t.c_iflag, t.c_oflag, t.c_lflag) = (0, 0, 0);
        t.c_cflag = libc::CREAD | libc::CLOCAL;
        t.c_cflag |= match line.data { 5 => libc::CS5, 6 => libc::CS6, 7 => libc::CS7, _ => libc::CS8 };
        if line.stop != "1" { t.c_cflag |= libc::CSTOPB }
        t.c_cflag |= match line.parity.as_str() { "Odd" => libc::PARENB | libc::PARODD, "Even" => libc::PARENB, _ => 0 };
        match line.flow.as_str() {
            "XON/XOFF" => t.c_iflag |= libc::IXON | libc::IXOFF,
            "RTS/CTS" => t.c_cflag |= libc::CRTSCTS,
            _ => {}
        }
        (t.c_cc[libc::VMIN], t.c_cc[libc::VTIME], t.c_cc[libc::VSTART], t.c_cc[libc::VSTOP]) = (1, 0, 0x11, 0x13);
        // Any speed goes, but it has to be told in a second step. The first one needs some speed that is always there.
        libc::cfsetspeed(&mut t, libc::B9600);
        checked(libc::tcsetattr(fd, libc::TCSANOW, &t))?;
        const IOSSIOSPEED: libc::c_ulong = 0x8008_5402;
        let speed = libc::speed_t::from(line.speed);
        checked(libc::ioctl(fd, IOSSIOSPEED, &speed))?;
        libc::ioctl(fd, libc::TIOCEXCL as _);
    }
    Ok(())
}
