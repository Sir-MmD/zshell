//! Files over the terminal itself: XMODEM, YMODEM, ZMODEM and trzsz. The program on the server prints a file
//! instead of text, so while this runs the screen gets nothing.

use crate::os;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind { X, Y, Z }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress { pub name: String, pub file: usize, pub files: usize, pub done: u64, pub size: u64 }

pub struct Job {
    /// Files to send. Empty to receive.
    pub files: Vec<PathBuf>,
    /// Where received files go.
    pub folder: PathBuf,
    /// The name for a file received with XMODEM, which tells none.
    pub name: String,
    pub overwrite: bool,
    /// XMODEM and YMODEM send this many bytes at once.
    pub block: usize,
    pub stop: Arc<AtomicBool>,
    pub tell: Box<dyn Fn(Progress) + Send + Sync>,
}

/// The line to the program on the server.
pub struct Wire {
    rx: UnboundedReceiver<Vec<u8>>,
    held: VecDeque<u8>,
    out: Box<dyn Fn(Vec<u8>) + Send + Sync>,
    stop: Arc<AtomicBool>,
    /// Shows what the server says before it is ready, such as "command not found".
    pub echo: Option<Echo>,
}

type Echo = Box<dyn Fn(&[u8]) + Send + Sync>;

type Done<T> = Result<T, String>;

const SOH: u8 = 1;
const STX: u8 = 2;
const EOT: u8 = 4;
const ACK: u8 = 6;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const PAD: u8 = 0x1a;

pub const STOPPED: &str = "The transfer was stopped.";
const SILENT: &str = "The server did not answer in time.";
const REFUSED: &str = "The server stopped the transfer.";

impl Wire {
    pub fn new(rx: UnboundedReceiver<Vec<u8>>, out: Box<dyn Fn(Vec<u8>) + Send + Sync>, stop: Arc<AtomicBool>) -> Wire { Wire { rx, held: VecDeque::new(), out, stop, echo: None } }

    pub fn send(&self, bytes: impl Into<Vec<u8>>) { (self.out)(bytes.into()) }

    /// The next byte, or nothing when none comes in time.
    async fn byte(&mut self, limit: Duration) -> Done<Option<u8>> {
        let end = tokio::time::Instant::now() + limit;
        loop {
            if self.stop.load(Ordering::Relaxed) { return Err(STOPPED.into()) }
            if let Some(b) = self.held.pop_front() { return Ok(Some(b)) }
            // Short turns, so that the user can stop a silent transfer too.
            let turn = end.min(tokio::time::Instant::now() + Duration::from_millis(200));
            match tokio::time::timeout_at(turn, self.rx.recv()).await {
                Ok(Some(more)) => self.held.extend(more),
                Ok(None) => return Err("The connection was closed.".into()),
                Err(_) if tokio::time::Instant::now() >= end => return Ok(None),
                Err(_) => {}
            }
        }
    }

    async fn need(&mut self) -> Done<u8> { self.byte(Duration::from_secs(10)).await?.ok_or(SILENT.into()) }

    /// Something arrived already that can be a header, and not just the end of a line.
    fn has_news(&mut self) -> bool {
        self.take_all();
        while self.held.front().is_some_and(|b| !matches!(*b, b'*' | CAN)) { self.held.pop_front(); }
        !self.held.is_empty()
    }

    fn take_all(&mut self) { while let Ok(more) = self.rx.try_recv() { self.held.extend(more) } }

    fn show(&self, byte: u8) { if let Some(echo) = &self.echo { echo(&[byte]) } }

    /// Throws away what still arrives.
    async fn drain(&mut self, quiet: Duration) {
        self.held.clear();
        while let Ok(Some(_)) = tokio::time::timeout(quiet, self.rx.recv()).await {}
    }

    /// Tells the other side to give up.
    pub async fn cancel(&mut self) {
        self.send([[CAN; 8], [8; 8]].concat());
        self.drain(Duration::from_millis(400)).await;
    }

    /// Whatever came after the transfer belongs to the screen again.
    pub fn rest(mut self) -> Vec<u8> {
        self.take_all();
        self.held.into()
    }
}

/// Runs a transfer and returns how many files went over.
pub async fn run(kind: Kind, job: &Job, wire: &mut Wire) -> Done<usize> {
    let end = match (kind, job.files.is_empty()) {
        (Kind::Z, true) => receive_z(job, wire).await,
        (Kind::Z, false) => send_z(job, wire).await,
        (kind, true) => receive_xy(kind, job, wire).await,
        (kind, false) => send_xy(kind, job, wire).await,
    };
    if end.is_err() { wire.cancel().await }
    end
}

// --- checksums

pub fn crc16(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |c, b| (0..8).fold(c ^ u16::from(*b) << 8, |c, _| if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }))
}

const CRC32: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut k) = (i as u32, 0);
        while k < 8 { c = if c & 1 != 0 { 0xedb8_8320 ^ c >> 1 } else { c >> 1 }; k += 1 }
        table[i] = c;
        i += 1;
    }
    table
};
fn crc32(crc: u32, bytes: &[u8]) -> u32 { bytes.iter().fold(crc, |c, b| CRC32[(c as u8 ^ b) as usize] ^ c >> 8) }

// --- files

/// Facts about a file, as YMODEM and ZMODEM send them.
#[derive(Debug, Default, PartialEq, Clone)]
struct Facts { name: String, size: Option<u64>, time: Option<u64>, mode: Option<u32> }

impl Facts {
    fn of(path: &Path) -> Done<(Facts, File)> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let file = File::open(path).map_err(|e| format!("Could not read {name}: {e}"))?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() { return Err(format!("{name} is not a file.")) }
        Ok((Facts { name, size: Some(meta.len()), time: u64::try_from(crate::remote::changed(&meta)).ok(), mode: os::files::mode(&meta) }, file))
    }

    fn write(&self) -> Vec<u8> {
        format!("{}\0{} {:o} {:o}", self.name, self.size.unwrap_or(0), self.time.unwrap_or(0), self.mode.unwrap_or(0) | 0o100_000).into_bytes()
    }

    fn read(bytes: &[u8]) -> Facts {
        let mut parts = bytes.splitn(2, |b| *b == 0);
        let name = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
        let rest = parts.next().unwrap_or_default();
        let rest = String::from_utf8_lossy(rest.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
        let mut words = rest.split_whitespace();
        Facts {
            name, size: words.next().and_then(|w| w.parse().ok()),
            time: words.next().and_then(|w| u64::from_str_radix(w, 8).ok()).filter(|t| *t > 0),
            mode: words.next().and_then(|w| u32::from_str_radix(w, 8).ok()).map(|m| m & 0o777).filter(|m| *m > 0),
        }
    }
}

