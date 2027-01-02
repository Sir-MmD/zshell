<div align="center">

<img src="ui/icons/app.svg" width="104" alt="Zshell logo">&nbsp;&nbsp;&nbsp;<img src="ui/icons/app-files.svg" width="104" alt="Zftp logo">

# Zshell & Zftp

**An SSH terminal and a file transfer program that belong together.**<br>
One download for Linux, Windows and macOS. Nothing to set up, no account, no telemetry.

[**Download**](#download) · [Features](#features) · [Getting started](#getting-started) · [Build it yourself](#build-it-yourself) · [What works, in detail](docs/coverage.md)

![Version 0.2.0](https://img.shields.io/badge/version-0.2.0-f04434)
![Linux, Windows, macOS](https://img.shields.io/badge/runs%20on-Linux%20%7C%20Windows%20%7C%20macOS-3fd487)
![amd64 and arm64](https://img.shields.io/badge/for-amd64%20%7C%20arm64-3b95dc)
![Written in Rust](https://img.shields.io/badge/written%20in-Rust-b7410e?logo=rust&logoColor=white)

</div>

![Zshell with a session tree, three tabs, a terminal and the files of the server beside it](preview/terminal.png)

**Zshell** keeps your servers in a tree, opens them in tabs and tiles, and brings tunnels, jump hosts, scripts and
the files of the server along. **Zftp** shows your computer and the server side by side and copies between them.
Both share the same sessions, keys and passwords. If you come from Xshell and Xftp, you will find your way at once.

## Screenshots

| Tiles, made by dragging tabs | Zftp with its transfer queue |
|:---:|:---:|
| ![Three servers tiled in a dark theme](preview/tiles.png) | ![Zftp copying files from a server](preview/files.png) |
| **All sessions at the start** | **Every setting of a session** |
| ![The Sessions window](preview/sessions.png) | ![The settings of a session](preview/properties.png) |

## Encrypted sync

Open **Tools → Cloud Sync** in either program. Choose a local or network folder,
SFTP, FTPS, WebDAV, Google Drive, OneDrive, Dropbox or S3-compatible storage. Sync is off by
default and needs no Zshell account. Your storage provider may charge for use.

Both apps share the settings. Use the same destination and sync passphrase on each computer.
Zshell can generate a passphrase and an optional offline recovery key. Saved passwords and
SSH private keys stay on the device. For Google Drive, OneDrive and Dropbox you need your own
registered app ID or app key.
See the [setup, upgrade and recovery guide](docs/cloud-sync.md).

## Download

| | System | Processor | File |
|:---:|---|---|---|
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/icons/linux-dark.svg"><img src="docs/icons/linux.svg" width="28" alt="Linux"></picture> | **Linux**<br>glibc 2.28 (2018) or newer | amd64 (Intel, AMD) | [`zshell-0.2.0-linux-amd64`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-linux-amd64) |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/icons/linux-dark.svg"><img src="docs/icons/linux.svg" width="28" alt="Linux"></picture> | **Linux**<br>glibc 2.28 (2018) or newer | arm64 | [`zshell-0.2.0-linux-arm64`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-linux-arm64) |
| <img src="docs/icons/windows.svg" width="28" alt="Windows"> | **Windows**<br>10 or newer | amd64 (Intel, AMD) | [`zshell-0.2.0-windows-amd64-setup.exe`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-windows-amd64-setup.exe) |
| <img src="docs/icons/windows.svg" width="28" alt="Windows"> | **Windows**<br>10 or newer | arm64 | [`zshell-0.2.0-windows-arm64-setup.exe`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-windows-arm64-setup.exe) |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/icons/macos-dark.svg"><img src="docs/icons/macos.svg" width="28" alt="macOS"></picture> | **macOS**<br>11 or newer | Apple and Intel | [`zshell-0.2.0-macos-apps.zip`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-macos-apps.zip) (two apps)<br>[`zshell-0.2.0-macos`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/zshell-0.2.0-macos) (one file) |

Zshell and Zftp are both in each file. Check a download with
[`SHA256SUMS`](https://github.com/Sir-MmD/zshell/releases/download/v0.2.0/SHA256SUMS). Older versions and notes are on the
[releases page](https://github.com/Sir-MmD/zshell/releases).

> [!NOTE]
> This is an early release, and Linux on amd64 is where it was made and tried. The Windows version was only tried in
> Wine, not on a real Windows, and its arm64 file has never run. The macOS version has never run on a real Mac. Reports
> about both are very welcome.

## Getting started

**Linux.** Make the file executable and start it. `--install` puts both programs into the application menu, for your
user only, and the commands `zshell` and `zftp` into `~/.local/bin`. The downloaded file is not needed after that:

```sh
chmod +x zshell-0.2.0-linux-amd64
./zshell-0.2.0-linux-amd64 --install
```

**Windows.** Start the installer. Windows warns about programs without a paid signature: choose *More info*, then *Run
anyway*. It installs for your user only, needs no administrator, and puts both programs into the start menu. They can be
removed like any other app. If you had version 0.1.0 as a single file, you can delete that file, your sessions stay.

**macOS.** Unpack `zshell-0.2.0-macos-apps.zip` and move both apps to *Applications*. They have no signature of an Apple
developer, so open them once, then allow them in *System Settings, Privacy & Security, Open Anyway*.

From a command line, shown for Linux. Elsewhere the file has the name you downloaded:

```sh
zshell                            # terminals
zshell ssh://user@host            # straight to a server
zshell --zftp                     # files, the same as zftp
zshell --zftp sftp://user@host    # straight to the files of a server
zshell --uninstall                # out of the menu again, your sessions stay
```

**SSH keys.** In a saved session, choose *Public Key* and check *Remember Passphrase* at sign-in.
After the server accepts the key, Zshell stores the selected key path and passphrase together on this
device. If your desktop has no keyring, set a master password under *Tools → Master Password* first.

**Numeric keypad.** With Num Lock on, the keypad types numbers by default. To let a terminal program
switch keypad modes, open the session's *Terminal → VT Modes* settings and clear *Always stay in this
mode* under *Numeric Keypad Mode*.

**Newer versions.** From 0.1.1 on, Zshell and Zftp ask GitHub at each start whether there is a newer version, and show what
is new in it. *Update Now* fetches it, checks that it arrived whole, and puts it in place. Nothing changes before you press
that button. *Don't show this again*, or *Tools, Options, Update*, turns the question off. *Help, Check for Updates* asks at
any time. Nothing about you or your sessions is sent. If you run the downloaded file for Linux or macOS as it is, the new
one gets its new name, and the old name becomes a link to it.

## Features

### Zshell, the terminal

| Topic | What there is |
|---|---|
| **Protocols** | SSH, Telnet, Rlogin, serial lines, local shells, Remote Desktop |
| **Sign-in** | Password, keyboard-interactive, keys, certificates, SSH agent, Kerberos, smart cards, profiles shared by many sessions |
| **Ways to the server** | Proxies (SOCKS4, 4A, 5 and HTTP), chained jump hosts, `ProxyJump` from `~/.ssh/config`, SSH passthrough |
| **Tunnels** | Local, remote and dynamic, switched on and off while connected. X11 forwarding |
| **Tabs and tiles** | Drag a tab to an edge to tile it, double click to duplicate it, lock it, bring all back at the next start |
| **Sessions** | A tree with folders, search, import and export, a bar with your favorites |
| **Typing to many** | Compose bar, one input for all visible or all open tabs, quick commands on buttons |
| **Automation** | Python scripts, script recording, triggers, answers to login prompts, your own keys |
| **Reading** | Find with regular expressions, highlight sets, color schemes with an editor, clickable links, 12 text encodings |
| **Files** | The server's folders beside the terminal, drag and drop upload, ZMODEM, YMODEM, XMODEM, trzsz |
| **Records** | Logging with times, connection trace down to each packet, printing, copy with colors |

### Zftp, the files

| Topic | What there is |
|---|---|
| **Protocols** | SFTP, SCP, FTP, FTPS, also through proxies and jump hosts |
| **Two sides** | Your computer and servers in tabs on both sides, folder tree, server to server copies |
| **Queue** | Pause, resume, retry, several at once, a question for files that exist, something to do at the end |
| **Editing** | Open a remote file in your own editor, and it is sent back when you save |
| **Synchronize** | Compare two folders, both ways or one way, and transfer what differs |
| **Scheduled** | Transfers at a time you choose, while one of the programs is open |
| **Handy** | Search in subfolders, filter, bookmarks, permissions, both sides moving together |

### Both

- Passwords live in the keyring of your desktop, the credentials of Windows or the keychain of macOS, with a master
  password on top if you want
- Host keys and SSH keys are shared with OpenSSH, with a clear warning when a host key has changed
- A key manager: create, look at, copy and remove keys
- Light, Gray and three dark themes, and a lock screen
- Tells you about newer versions and installs them, if you want
- Sessions are plain TOML files, one each, easy to back up or to put under version control

[docs/coverage.md](docs/coverage.md) has the whole list, with everything that does **not** work and how it was tried.

## Good to know

**Where things are kept**

| | Linux | Windows | macOS |
|---|---|---|---|
| Sessions, settings | `~/.config/zshell` | `%APPDATA%\Zshell` | `~/Library/Application Support/Zshell` |
| Open tabs, window layout | `~/.local/state/zshell` | `%LOCALAPPDATA%\Zshell` | the same folder |
| Keys, known hosts | `~/.ssh` | `%USERPROFILE%\.ssh` | `~/.ssh` |

**What some features need on Linux:** `freerdp` for Remote Desktop, `xauth` for X11 forwarding, `python3` for scripts,
and a desktop portal (KDE and GNOME bring one) for printing and file dialogs. Systems without glibc, such as Alpine,
are not supported.

**The icon in the task bar** needs nothing on KDE Plasma. Other Wayland desktops may only show it after `--install`.

## Build it yourself

For this computer, with a current [Rust](https://rustup.rs):

```sh
cargo build --release      # makes target/release/zshell
cargo test                 # needs no network, touches nothing in your home folder
```

All release files at once, on Linux with podman or docker:

```sh
packaging/release.sh                  # or only some: packaging/release.sh linux windows macos
```

<details>
<summary>How the code is laid out</summary>

- `src/app/`: what the user can do. `shell.rs` is Zshell, `files.rs`, `queue.rs`, `branches.rs` and `timed.rs` are Zftp,
  `sessions.rs`, `dialogs.rs`, `extras.rs`, `safety.rs` and `tools.rs` are the windows of both, `scripts.rs`, `modem.rs`,
  `formatted.rs` and `dropped.rs` are single features
- `src/ssh.rs`, `link.rs`, `tunnel.rs`, `x11.rs`, `known.rs`, `config.rs`, `keys.rs`, `gss.rs`, `card.rs`: SSH
- `src/net.rs`, `line.rs`, `telnet.rs`, `desktop.rs`: proxies and the other protocols
- `src/remote.rs`, `scp.rs`, `ftp.rs`, `transfer.rs`: files here and on servers, and copying them
- `src/modem.rs`: ZMODEM and its older relatives. `src/script.rs`, `assets/xsh.py`: scripts
- `src/pty.rs`: local shells
- `src/screen.rs`, `paint.rs`, `scheme.rs`, `keymap.rs`, `log.rs`, `print.rs`: the terminal
- `src/os/`: everything that is different on Linux, Windows and macOS. `mod.rs` there explains the parts
- `src/window.rs`: what the window toolkit lacks
- `src/update.rs`, `src/app/updates.rs`: newer versions
- `src/store.rs`, `secrets.rs`, `vault.rs`: files and passwords
- `src/cloud/`, `src/store/portable.rs`, `src/app/sync.rs`: encrypted settings sync
- `src/options.rs`: every setting as data. `src/plan.rs`: how they become a connection
- `ui/`: the screens. [docs/layout.md](docs/layout.md) describes how they have to look and act
- `packaging/`: icons, menu entries, the installer for Windows and the release files. The Mac files are linked without
  Apple's SDK. With one at hand it should be `SDKROOT=/path/to/MacOSX.sdk packaging/release.sh macos`, which has not been
  tried

</details>

## License and credits

A license for the code of Zshell itself has not been chosen yet.

<a href="https://slint.dev"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/icons/made-with-slint-dark.svg"><img src="docs/icons/made-with-slint.svg" width="130" align="right" alt="Made with Slint"></picture></a>

It stands on the work of others, above all [Slint](https://slint.dev) for the windows,
[russh](https://github.com/warp-tech/russh) for SSH, [alacritty_terminal](https://github.com/alacritty/alacritty) for the
terminal, [rustls](https://github.com/rustls/rustls) and [tokio](https://tokio.rs). The fonts are IBM Plex
([SIL Open Font License](ui/fonts/OFL.txt)), the signs of Linux and Apple in the table above come from
[Simple Icons](https://simpleicons.org). All of their licenses are in `THIRD-PARTY-LICENSES.txt` of each release.

Zshell and Zftp are independent programs with their own code and artwork. They are not connected to NetSarang, the maker
of Xshell and Xftp, whose names belong to it, nor to `zsh`, the Z shell.
