# What works

185 of 186 session settings and all 57 options of the programs do something. The one that does not
is SSH version 1, which is shown dimmed. `src/plan.rs` has the exact list.

## Zshell

- SSH with password, keyboard-interactive (several questions), key files (also locked ones),
  certificates, the key agent, Kerberos tickets (GSSAPI) and smart cards (PKCS#11). Sign-in profiles
  for several sessions. Remote command, compression, agent forwarding
- Telnet, Rlogin, serial lines, local shells, and Remote Desktop
- Proxies: SOCKS4, SOCKS4A, SOCKS5 and HTTP, with a password. Jump hosts, also from `ProxyJump` in
  `~/.ssh/config`. They are entries of the proxy list, and one can lead through the next. SSH
  Passthrough: a server that connects onwards by a script of its own, for terminals
- Host key check against `~/.ssh/known_hosts`, with a warning when a key has changed
- Choice of ciphers, MACs, key exchange and host key types
- Local, remote and SOCKS tunnels, switched on and off while connected. X11 forwarding
- Reconnecting by itself, keep alive, idle text, answers to login prompts, a script after sign-in
- Tab groups: split, tile, line up, merge, also by dragging a tab to an edge or onto other tabs. A double
  click on a tab duplicates it. Locked tabs. Open tabs come back at the next start
- Two tabs over one connection (Duplicate SSH Channel), a new tab in the same folder
- Scrollback, find with regular expressions, selection by word, line or block, links, paste check
- Compose bar, and typing to one tab, the visible tabs or all. Quick commands
- Highlight sets, triggers, own keys, Python scripts with the `xsh` calls, recording of scripts
- ZMODEM, YMODEM, XMODEM and trzsz, both ways
- Files dropped on a terminal: uploaded by SFTP, ZMODEM, YMODEM, XMODEM or FTP. A local shell gets the path
- File Manager pane: open folders, download, upload
- Twelve text encodings. Logging to a file, with times or control codes. Trace of the connection, down
  to each packet
- Printing, copying as RTF, color schemes with an editor, fonts, background pictures, see-through window

## Zftp

- SFTP, SCP, FTP and FTPS, also over jump hosts, proxies and a connection that Zshell has open
- Two sides, more tab groups, local tabs, server to server copies, folder tree
- Queue with pause, resume, retry, several at once, and what to do at the end
- Questions about files that exist: overwrite, skip, rename, resume
- Rename, delete, new folder and file, permissions, properties, copy and paste, dragging to the other
  side, and dropping files from other programs
- Edit a remote file in your own editor, which is sent back when you save it
- Find in subfolders, filter, bookmarks, history, both sides moving together
- Synchronize: compare two folders, both ways or one way, then transfer
- Scheduled transfers, while one of the programs is running
- FTP: active and passive, typed commands, one connection only, Windows servers
- File names in other encodings, text and binary mode, transfer log on screen and in a file

## Both

- A question at the start about newer versions, which can be switched off, and an update from inside the program: on
  Linux and macOS it changes its own file or apps, on Windows it runs the new installer without questions
- Links: `ssh://user@host:port`, `telnet://`, `rdp://`, and `sftp://` or `ftp://` with a folder or a file
- Sessions window, Session Manager with folders, auto hide, import and export of sessions, links bar
- User keys: create, look at, copy, delete. Host keys: look at, remove. Keys in the agent
- Passwords in the desktop keyring, locked once more with a master password if you want. Lock screen
- Light, Gray and three dark themes
- Both programs have an icon of their own in the task bar. On Linux the window hands it over itself where the desktop
  allows that (KDE Plasma does), elsewhere on Wayland it needs `--install`. Without `--install`, Plasma puts both under one
  button, because they are one file

# What does not work

- **SSH version 1.** The SSH library only speaks version 2, and so does OpenSSH since 2017.
- **Send Break over SSH.** The library has no call for it. Telnet and serial lines have it.
- **Dragging files out of Zftp into another program.** The window toolkit cannot start such a drag.
  Dropping into Zftp works, and so do downloads and local tabs.
- **Dragging panes to another edge.** They can be hidden at their edge.
- **Tab to Window** opens the session again, with a connection of its own.
- **SSH Passthrough** hands the target on as `XSHELL_HOSTNAME`, `_PORT`, `_USERNAME`, `_PASSWORD` and
  `_PROTOCOL`. The values of the last one (`SSH`, `TELNET`, `RLOGIN`) are a guess, because they are not
  documented. The server has to allow these variables (`AcceptEnv`).
- Under X11, files dropped on a window go to the terminal or the side that has the keyboard, and
  "Use Ctrl+Alt as AltGr" does nothing.

# Needs other programs

- Remote Desktop: FreeRDP (package `freerdp`). It shows the desktop in a window of its own.
- X11 forwarding: `xauth`, for displays with a password. Scripts: `python3`.
- Kerberos: `libgssapi_krb5`. Smart cards: the library of the card, such as OpenSC.
- Printing and file dialogs: the desktop portal, which KDE and GNOME bring along.

# How it was tried

Everything ran in an invisible KDE desktop on Arch Linux against servers on the same computer: OpenSSH
with passwords, keys, an agent, X11, a private Kerberos realm and a software smart card (SoftHSM); a server
without SFTP; small FTP, Telnet, Rlogin and proxy servers made for the tests; a pair of pseudo terminals as
serial line; FreeRDP's own server; `rz` and `sz` from lrzsz, and trzsz.

The release files: the one for amd64 opened its window and signed in over SSH on Arch, and answered
`--version` on Debian 10, Ubuntu 20.04, AlmaLinux 8 and Fedora. The one for arm64 opened its window and signed
in on an emulated ARM processor, drawing without a graphics driver.

Not tried: slow or distant servers, very old ones, a real Windows desktop, a real serial port or smart
card, the real KWallet (a stand-in was used), a real printer, input methods, X11 desktops, windows on other
distributions, and a real ARM computer.

# Different on each system

Scripts are written in Python only. The Windows program we follow also takes VBScript and JScript.
The update takes the files of the releases page and compares them with the SHA-256 sums that GitHub names. They are not
signed beyond that. A program in a folder that is not yours, such as `/usr/bin`, cannot change itself and says so.

| | Linux | Windows | macOS |
|---|---|---|---|
| Local tabs | your login shell | Command Prompt, PowerShell, WSL, Git Bash | your login shell |
| Passwords | keyring of the desktop | credentials of Windows | keychain |
| SSH agent | the one in `SSH_AUTH_SOCK` | OpenSSH's service, or Pageant | the one in `SSH_AUTH_SOCK` |
| Kerberos | `libgssapi_krb5` | built in (SSPI) | built in (GSS) |
| Remote Desktop | FreeRDP | built in (`mstsc`) | FreeRDP |
| Printing, file dialogs | desktop portal | built in | built in |
| Python for scripts | `python3` | from python.org or the Store | `python3`, for example from Homebrew |
| Installed by | `--install` | an installer | moving the apps, or `--install` |
| A new local tab in the same folder | yes | no, it starts in your home folder | yes |
| Parity Mark and Space | yes | yes | no, the system has neither |

On macOS, Command takes the place of Ctrl in the windows: Command+C, V, A, F and K work in the terminal, and
Command+T, N and W open and close tabs. Ctrl goes to the server. The left Option key is Alt, the right one
writes characters.

# How the ports were tried

- **Windows, amd64**: under Wine 11 on Linux, not on a real Windows. The tests pass there. Tried by hand:
  windows and menus, a local Command Prompt, SSH also through a jump host, a double click on a tab, tiling by
  dragging a tab, a file dialog, Zftp with a server and a download, the icon of the window, `--install` and
  `--uninstall`. Not tried: the separate buttons in the task bar, printing, a real serial port, dropping files
  from Explorer, Remote Desktop, sign-in with a domain ticket.
  The installer was tried there too: all of its pages, without questions, over a program that was running, an update
  from inside the program with the start after it, and the uninstaller.
- **Windows, arm64**: built only. It has never run, and neither has its installer.
- **Updates on macOS**: written, but never run at all.
- **macOS**: built on Linux without Apple's SDK, never started on a real Mac. In Darling, which runs Mac
  programs on Linux, 94 of 100 tests passed (Intel half). One is always skipped, four failed over parts that
  Darling lacks, and one had a wrong expectation, which is corrected but was not run there again. With a
  helper that answers for missing parts of Darling, the program made its menu bar and its windows, but nothing
  was drawn. So nobody has seen the Mac version yet, and nobody has typed into it. The half for Apple's
  processors has never run.