/// A file that is being received. It gets its real name when it is complete.
struct Draft { file: File, draft: PathBuf, target: PathBuf, facts: Facts, done: u64 }

/// Only the last part of a name the server sent, so that no file lands outside of the folder.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    if clean.is_empty() || clean == "." || clean == ".." { "received".into() } else { os::files::name(&clean) }
}

/// This path, or one with a number behind it if there is a file already.
pub fn free_path(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() { return first }
    let (stem, end) = match name.rfind('.').filter(|i| *i > 0) { Some(i) => name.split_at(i), None => (name, "") };
    (1..).map(|n| folder.join(format!("{stem}.{n}{end}"))).find(|p| !p.exists()).unwrap_or(first)
}

impl Draft {
    fn new(job: &Job, facts: Facts) -> Done<Draft> {
        let name = safe_name(&facts.name);
        let target = if job.overwrite { job.folder.join(&name) } else { free_path(&job.folder, &name) };
        let draft = job.folder.join(format!(".{name}.{}.part", crate::store::new_uid()));
        let file = File::options().write(true).create_new(true).open(&draft).map_err(|e| format!("Could not write to {}: {e}", job.folder.display()))?;
        Ok(Draft { file, draft, target, facts, done: 0 })
    }

    fn write(&mut self, bytes: &[u8]) -> Done<()> {
        // YMODEM fills the last block up. The size says where the file really ends.
        let left = self.facts.size.map_or(bytes.len() as u64, |s| s.saturating_sub(self.done)).min(bytes.len() as u64) as usize;
        self.file.write_all(&bytes[..left]).map_err(|e| format!("Could not write the file: {e}"))?;
        self.done += left as u64;
        Ok(())
    }

    fn finish(mut self) -> Done<()> {
        let done = (|| {
            self.file.flush()?;
            if let Some(m) = self.facts.mode { let _ = os::files::set_mode(&self.draft, m & 0o777); }
            if let Some(t) = self.facts.time { let _ = self.file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(t)); }
            std::fs::rename(&self.draft, &self.target)
        })();
        done.map_err(|e| format!("Could not save {}: {e}", self.target.display()))
    }
}

impl Drop for Draft {
    // After `finish` there is no such file any more.
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.draft); }
}

/// Reads until the buffer is full or the file ends.
fn fill(file: &mut File, buffer: &mut [u8]) -> Done<usize> {
    let mut n = 0;
    while n < buffer.len() {
        match file.read(&mut buffer[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("Could not read the file: {e}")),
        }
    }
    Ok(n)
}

// --- XMODEM and YMODEM

/// Waits until the receiver is ready. True when it wants CRC and not the old checksum.
/// The first time, text may come before.
async fn invited(wire: &mut Wire, first: bool) -> Done<bool> {
    let mut cans = 0;
    for _ in 0..20_000 {
        match wire.byte(Duration::from_secs(60)).await? {
            // This could also be a letter of a message. A program that waits says nothing more.
            Some(b'C') if first => match wire.byte(Duration::from_millis(150)).await? {
                Some(next) if next != b'C' => { wire.held.push_front(next); wire.show(b'C') }
                _ => return Ok(true),
            },
            Some(b'C') => return Ok(true),
            Some(NAK) => return Ok(false),
            Some(CAN) => { cans += 1; if cans > 1 { return Err(REFUSED.into()) } }
            // The echo of the command, and what the program says before it starts.
            Some(b) => { cans = 0; if first { wire.show(b) } }
            None => return Err(SILENT.into()),
        }
    }
    Err(SILENT.into())
}

async fn send_block(wire: &mut Wire, number: u8, data: &[u8], crc: bool) -> Done<()> {
    let mut block = vec![if data.len() > 128 { STX } else { SOH }, number, !number];
    block.extend(data);
    if crc { block.extend(crc16(0, data).to_be_bytes()) } else { block.push(data.iter().fold(0, |s: u8, b| s.wrapping_add(*b))) }
    for _ in 0..10 {
        wire.send(block.clone());
        let mut cans = 0;
        loop {
            match wire.byte(Duration::from_secs(10)).await? {
                Some(ACK) => return Ok(()),
                Some(NAK) | None => break,
                Some(CAN) => { cans += 1; if cans > 1 { return Err(REFUSED.into()) } }
                // An invitation that came late.
                Some(_) => {}
            }
        }
    }
    Err("The server did not accept the data.".into())
}

async fn send_xy(kind: Kind, job: &Job, wire: &mut Wire) -> Done<usize> {
    let files = if kind == Kind::X { &job.files[..1] } else { &job.files[..] };
    for (i, path) in files.iter().enumerate() {
        let (facts, mut file) = Facts::of(path)?;
        let size = facts.size.unwrap_or(0);
        let mut crc = invited(wire, i == 0).await?;
        if kind == Kind::Y {
            let mut head = facts.write();
            head.resize(if head.len() > 128 { 1024 } else { 128 }, 0);
            send_block(wire, 0, &head, crc).await?;
            crc = invited(wire, false).await?;
        }
        let mut progress = Progress { name: facts.name.clone(), file: i + 1, files: files.len(), done: 0, size };
        let mut buffer = vec![0; if crc { job.block.clamp(128, 1024) } else { 128 }];
        let mut number = 1u8;
        loop {
            (job.tell)(progress.clone());
            let n = fill(&mut file, &mut buffer)?;
            if n == 0 { break }
            // The rest of a file goes in small blocks, which wastes less.
            let len = if n <= 128 { 128 } else { buffer.len() };
            buffer[n..].fill(PAD);
            send_block(wire, number, &buffer[..len], crc).await?;
            number = number.wrapping_add(1);
            progress.done += n as u64;
        }
        for turn in 0.. {
            wire.send([EOT]);
            match wire.byte(Duration::from_secs(10)).await? { Some(ACK) => break, _ if turn > 9 => return Err(SILENT.into()), _ => {} }
        }
    }
    if kind == Kind::Y {
        // All files are over. Some programs leave without a word about this last block.
        if let Ok(crc) = invited(wire, false).await { let _ = send_block(wire, 0, &[0; 128], crc).await; }
    }
    Ok(files.len())
}

enum Block { Data(u8, Vec<u8>), End, Bad }

