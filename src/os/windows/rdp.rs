//! Remote Desktop with the program that belongs to Windows. It gets everything in a file, the password locked for this user.

use super::wide;
use crate::desktop::{Plan, Size};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::{LocalFree, RECT};
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData};
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

pub const HERE: bool = true;

/// The file for the program. It goes away with this value.
pub struct Papers(PathBuf);
impl Drop for Papers {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
}

/// The password so that only this user can read it, as the program wants it.
fn locked(password: &str) -> Option<String> {
    let mut text = zeroize::Zeroizing::new(password.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
    let name = wide("psw");
    let given = CRYPT_INTEGER_BLOB { cbData: text.len() as u32, pbData: text.as_mut_ptr() };
    let mut made = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input is as long as it says. The output is copied and then given back once.
    unsafe {
        if CryptProtectData(&given, name.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut made) == 0 { return None }
        let out = std::slice::from_raw_parts(made.pbData, made.cbData as usize).iter().map(|b| format!("{b:02X}")).collect();
        LocalFree(made.pbData.cast());
        Some(out)
    }
}

/// `door` is a port on this computer that leads to the server.
fn lines(plan: &Plan, password: &str, door: Option<u16>) -> Result<String, String> {
    let there = if plan.host.contains(':') { format!("[{}]", plan.host) } else { plan.host.clone() };
    let mut desk = RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    // SAFETY: Windows writes the rectangle, which is on this stack.
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut desk).cast(), 0) };
    let (wide, tall) = match plan.size { Size::Of(w, h) => (w as i32, h as i32), _ => (desk.right - desk.left, desk.bottom - desk.top) };
    let on = i32::from;
    let mut all = vec![
        match door { Some(p) => format!("full address:s:127.0.0.1:{p}"), None => format!("full address:s:{there}:{}", plan.port) },
        format!("username:s:{}", plan.user),
        format!("screen mode id:i:{}", if plan.size == Size::Full { 2 } else { 1 }),
        format!("desktopwidth:i:{wide}"),
        format!("desktopheight:i:{tall}"),
        format!("session bpp:i:{}", plan.colors),
        format!("smart sizing:i:{}", on(plan.scale)),
        format!("dynamic resolution:i:{}", on(!plan.scale)),
        format!("keyboardhook:i:{}", on(plan.keys)),
        format!("audiomode:i:{}", plan.sound),
        "redirectclipboard:i:1".into(),
        format!("drivestoredirect:s:{}", if plan.share.is_some() { "*" } else { "" }),
        format!("autoreconnection enabled:i:{}", on(plan.again)),
        "authentication level:i:2".into(),
        "prompt for credentials:i:0".into(),
    ];
    if let Some(p) = locked(password).filter(|_| !password.is_empty()) { all.push(format!("password 51:b:{p}")) }
    if all.iter().any(|w| w.contains(['\n', '\r', '\0'])) { return Err("A name with a line break cannot be used.".into()) }
    Ok(all.join("\r\n") + "\r\n")
}

pub async fn start(plan: &Plan, password: &str, door: Option<u16>) -> Result<(Child, Papers), String> {
    let text = lines(plan, password, door)?;
    // The name of the file is the title of the window.
    let folder = std::env::temp_dir().join(format!("zshell-{}", crate::store::new_uid()));
    std::fs::create_dir(&folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
    let file = Papers(folder.join(format!("{}.rdp", super::files::name(&plan.name))));
    // The program reads other letters than those of English only this way.
    let bytes: Vec<u8> = [0xFEFFu16].into_iter().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&file.0, bytes).map_err(|e| format!("Could not write {}: {e}", file.0.display()))?;
    let program = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join(r"System32\mstsc.exe");
    let mut command = Command::new(&program);
    command.arg(&file.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let child = command.spawn().map_err(|e| format!("Could not start the Remote Desktop program of Windows: {e}"))?;
    Ok((child, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_for_the_program() {
        let plan = Plan {
            name: "Desk".into(), uid: String::new(), host: "box".into(), port: 3389, user: r"HOME\ann".into(), way: Default::default(), size: Size::Of(1024, 768),
            scale: false, colors: 32, keys: true, share: None, sound: 2, again: true,
        };
        let text = lines(&plan, "secret", None).unwrap();
        assert!(text.contains("full address:s:box:3389\r\n") && text.contains("username:s:HOME\\ann\r\n") && text.contains("desktopwidth:i:1024\r\n"), "{text}");
        assert!(text.contains("password 51:b:") && !text.contains("secret"));
        assert!(lines(&plan, "", Some(4000)).unwrap().contains("full address:s:127.0.0.1:4000\r\n"));
        assert!(lines(&Plan { user: "a\r\nb".into(), ..plan }, "", None).is_err());
    }
}
