//! A shell in a console without a window, which Windows calls a pseudo console. What it shows comes through a pipe.

use super::wide;
use crate::screen::Size;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

/// The console. It is closed once, by whoever comes first: the end of the shell, or the end of the tab.
struct Console(Mutex<Option<HPCON>>);

// SAFETY: the value is a handle that any thread may use, and the lock lets one of them at a time.
unsafe impl Send for Console {}
// SAFETY: as above.
unsafe impl Sync for Console {}

impl Console {
    fn close(&self) {
        let console = self.0.lock().unwrap().take();
        // SAFETY: it was open until now, and nobody can get hold of it any more.
        if let Some(c) = console { unsafe { ClosePseudoConsole(c) } }
    }
}

/// A process that is closed with this value.
struct Process(HANDLE);
// SAFETY: the handle is a number that any thread may use.
unsafe impl Send for Process {}
// SAFETY: as above.
unsafe impl Sync for Process {}
impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: it was opened for this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Shell { console: Arc<Console>, process: Arc<Process>, pid: u32, input: NamedPipeServer, output: NamedPipeServer, code: watch::Receiver<Option<i32>> }

/// The command for a choice in the options. Anything else is a command already.
fn command(choice: &str) -> String {
    let given = |variable: &str, rest: &str| std::env::var_os(variable).map(|f| Path::new(&f).join(rest)).filter(|p| p.is_file());
    match choice {
        "" | "Command Prompt" => std::env::var("COMSPEC").ok().filter(|c| !c.is_empty()).map_or_else(|| "cmd.exe".into(), |c| format!("\"{c}\"")),
        "PowerShell" => "powershell.exe -NoLogo".into(),
        "PowerShell 7" => "pwsh.exe -NoLogo".into(),
        "WSL" => "wsl.exe".into(),
        "Git Bash" => {
            let found = ["ProgramFiles", "ProgramFiles(x86)"].iter().find_map(|v| given(v, r"Git\bin\bash.exe")).or_else(|| given("LOCALAPPDATA", r"Programs\Git\bin\bash.exe"));
            found.map_or_else(|| "bash.exe --login -i".into(), |p| format!("\"{}\" --login -i", p.display()))
        }
        other => other.into(),
    }
}

/// The variables of this program and a few more, as Windows wants them: sorted, each with a zero, and one more at the end.
fn variables(more: &[(&str, &str)]) -> Vec<u16> {
    let mut all: Vec<(String, String)> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    all.retain(|(k, _)| k != super::OWN_MENUS && more.iter().all(|(m, _)| !m.eq_ignore_ascii_case(k)));
    all.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    all.sort_by_key(|(k, _)| k.to_uppercase());
    all.iter().flat_map(|(k, v)| wide(&format!("{k}={v}"))).chain([0]).collect()
}

/// A pipe whose near end works in the background, as tokio needs it. The console gets the far end.
fn pipe(inbound: bool) -> Result<(NamedPipeServer, HANDLE)> {
    let name = format!(r"\\.\pipe\zshell-{}-{}", std::process::id(), crate::store::new_uid());
    let near = ServerOptions::new().access_inbound(inbound).access_outbound(!inbound).first_pipe_instance(true).max_instances(1).create(&name)?;
    let name = wide(&name);
    // SAFETY: the name ends with a zero and lives until the call is over.
    let far = unsafe { CreateFileW(name.as_ptr(), if inbound { GENERIC_WRITE } else { GENERIC_READ }, 0, null(), OPEN_EXISTING, 0, null_mut()) };
    if far == INVALID_HANDLE_VALUE { return Err(Error::last_os_error()) }
    // The far end is there already, so this is only a word to tokio, which begins to read then.
    if let Some(Err(e)) = futures_util::FutureExt::now_or_never(near.connect()) {
        // SAFETY: nobody else has the far end yet.
        unsafe { CloseHandle(far) };
        return Err(e);
    }
    Ok((near, far))
}

fn coord(size: Size) -> COORD { COORD { X: size.cols.clamp(1, 9999) as i16, Y: size.rows.clamp(1, 9999) as i16 } }

impl Shell {
    /// `program` is one of `SHELLS`, or empty for the usual one.
    pub fn start(program: &str, folder: Option<PathBuf>, env: &[(&str, &str)], size: Size) -> Result<Shell> {
        let (input, their_input) = pipe(false)?;
        let (output, their_output) = pipe(true)?;
        let mut console: HPCON = 0;
        // SAFETY: both ends are open. The console makes copies of them, so ours are closed here in any case.
        let made = unsafe {
            let made = CreatePseudoConsole(coord(size), their_input, their_output, 0, &mut console);
            CloseHandle(their_input);
            CloseHandle(their_output);
            made
        };
        if made < 0 { return Err(Error::from_raw_os_error(made)) }
        let console = Arc::new(Console(Mutex::new(Some(console))));
        let (process, pid) = match begin(&console, &command(program), folder.filter(|f| f.is_dir()), env) { Ok(p) => p, Err(e) => { console.close(); return Err(e) } };
        let process = Arc::new(process);
        let (tell, code) = watch::channel(None);
        let (watched, its_console) = (process.clone(), console.clone());
        std::thread::Builder::new().name("shell".into()).spawn(move || {
            let mut code = 0;
            // SAFETY: the process stays open for as long as `watched` lives.
            let ended = unsafe { WaitForSingleObject(watched.0, INFINITE) == WAIT_OBJECT_0 && GetExitCodeProcess(watched.0, &mut code) != 0 };
            let _ = tell.send(Some(if ended { code as i32 } else { -1 }));
            // The console would stay without its shell. Closing it also brings out the last text.
            its_console.close();
        })?;
        Ok(Shell { console, process, pid, input, output, code })
    }