async fn read_block(wire: &mut Wire, limit: Duration) -> Done<Option<Block>> {
    let mut cans = 0;
    loop {
        let len = match wire.byte(limit).await? {
            None => return Ok(None),
            Some(SOH) => 128,
            Some(STX) => 1024,
            Some(EOT) => return Ok(Some(Block::End)),
            Some(CAN) => { cans += 1; if cans > 1 { return Err(REFUSED.into()) } continue }
            Some(_) => { cans = 0; continue }
        };
        let mut all = Vec::with_capacity(len + 4);
        while all.len() < len + 4 { match wire.byte(Duration::from_secs(3)).await? { Some(b) => all.push(b), None => return Ok(Some(Block::Bad)) } }
        let good = all[0] == !all[1] && crc16(0, &all[2..]) == 0;
        return Ok(Some(if good { Block::Data(all[0], all[2..len + 2].to_vec()) } else { Block::Bad }));
    }
}

/// Asks for a block until it comes whole.
async fn first_block(wire: &mut Wire) -> Done<Block> {
    for _ in 0..20 {
        wire.send(*b"C");
        match read_block(wire, Duration::from_secs(3)).await? { None | Some(Block::Bad) => {} Some(b) => return Ok(b) }
    }
    Err(SILENT.into())
}

async fn receive_xy(kind: Kind, job: &Job, wire: &mut Wire) -> Done<usize> {
    let mut count = 0;
    loop {
        let facts = if kind == Kind::X { Facts { name: job.name.clone(), ..Default::default() } } else {
            let mut head = first_block(wire).await?;
            // The end of the file before may be repeated.
            while matches!(head, Block::End) { wire.send([ACK]); head = first_block(wire).await? }
            let Block::Data(_, head) = head else { return Err(SILENT.into()) };
            wire.send([ACK]);
            if head[0] == 0 { return Ok(count) }
            Facts::read(&head)
        };
        let mut progress = Progress { name: safe_name(&facts.name), file: count + 1, files: 0, done: 0, size: facts.size.unwrap_or(0) };
        let mut draft = Draft::new(job, facts)?;
        let (mut block, mut wanted, mut faults, mut ended) = (Some(first_block(wire).await?), 1u8, 0, false);
        loop {
            match block {
                Some(Block::Data(n, data)) if n == wanted => { draft.write(&data)?; wanted = wanted.wrapping_add(1); faults = 0; wire.send([ACK]) }
                // Our answer got lost, so the same comes again.
                Some(Block::Data(n, _)) if n == wanted.wrapping_sub(1) => wire.send([ACK]),
                Some(Block::Data(..)) => return Err("A part of the file is missing.".into()),
                Some(Block::End) if ended || kind == Kind::X => { wire.send([ACK]); break }
                // Noise can look like the end. A real end comes twice.
                Some(Block::End) => { ended = true; wire.send([NAK]) }
                None | Some(Block::Bad) => { faults += 1; if faults > 10 { return Err(SILENT.into()) } wire.send([NAK]) }
            }
            progress.done = draft.done;
            (job.tell)(progress.clone());
            block = read_block(wire, Duration::from_secs(10)).await?;
        }
        draft.finish()?;
        count += 1;
        if kind == Kind::X { return Ok(count) }
    }
}

// --- ZMODEM

const ZDLE: u8 = 0x18;
const ZRQINIT: u8 = 0;
const ZRINIT: u8 = 1;
const ZSINIT: u8 = 2;
const ZACK: u8 = 3;
const ZFILE: u8 = 4;
const ZSKIP: u8 = 5;
const ZNAK: u8 = 6;
const ZABORT: u8 = 7;
const ZFIN: u8 = 8;
const ZRPOS: u8 = 9;
const ZDATA: u8 = 10;
const ZEOF: u8 = 11;
const ZFERR: u8 = 12;
const ZCRC: u8 = 13;
const ZCHALLENGE: u8 = 14;
const ZCAN: u8 = 16;
const ZCOMMAND: u8 = 18;

/// How a piece of data ends: the frame is over, more follows, more follows and tell me, the frame is over and tell me.
const ZCRCE: u8 = b'h';
const ZCRCG: u8 = b'i';
const ZCRCQ: u8 = b'j';
const ZCRCW: u8 = b'k';

/// So much may be on its way without an answer. More would only fill the memory.
const WINDOW: u64 = 1 << 20;

#[derive(Debug, PartialEq, Clone, Copy)]
struct Head { kind: u8, data: [u8; 4], wide: bool }

impl Head { fn at(&self) -> u32 { u32::from_le_bytes(self.data) } }

fn hex_head(kind: u8, data: [u8; 4]) -> Vec<u8> {
    let mut all = vec![kind];
    all.extend(data);
    all.extend(crc16(0, &all).to_be_bytes());
    let mut out = b"**\x18B".to_vec();
    for b in all { out.extend(format!("{b:02x}").bytes()) }
    out.extend(b"\r\x8a");
    if kind != ZFIN && kind != ZACK { out.push(0x11) }
    out
}

/// Hides the bytes that lines and terminals may take for commands.
fn escape(out: &mut Vec<u8>, bytes: &[u8], all: bool) {
    for &b in bytes {
        let hide = match b & 0x7f { 0x10 | 0x11 | 0x13 | 0x0d => true, c => b == ZDLE || (all && c < 0x20) };
        if hide { out.extend([ZDLE, b ^ 0x40]) } else { out.push(b) }
    }
}

fn wide_head(kind: u8, data: [u8; 4], all: bool) -> Vec<u8> {
    let mut plain = vec![kind];
    plain.extend(data);
    plain.extend((!crc32(!0, &plain)).to_le_bytes());
    let mut out = b"*\x18C".to_vec();
    escape(&mut out, &plain, all);
    out
}

fn piece(data: &[u8], end: u8, all: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 8 + 12);
    escape(&mut out, data, all);
    out.extend([ZDLE, end]);
    escape(&mut out, &(!crc32(crc32(!0, data), &[end])).to_le_bytes(), all);
    if end == ZCRCW { out.push(0x11) }
    out
}

/// One byte with the hiding undone, or the end of a piece.
enum Got { Byte(u8), End(u8) }

async fn hidden(wire: &mut Wire) -> Done<Got> {
    loop {
        let b = wire.need().await?;
        if matches!(b, 0x11 | 0x13 | 0x91 | 0x93) { continue }
        if b != ZDLE { return Ok(Got::Byte(b)) }
        let mut cans = 1;
        loop {
            match wire.need().await? {
                ZDLE => { cans += 1; if cans >= 5 { return Err(REFUSED.into()) } }
                e @ (ZCRCE | ZCRCG | ZCRCQ | ZCRCW) => return Ok(Got::End(e)),
                b'l' => return Ok(Got::Byte(0x7f)),
                b'm' => return Ok(Got::Byte(0xff)),
                0x11 | 0x13 | 0x91 | 0x93 => {}
                b if b & 0x60 == 0x40 => return Ok(Got::Byte(b ^ 0x40)),
                _ => return Ok(Got::Byte(0)),
            }
        }
    }
}

