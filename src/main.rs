//! One file for everything: Zshell, and Zftp when it is started as `zftp` or with `--zftp`.

#![cfg_attr(windows, windows_subsystem = "windows")]

use zshell::Start;

const HELP: &str = "\
Zshell, an SSH terminal, and Zftp, its file transfer window.

  zshell [address or session]...           opens terminals
  zshell --zftp [address or session]...    opens the files of servers
  zshell --install                         adds both to the application menu, for this user
  zshell --uninstall                       takes them out again; sessions stay
  zshell --version

An address looks like ssh://user@host:port or sftp://user@host/folder.";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    zshell::begin();
    let mut args = std::env::args();
    let name = args.next().unwrap_or_default();
    let first = args.next().unwrap_or_default();
    match first.as_str() {
        "--help" | "-h" => zshell::tell(HELP),
        "--version" | "-V" => zshell::tell(&format!("zshell {}", env!("CARGO_PKG_VERSION"))),
        "--install" => zshell::tell(&zshell::install()?),
        "--uninstall" => zshell::tell(&zshell::uninstall()?),
        // The installer calls these two, after and before it moves the files.
        #[cfg(windows)]
        "--register" => zshell::register(true, args.next().is_some_and(|a| a == "--desktop"))?,
        #[cfg(windows)]
        "--unregister" => zshell::register(false, false)?,
        "--zftp" => zshell::run(Start::Files)?,
        _ if std::path::Path::new(&name).file_stem().is_some_and(|n| n.eq_ignore_ascii_case("zftp")) => zshell::run(Start::Files)?,
        _ => zshell::run(Start::Terminal)?,
    }
    Ok(())
}