    pub fn pid(&self) -> u32 { self.pid }

    pub fn resize(&mut self, size: Size) {
        // SAFETY: the console cannot be closed while the lock is held.
        if let Some(c) = &*self.console.0.lock().unwrap() { unsafe { ResizePseudoConsole(*c, coord(size)) }; }
    }

    /// Zero bytes mean that the shell is gone.
    pub async fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        loop {
            self.output.readable().await?;
            match self.output.try_read(buffer) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(0),
                done => return done,
            }
        }
    }

    pub async fn write(&self, bytes: &[u8]) -> Result<usize> {
        loop {
            self.input.writable().await?;
            match self.input.try_write(bytes) { Err(e) if e.kind() == ErrorKind::WouldBlock => {} done => return done }
        }
    }

    /// Ends the shell. With `wait` it has ended by itself, and this is its code.
    pub async fn end(self, wait: bool) -> i32 {
        let Shell { console, process, input, output, mut code, .. } = self;
        if wait {
            let done = tokio::time::timeout(std::time::Duration::from_millis(500), code.wait_for(Option::is_some)).await;
            return done.ok().and_then(|c| c.ok().and_then(|c| *c)).unwrap_or(-1);
        }
        drop((input, output));
        // Closing tells the programs inside to end, and can take a moment.
        let _ = tokio::task::spawn_blocking(move || {
            console.close();
            // SAFETY: the process is open. One that has ended already makes this fail, no more.
            unsafe { if WaitForSingleObject(process.0, 2000) != WAIT_OBJECT_0 { TerminateProcess(process.0, 1); } }
        })
        .await;
        0
    }
}

/// Starts a program inside of a console.
fn begin(console: &Console, command: &str, folder: Option<PathBuf>, env: &[(&str, &str)]) -> Result<(Process, u32)> {
    let (mut command, env) = (wide(command), variables(env));
    let folder = folder.map(|f| wide(&f.to_string_lossy()));
    let console = console.0.lock().unwrap().unwrap_or_default();
    let checked = |done: i32| if done != 0 { Ok(()) } else { Err(Error::last_os_error()) };
    // SAFETY: the list lives in `room`, which is as large and as aligned as Windows asks for, until the process has started.
    // All texts end with a zero, and the structures are plain ones.
    unsafe {
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        let mut room = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = room.as_mut_ptr().cast();
        checked(InitializeProcThreadAttributeList(list, 1, 0, &mut bytes))?;
        checked(UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, console as *const _, size_of::<HPCON>(), null_mut(), null()))?;
        let mut how: STARTUPINFOEXW = std::mem::zeroed();
        how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Without this the shell would get the output of this program, if it was started with some.
        how.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        how.lpAttributeList = list;
        let mut made: PROCESS_INFORMATION = std::mem::zeroed();
        let done = CreateProcessW(
            null(), command.as_mut_ptr(), null(), null(), 0, EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT, env.as_ptr().cast(),
            folder.as_ref().map_or(null(), |f| f.as_ptr()), &how.StartupInfo, &mut made,
        );
        let done = checked(done);
        DeleteProcThreadAttributeList(list);
        done?;
        CloseHandle(made.hThread);
        Ok((Process(made.hProcess), made.dwProcessId))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_shell_writes_and_ends() {
        let size = Size { cols: 80, rows: 24, cell_w: 8, cell_h: 16 };
        let mut shell = Shell::start("", None, &[("ZSHELL_TEST", "it works")], size).unwrap();
        shell.resize(Size { cols: 100, ..size });
        let mut left = &b"echo [%ZSHELL_TEST%]\r\nexit 7\r\n"[..];
        while !left.is_empty() { let n = shell.write(left).await.unwrap(); left = &left[n..] }
        let (mut all, mut buffer) = (vec![], [0; 4096]);
        let work = async { loop { match shell.read(&mut buffer).await { Ok(n) if n > 0 => all.extend(&buffer[..n]), _ => break } } };
        let end = tokio::time::timeout(std::time::Duration::from_secs(20), work).await;
        assert!(end.is_ok(), "the output should end with the shell: {:?}", String::from_utf8_lossy(&all));
        assert!(String::from_utf8_lossy(&all).contains("[it works]"), "{}", String::from_utf8_lossy(&all));
        assert_eq!(shell.end(true).await, 7);
    }
}