/// The next header. Nothing when none comes in time or it is broken.
async fn read_head(wire: &mut Wire, limit: Duration) -> Done<Option<Head>> {
    let (mut stars, mut cans) = (0, 0);
    loop {
        let Some(b) = wire.byte(limit).await? else { return Ok(None) };
        match b {
            b'*' => { stars += 1; cans = 0 }
            ZDLE if stars > 0 => {
                stars = 0;
                match wire.need().await? {
                    b'B' => {
                        let mut all = vec![];
                        for _ in 0..7 {
                            let two = [wire.need().await? & 0x7f, wire.need().await? & 0x7f];
                            match std::str::from_utf8(&two).ok().and_then(|t| u8::from_str_radix(t, 16).ok()) { Some(b) => all.push(b), None => return Ok(None) }
                        }
                        if crc16(0, &all) != 0 { return Ok(None) }
                        return Ok(Some(Head { kind: all[0], data: [all[1], all[2], all[3], all[4]], wide: false }));
                    }
                    k @ (b'A' | b'C') => {
                        let wide = k == b'C';
                        let mut all = vec![];
                        while all.len() < if wide { 9 } else { 7 } { match hidden(wire).await? { Got::Byte(b) => all.push(b), Got::End(_) => return Ok(None) } }
                        let good = if wide { !crc32(!0, &all[..5]) == u32::from_le_bytes([all[5], all[6], all[7], all[8]]) } else { crc16(0, &all) == 0 };
                        if !good { return Ok(None) }
                        return Ok(Some(Head { kind: all[0], data: [all[1], all[2], all[3], all[4]], wide }));
                    }
                    ZDLE => cans = 2,
                    _ => {}
                }
            }
            ZDLE => { cans += 1; if cans >= 5 { return Err(REFUSED.into()) } }
            _ => { stars = 0; cans = 0 }
        }
    }
}

/// A piece of data and how it ends. Nothing when it is broken.
async fn read_piece(wire: &mut Wire, wide: bool) -> Done<Option<(Vec<u8>, u8)>> {
    let mut data = Vec::with_capacity(1024);
    let end = loop {
        match hidden(wire).await? {
            Got::Byte(b) if data.len() < 32 << 10 => data.push(b),
            Got::Byte(_) => return Ok(None),
            Got::End(e) => break e,
        }
    };
    let mut check = [0; 4];
    let len = if wide { 4 } else { 2 };
    for c in &mut check[..len] { match hidden(wire).await? { Got::Byte(b) => *c = b, Got::End(_) => return Ok(None) } }
    let good = if wide { !crc32(crc32(!0, &data), &[end]) == u32::from_le_bytes(check) } else { crc16(crc16(0, &data), &[end]) == u16::from_be_bytes([check[0], check[1]]) };
    Ok(good.then_some((data, end)))
}

async fn receive_z(job: &Job, wire: &mut Wire) -> Done<usize> {
    // Both ways at once, writing while receiving, and CRC with 32 bits.
    let ready = || hex_head(ZRINIT, [0, 0, 0, 0x23]);
    let (mut count, mut faults) = (0, 0);
    let mut draft: Option<Draft> = None;
    let mut progress = Progress::default();
    wire.send(ready());
    loop {
        let Some(head) = read_head(wire, Duration::from_secs(10)).await? else {
            faults += 1;
            if faults > 10 { return Err(SILENT.into()) }
            wire.send(match &draft { Some(d) => hex_head(ZRPOS, (d.done as u32).to_le_bytes()), None => ready() });
            continue;
        };
        match head.kind {
            ZRQINIT => wire.send(ready()),
            ZSINIT => { let good = read_piece(wire, head.wide).await?.is_some(); wire.send(hex_head(if good { ZACK } else { ZNAK }, [0; 4])) }
            ZCHALLENGE => wire.send(hex_head(ZACK, head.data)),
            ZFILE => {
                let Some((facts, _)) = read_piece(wire, head.wide).await? else { wire.send(hex_head(ZNAK, [0; 4])); continue };
                // The same file again means that our answer got lost.
                if draft.is_none() {
                    let facts = Facts::read(&facts);
                    if facts.size.is_some_and(|s| s > u64::from(u32::MAX)) { wire.send(hex_head(ZSKIP, [0; 4])); return Err("ZMODEM cannot carry files of more than 4 GB. Zftp can.".into()) }
                    progress = Progress { name: safe_name(&facts.name), file: count + 1, files: 0, done: 0, size: facts.size.unwrap_or(0) };
                    draft = Some(Draft::new(job, facts)?);
                    (job.tell)(progress.clone());
                }
                wire.send(hex_head(ZRPOS, (draft.as_ref().map_or(0, |d| d.done) as u32).to_le_bytes()));
            }
            ZDATA => {
                let Some(d) = &mut draft else { continue };
                if u64::from(head.at()) != d.done { wire.send(hex_head(ZRPOS, (d.done as u32).to_le_bytes())); continue }
                loop {
                    let Some((data, end)) = read_piece(wire, head.wide).await? else {
                        faults += 1;
                        if faults > 50 { return Err("The line is too noisy.".into()) }
                        wire.send(hex_head(ZRPOS, (d.done as u32).to_le_bytes()));
                        break;
                    };
                    faults = 0;
                    // The size is only a hint here. The end is told.
                    d.facts.size = None;
                    d.write(&data)?;
                    progress.done = d.done;
                    (job.tell)(progress.clone());
                    if matches!(end, ZCRCQ | ZCRCW) { wire.send(hex_head(ZACK, (d.done as u32).to_le_bytes())) }
                    if matches!(end, ZCRCE | ZCRCW) { break }
                }
            }
            ZEOF => match draft.take() {
                Some(d) if u64::from(head.at()) == d.done => { d.finish()?; count += 1; wire.send(ready()) }
                // Data is missing, and the sender was already told where to go on.
                d => draft = d,
            },
            ZFIN => {
                wire.send(hex_head(ZFIN, [0; 4]));
                // "Over and out".
                for _ in 0..2 { if wire.byte(Duration::from_millis(500)).await?.is_none_or(|b| b != b'O') { break } }
                return Ok(count);
            }
            ZCOMMAND => return Err("The server wants to run a command here. That is not allowed.".into()),
            ZABORT | ZCAN | ZFERR => return Err(REFUSED.into()),
            _ => {}
        }
    }
}

