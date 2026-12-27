//! Printing through the dialog of the desktop.

use crate::print::Paper;
use std::io::{Seek, Write};

/// Shows the print dialog of the desktop and prints. False when the user cancelled.
pub async fn send(paper: Paper) -> Result<bool, String> {
    use ashpd::desktop::{ResponseError, print::{PrintProxy, Settings, PageSetup, PreparePrintOptions, PrintOptions}};
    let title = paper.title.clone();
    let work = async {
        let mut file = std::fs::File::from(memory().map_err(ashpd::Error::IO)?);
        file.write_all(&paper.pdf())?;
        file.rewind()?;
        let proxy = PrintProxy::new().await?;
        let ready = proxy.prepare_print(None, &title, Settings::default(), PageSetup::default(), PreparePrintOptions::default().set_modal(true)).await?.response()?;
        proxy.print(None, &title, &file, PrintOptions::default().set_token(ready.token).set_modal(true)).await?.response()
    };
    match work.await {
        Ok(()) => Ok(true),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(false),
        Err(e) => Err(format!("Could not print: {}", super::dialogs::reason(&e))),
    }
}

/// A file that only exists in memory.
fn memory() -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    // SAFETY: the name is a valid C string, and the new descriptor belongs to nobody else.
    unsafe {
        match libc::memfd_create(c"zshell-print".as_ptr(), libc::MFD_CLOEXEC) {
            -1 => Err(std::io::Error::last_os_error()),
            fd => Ok(std::os::fd::OwnedFd::from_raw_fd(fd)),
        }
    }
}