async fn send_z(job: &Job, wire: &mut Wire) -> Done<usize> {
    let limit = Duration::from_secs(10);
    let mut faults = 0;
    let mut wait = || { faults += 1; if faults > 10 { Err(SILENT.to_string()) } else { Ok(()) } };
    let (all, buffer) = loop {
        match read_head(wire, limit).await? {
            Some(h) if h.kind == ZRINIT => break (h.data[3] & 0x40 != 0, u64::from(u16::from_le_bytes([h.data[0], h.data[1]]))),
            Some(h) if h.kind == ZCHALLENGE => wire.send(hex_head(ZACK, h.data)),
            Some(h) if matches!(h.kind, ZABORT | ZCAN | ZFIN) => return Err(REFUSED.into()),
            _ => { wait()?; wire.send(hex_head(ZRQINIT, [0; 4])) }
        }
    };
    let mut count = 0;
    for (i, path) in job.files.iter().enumerate() {
        let (facts, mut file) = Facts::of(path)?;
        let size = facts.size.unwrap_or(0);
        if size > u64::from(u32::MAX) { return Err(format!("{} is larger than 4 GB, which ZMODEM cannot carry. Zftp can.", facts.name)) }
        let mut progress = Progress { name: facts.name.clone(), file: i + 1, files: job.files.len(), done: 0, size };
        (job.tell)(progress.clone());
        let mut intro = facts.write();
        intro.extend(format!(" 0 {} 0\0", job.files.len() - i).bytes());
        let offer = [wide_head(ZFILE, [0, 0, 0, 1], all), piece(&intro, ZCRCW, all)].concat();
        wire.send(offer.clone());
        let mut at = loop {
            match read_head(wire, limit).await? {
                Some(h) if h.kind == ZRPOS => break Some(u64::from(h.at())),
                Some(h) if h.kind == ZSKIP => break None,
                Some(h) if h.kind == ZCRC => {
                    // The receiver has a file like this and wants to compare.
                    let (mut crc, mut part) = (!0, vec![0; 64 << 10]);
                    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                    loop { let n = fill(&mut file, &mut part)?; if n == 0 { break } crc = crc32(crc, &part[..n]) }
                    wire.send(hex_head(ZCRC, (!crc).to_le_bytes()));
                }
                Some(h) if matches!(h.kind, ZABORT | ZCAN | ZFERR | ZFIN) => return Err(REFUSED.into()),
                // It said that it is ready before it saw the offer.
                Some(h) if h.kind == ZRINIT => wait()?,
                _ => { wait()?; wire.send(offer.clone()) }
            }
        };
        let window = if buffer > 0 { buffer } else { WINDOW };
        while let Some(start) = at.take() {
            let start = start.min(size);
            file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
            wire.send(wide_head(ZDATA, (start as u32).to_le_bytes(), all));
            let (mut sent, mut told, mut asked) = (start, start, start);
            let mut part = vec![0; 1024];
            loop {
                let n = fill(&mut file, &mut part)?;
                sent += n as u64;
                let last = n < part.len() || sent >= size;
                // A receiver with a buffer wants to rest when it is full. Others only tell how far they are.
                let full = buffer > 0 && sent - asked + 1024 > buffer;
                let end = if last { ZCRCE } else if full { ZCRCW } else if sent - asked >= window / 8 { ZCRCQ } else { ZCRCG };
                if matches!(end, ZCRCW | ZCRCQ) { asked = sent }
                wire.send(piece(&part[..n], end, all));
                if last {
                    wire.send(hex_head(ZEOF, (sent as u32).to_le_bytes()));
                    break;
                }
                while (at.is_none() && (wire.has_news() || end == ZCRCW && told < sent)) || sent - told > window {
                    match read_head(wire, Duration::from_secs(30)).await? {
                        Some(h) if h.kind == ZACK => { told = told.max(u64::from(h.at()).min(sent)); progress.done = told; (job.tell)(progress.clone()) }
                        Some(h) if h.kind == ZRPOS => { wait()?; at = Some(u64::from(h.at())); break }
                        Some(h) if matches!(h.kind, ZABORT | ZCAN | ZFERR | ZFIN) => return Err(REFUSED.into()),
                        Some(_) => {}
                        None => wait()?,
                    }
                }
                if at.is_some() { break }
                tokio::task::yield_now().await;
            }
            while at.is_none() {
                match read_head(wire, limit).await? {
                    Some(h) if h.kind == ZRINIT => { count += 1; progress.done = size; (job.tell)(progress.clone()); break }
                    Some(h) if h.kind == ZRPOS => { wait()?; at = Some(u64::from(h.at())) }
                    Some(h) if h.kind == ZACK => { progress.done = u64::from(h.at()).min(size); (job.tell)(progress.clone()) }
                    Some(h) if h.kind == ZSKIP => break,
                    Some(h) if matches!(h.kind, ZABORT | ZCAN | ZFERR | ZFIN) => return Err(REFUSED.into()),
                    Some(_) => {}
                    None => { wait()?; wire.send(hex_head(ZEOF, (size as u32).to_le_bytes())) }
                }
            }
        }
    }
    for _ in 0..3 {
        wire.send(hex_head(ZFIN, [0; 4]));
        if read_head(wire, Duration::from_secs(3)).await?.is_some_and(|h| h.kind == ZFIN) { break }
    }
    wire.send(*b"OO");
    Ok(count)
}

// --- trzsz

/// The program on the server speaks in lines like "#NAME:...". Texts are packed with zlib and written in base64.
struct Lines<'a> { wire: &'a mut Wire, end: &'static str, junk: bool }

pub fn pack(bytes: &[u8]) -> String {
    use base64::Engine;
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
    let _ = z.write_all(bytes);
    base64::engine::general_purpose::STANDARD.encode(z.finish().unwrap_or_default())
}

/// More than the largest piece that is ever sent, so that a small text cannot fill the memory.
const PIECE: usize = 32 << 20;

pub fn unpack(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).ok()?;
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(&bytes[..]).take(PIECE as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= PIECE).then_some(out)
}

impl Lines<'_> {
    fn say(&self, kind: &str, text: &str) { self.wire.send(format!("#{kind}:{text}{}", self.end)) }
    fn say_text(&self, kind: &str, text: &[u8]) { self.say(kind, &pack(text)) }

    /// The next line of this kind.
    async fn hear(&mut self, kind: &str) -> Done<String> {
        let mut line = vec![];
        loop {
            match self.wire.byte(Duration::from_secs(30)).await?.ok_or(SILENT)? {
                // tmux breaks long lines.
                b'\n' if self.junk && line.last() == Some(&b'\r') => { line.pop(); }
                b'\n' => break,
                // Windows servers end a line with "!".
                b'!' if self.end == "!\n" => break,
                0 => {}
                b if line.len() < PIECE * 2 => line.push(b),
                _ => return Err("The server sent a line without an end.".into()),
            }
        }
        let line = String::from_utf8_lossy(&line).into_owned();
        let start = line.rfind(&format!("#{kind}:")).or_else(|| line.rfind('#')).unwrap_or(0);
        let (got, text) = line[start..].split_once(':').ok_or("The server sent something else than expected.")?;
        let text = text.trim_end_matches('\r');
        match &got[got.len().min(1)..] {
            k if k == kind => Ok(text.to_owned()),
            "FAIL" | "fail" | "EXIT" => Err(unpack(text).map_or(REFUSED.into(), |t| String::from_utf8_lossy(&t).into_owned())),
            _ => Err("The server sent something else than expected.".into()),
        }
    }

    async fn hear_text(&mut self, kind: &str) -> Done<Vec<u8>> { unpack(&self.hear(kind).await?).ok_or("The server sent broken data.".into()) }
    async fn hear_number(&mut self, kind: &str) -> Done<u64> { self.hear(kind).await?.trim().parse().map_err(|_| "The server sent a broken number.".to_string()) }

    /// The server repeats what it got.
    async fn same(&mut self, number: u64) -> Done<()> { if self.hear_number("SUCC").await? == number { Ok(()) } else { Err("The server lost a part of the data.".into()) } }
}

/// Does what a line like "::TRZSZ:TRANSFER:R:1.1.8:0012345678900:0" asks for. Without `job` the server hears "no".
pub async fn run_trzsz(call: &str, job: Option<&Job>, wire: &mut Wire) -> Done<usize> {
    let mut parts = call.trim().trim_start_matches("::TRZSZ:TRANSFER:").split(':');
    let mode = parts.next().unwrap_or_default().to_owned();
    // The number tells what the server is: "10" at its end is Windows, "20" is tmux.
    let id = parts.nth(1).unwrap_or_default();
    let windows = id == "1" || (id.len() == 13 && id.ends_with("10"));
    let mut lines = Lines { wire, end: if windows { "!\n" } else { "\n" }, junk: false };
    let mut answer = serde_json::json!({ "lang": "rust", "version": "1.1.8", "confirm": job.is_some(), "support_dir": true, "binary": false, "protocol": 1 });
    if windows { answer["newline"] = "!\n".into() }
    lines.say_text("ACT", answer.to_string().as_bytes());
    let Some(job) = job else { return Ok(0) };
    let end = trzsz(&mode, job, &mut lines).await;
    match &end {
        Ok((_, names)) => lines.say_text("EXIT", format!("Saved {}", names.join(", ")).as_bytes()),
        Err(e) => lines.say_text("fail", e.as_bytes()),
    }
    end.map(|(n, _)| n)
}

async fn trzsz(mode: &str, job: &Job, lines: &mut Lines<'_>) -> Done<(usize, Vec<String>)> {
    let config: serde_json::Value = serde_json::from_slice(&lines.hear_text("CFG").await?).map_err(|_| "The server sent broken settings.")?;
    let is = |name: &str| config[name].as_bool().unwrap_or(false);
    lines.junk = is("tmux_output_junk");
    let (tree, overwrite) = (is("directory"), is("overwrite") || job.overwrite);
    let largest = config["bufsize"].as_u64().unwrap_or(1 << 20).clamp(1024, 1 << 20) as usize;
    if mode == "S" { return trzsz_receive(job, lines, tree, overwrite).await }

    let mut list = vec![];
    for (i, path) in job.files.iter().enumerate() { collect(path, i, vec![], tree, &mut list)? }
    lines.say("NUM", &list.len().to_string());
    lines.same(list.len() as u64).await?;
    let (files, mut count, mut names) = (list.iter().filter(|e| !e.folder).count(), 0, vec![]);
    for e in &list {
        let name = e.name.last().cloned().unwrap_or_default();
        if tree { lines.say_text("NAME", serde_json::json!({ "path_id": e.id, "path_name": e.name, "is_dir": e.folder }).to_string().as_bytes()) } else { lines.say_text("NAME", name.as_bytes()) }
        let there = String::from_utf8_lossy(&lines.hear_text("SUCC").await?).into_owned();
        if !names.contains(&there) { names.push(there) }
        if e.folder { continue }
        let (facts, mut file) = Facts::of(&e.path)?;
        let size = facts.size.unwrap_or(0);
        lines.say("SIZE", &size.to_string());
        lines.same(size).await?;
        let mut progress = Progress { name, file: count + 1, files, done: 0, size };
        let (mut len, mut sum) = (1024, md5::Context::new());
        while progress.done < size {
            (job.tell)(progress.clone());
            let start = std::time::Instant::now();
            let mut part = vec![0; len.min((size - progress.done) as usize)];
            let n = fill(&mut file, &mut part)?;
            if n < part.len() { return Err(format!("{} became shorter in the meantime.", facts.name)) }
            lines.say_text("DATA", &part);
            sum.consume(&part);
            lines.same(n as u64).await?;
            progress.done += n as u64;
            let took = start.elapsed();
            if took < Duration::from_millis(500) { len = (len * 2).min(largest) } else if took > Duration::from_secs(2) { len = 1024 }
        }
        let sum = sum.finalize().0;
        lines.say_text("MD5", &sum);
        if lines.hear_text("SUCC").await? != sum { return Err("The file arrived with an error.".into()) }
        count += 1;
        (job.tell)(progress);
    }
    Ok((count, names))
}

struct Entry { id: usize, path: PathBuf, name: Vec<String>, folder: bool }

fn collect(path: &Path, id: usize, above: Vec<String>, tree: bool, list: &mut Vec<Entry>) -> Done<()> {
    let own = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut name = above;
    name.push(own.clone());
    // Links inside of a folder may lead in circles.
    let folder = if name.len() > 1 { path.symlink_metadata() } else { path.metadata() }.map_err(|e| format!("Could not read {own}: {e}"))?.is_dir();
    if folder && !tree { return Err(format!("{own} is a folder. Start trz with -d to send folders.")) }
    if !folder && !path.is_file() { return Ok(()) }
    list.push(Entry { id, path: path.to_owned(), name: name.clone(), folder });
    if folder {
        let mut inside: Vec<_> = std::fs::read_dir(path).map_err(|e| format!("Could not read {own}: {e}"))?.flatten().map(|e| e.path()).collect();
        inside.sort();
        for p in inside { collect(&p, id, name.clone(), tree, list)? }
    }
    Ok(())
}

async fn trzsz_receive(job: &Job, lines: &mut Lines<'_>, tree: bool, overwrite: bool) -> Done<(usize, Vec<String>)> {
    let number = lines.hear_number("NUM").await?;
    lines.say("SUCC", &number.to_string());
    let (mut count, mut names) = (0, vec![]);
    let mut roots = std::collections::HashMap::<u64, String>::new();
    for _ in 0..number {
        let text = lines.hear_text("NAME").await?;
        let (path, folder) = if tree {
            let entry: serde_json::Value = serde_json::from_slice(&text).map_err(|_| "The server sent a broken name.")?;
            let mut path: Vec<String> = entry["path_name"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(str::to_owned).collect();
            // Nothing may leave the folder.
            if path.is_empty() || path.iter().any(|p| *p != safe_name(p)) { return Err("The server sent a name that is not allowed.".into()) }
            let id = entry["path_id"].as_u64().unwrap_or(0);
            let root = roots.entry(id).or_insert_with(|| if overwrite { path[0].clone() } else { last_name(&free_path(&job.folder, &path[0])) });
            path[0].clone_from(root);
            (path, entry["is_dir"].as_bool().unwrap_or(false))
        } else {
            let name = safe_name(&String::from_utf8_lossy(&text));
            (vec![if overwrite { name } else { last_name(&free_path(&job.folder, &name)) }], false)
        };
        let mut place = job.folder.clone();
        for p in &path[..path.len() - usize::from(!folder)] {
            place.push(p);
            // A link could lead somewhere else.
            if place.is_symlink() { return Err(format!("{} is a link.", place.display())) }
            if !place.is_dir() { std::fs::create_dir(&place).map_err(|e| format!("Could not make {}: {e}", place.display()))? }
        }
        lines.say_text("SUCC", path[0].as_bytes());
        if !names.contains(&path[0]) { names.push(path[0].clone()) }
        if folder { continue }
        let size = lines.hear_number("SIZE").await?;
        lines.say("SUCC", &size.to_string());
        let name = path.last().cloned().unwrap_or_default();
        let mut progress = Progress { name: name.clone(), file: count + 1, files: if tree { 0 } else { number as usize }, done: 0, size };
        let inner = Job { files: vec![], folder: place, name: String::new(), overwrite: true, block: 0, stop: job.stop.clone(), tell: Box::new(|_| {}) };
        let mut draft = Draft::new(&inner, Facts { name, size: Some(size), ..Default::default() })?;
        let mut sum = md5::Context::new();
        while draft.done < size {
            (job.tell)(progress.clone());
            let data = lines.hear_text("DATA").await?;
            if data.is_empty() || data.len() as u64 > size - draft.done { return Err("The server sent more than it said.".into()) }
            draft.write(&data)?;
            sum.consume(&data);
            lines.say("SUCC", &data.len().to_string());
            progress.done = draft.done;
        }
        let sum = sum.finalize().0;
        if lines.hear_text("MD5").await? != sum { return Err("The file arrived with an error.".into()) }
        lines.say_text("SUCC", &sum);
        draft.finish()?;
        count += 1;
        (job.tell)(progress);
    }
    Ok((count, names))
}

fn last_name(path: &Path) -> String { path.file_name().unwrap_or_default().to_string_lossy().into_owned() }

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    struct Bench { folder: PathBuf }
    impl Bench {
        fn new() -> Bench { let folder = std::env::temp_dir().join(format!("zshell-modem-{}", crate::store::new_uid())); for d in ["a", "b"] { std::fs::create_dir_all(folder.join(d)).unwrap() } Bench { folder } }
        fn file(&self, name: &str, size: usize) -> PathBuf {
            let path = self.folder.join("a").join(name);
            // Every byte value and every pair that needs care comes up.
            std::fs::write(&path, (0..size).map(|i| (i * 7 + i / 251) as u8).collect::<Vec<_>>()).unwrap();
            path
        }
        fn same(&self, name: &str) { assert!(std::fs::read(self.folder.join("a").join(name)).unwrap() == std::fs::read(self.folder.join("b").join(name)).unwrap(), "{name} differs") }
        fn job(&self, files: Vec<PathBuf>) -> Job {
            Job { files, folder: self.folder.join("b"), name: "x".into(), overwrite: false, block: 1024, stop: Arc::default(), tell: Box::new(|_| {}) }
        }
    }
    impl Drop for Bench { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.folder); } }

    /// Two ends of one line. `spoil` breaks a byte now and then.
    fn line(spoil: usize) -> (Wire, Wire) {
        let ((a, ra), (b, rb)) = (unbounded_channel::<Vec<u8>>(), unbounded_channel::<Vec<u8>>());
        let sent = std::sync::atomic::AtomicUsize::new(0);
        let noisy = move |mut bytes: Vec<u8>| {
            let from = sent.fetch_add(bytes.len(), Ordering::Relaxed);
            if spoil > 0 && from / spoil != (from + bytes.len()) / spoil { let at = bytes.len() / 2; bytes[at] ^= 0x55 }
            let _ = a.send(bytes);
        };
        (Wire::new(rb, Box::new(noisy), Arc::default()), Wire::new(ra, Box::new(move |x| { let _ = b.send(x); }), Arc::default()))
    }

    #[tokio::test]
    async fn both_ends_understand_each_other() {
        for (kind, spoil) in [(Kind::Z, 0), (Kind::Y, 0), (Kind::Z, 40_000), (Kind::Y, 40_000)] {
            let bench = Bench::new();
            let files = vec![bench.file("one.bin", 150_000), bench.file("empty", 0), bench.file("three.txt", 1024)];
            let (mut here, mut there) = line(spoil);
            let (out, back) = (bench.job(files), bench.job(vec![]));
            let (a, b) = tokio::join!(run(kind, &out, &mut here), run(kind, &back, &mut there));
            assert_eq!((a, b), (Ok(3), Ok(3)), "{kind:?} {spoil}");
            for name in ["one.bin", "empty", "three.txt"] { bench.same(name) }
            assert_eq!(std::fs::read_dir(bench.folder.join("b")).unwrap().count(), 3);
        }
    }

    /// Against the real programs, if ZSHELL_TEST_RZ says in which folder they are.
    #[tokio::test]
    async fn real_programs() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Some(tools) = std::env::var_os("ZSHELL_TEST_RZ").map(PathBuf::from) else { return };
        for (kind, send, receive) in [(Kind::Z, "sz", "rz"), (Kind::Y, "sb", "rb"), (Kind::X, "sx", "rx")] {
            for up in [true, false] {
                let bench = Bench::new();
                let names: &[&str] = if kind == Kind::X { &["one.bin"] } else { &["one.bin", "empty", "three.txt"] };
                let files: Vec<PathBuf> = names.iter().zip([3_000_064, 0, 1024]).map(|(n, s)| bench.file(n, s)).collect();
                // Through a terminal line that stays open a little longer, as on a server.
                let mut line = format!("SYSTEM:{} -b", tools.join(if up { receive } else { send }).display());
                if up { if kind == Kind::X { line.push_str(" one.bin") } } else { files.iter().for_each(|f| line.push_str(&format!(" {}", f.display()))) }
                let mut command = tokio::process::Command::new("socat");
                command.args(["-", &(line + " && sleep 0.3,pty,rawer,echo=0")]).current_dir(bench.folder.join(if up { "b" } else { "a" }));
                let mut child = command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true).spawn().unwrap();
                let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
                let ((tx, rx), (out, mut sent)) = (unbounded_channel(), unbounded_channel::<Vec<u8>>());
                tokio::spawn(async move { while let Some(b) = sent.recv().await { if to.write_all(&b).await.is_err() { break } } });
                tokio::spawn(async move { let mut b = vec![0; 8192]; while let Ok(n @ 1..) = from.read(&mut b).await { if tx.send(b[..n].to_vec()).is_err() { break } } });
                let mut wire = Wire::new(rx, Box::new(move |b| { let _ = out.send(b); }), Arc::default());
                let job = Job { name: "one.bin".into(), ..bench.job(if up { files } else { vec![] }) };
                let start = std::time::Instant::now();
                assert_eq!(run(kind, &job, &mut wire).await, Ok(names.len()), "{kind:?} up: {up}");
                assert!(tokio::time::timeout(Duration::from_secs(5), child.wait()).await.expect("it ends").unwrap().success(), "{kind:?} up: {up}");
                println!("{kind:?} up: {up}, {:?}", start.elapsed());
                if kind == Kind::X && !up { continue }
                for name in names { bench.same(name) }
            }
        }
    }

    /// Against the real programs, if ZSHELL_TEST_TRZSZ is the folder with their Python module.
    #[tokio::test]
    async fn real_trzsz() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Some(tools) = std::env::var_os("ZSHELL_TEST_TRZSZ") else { return };
        for (up, tree) in [(true, false), (false, false), (true, true), (false, true)] {
            let bench = Bench::new();
            let mut files = vec![bench.file("one.bin", 3_000_000), bench.file("empty", 0), bench.file("three \u{e9}.txt", 1024)];
            if tree {
                std::fs::create_dir_all(bench.folder.join("a/deep/er")).unwrap();
                bench.file("deep/er/four", 5000);
                files.push(bench.folder.join("a/deep"));
            }
            let list: String = if up { String::new() } else { files.iter().map(|f| format!(" '{}'", f.display())).collect() };
            let line = format!("SYSTEM:\"PYTHONPATH='{}' python3 -m trzsz.svr.{}{}{list} && sleep 0.3\",pty,rawer,echo=0", tools.display(), if up { "recv" } else { "send" }, if tree { " -d" } else { "" });
            let mut child = tokio::process::Command::new("socat").args(["-", &line]).env_remove("TMUX").current_dir(bench.folder.join(if up { "b" } else { "a" }))
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).kill_on_drop(true).spawn().unwrap();
            let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
            let ((tx, rx), (out, mut sent)) = (unbounded_channel(), unbounded_channel::<Vec<u8>>());
            tokio::spawn(async move { while let Some(b) = sent.recv().await { if to.write_all(&b).await.is_err() { break } } });
            let mut first = vec![0; 1000];
            let n = from.read(&mut first).await.unwrap();
            let call = String::from_utf8_lossy(&first[..n]).into_owned();
            let call = &call[call.find("::TRZSZ").expect("it calls")..];
            tokio::spawn(async move { let mut b = vec![0; 8192]; while let Ok(n @ 1..) = from.read(&mut b).await { if tx.send(b[..n].to_vec()).is_err() { break } } });
            let mut wire = Wire::new(rx, Box::new(move |b| { let _ = out.send(b); }), Arc::default());
            let job = bench.job(if up { files } else { vec![] });
            assert_eq!(run_trzsz(call, Some(&job), &mut wire).await, Ok(if tree { 4 } else { 3 }), "up: {up}, tree: {tree}");
            assert!(tokio::time::timeout(Duration::from_secs(5), child.wait()).await.expect("it ends").unwrap().success());
            for name in ["one.bin", "empty", "three \u{e9}.txt"] { bench.same(name) }
            if tree { bench.same("deep/er/four") }
        }
    }

    #[test]
    fn packed_texts() {
        assert_eq!(unpack(&pack(b"hello")).as_deref(), Some(&b"hello"[..]));
        assert_eq!((unpack("no base64!"), unpack("aGVsbG8=")), (None, None));
    }

    #[tokio::test]
    async fn stopping_leaves_nothing() {
        let bench = Bench::new();
        let (mut here, mut there) = line(0);
        let (out, back) = (bench.job(vec![bench.file("big", 8 << 20)]), bench.job(vec![]));
        let stop = here.stop.clone();
        let out = Job { tell: Box::new(move |p| if p.done > 100_000 { stop.store(true, Ordering::Relaxed) }), ..out };
        let (a, b) = tokio::join!(run(Kind::Z, &out, &mut here), run(Kind::Z, &back, &mut there));
        assert_eq!((a, b), (Err(STOPPED.into()), Err(REFUSED.into())));
        assert_eq!(std::fs::read_dir(bench.folder.join("b")).unwrap().count(), 0);
    }

    #[test]
    fn names_stay_in_their_folder() {
        assert_eq!([safe_name("../../etc/passwd"), safe_name("a\\b.txt"), safe_name(".."), safe_name("")], ["passwd", "b.txt", "received", "received"]);
        assert_eq!(crc16(0, b"123456789"), 0x31c3);
        assert_eq!(!crc32(!0, b"123456789"), 0xcbf4_3926);
        assert_eq!(Facts::read(b"a.txt\x0012 14000000000 100644 0 1 12\0"), Facts { name: "a.txt".into(), size: Some(12), time: Some(0o14000000000), mode: Some(0o644) });
    }
}
