//! Kerberos tickets, through the library of the system.

use crate::gss::KERBEROS;
use libloading::Library;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

// The Macs with Intel processors pack these two more tightly than C usually does.
#[cfg_attr(not(all(target_os = "macos", target_arch = "x86_64")), repr(C))]
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), repr(C, packed(2)))]
struct Oid { length: u32, elements: *const c_void }
#[cfg_attr(not(all(target_os = "macos", target_arch = "x86_64")), repr(C))]
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), repr(C, packed(2)))]
struct Buffer { length: usize, value: *mut c_void }

type Release = unsafe extern "C" fn(*mut u32, *mut Buffer) -> u32;
type ImportName = unsafe extern "C" fn(*mut u32, *const Buffer, *const Oid, *mut *mut c_void) -> u32;
type ReleaseName = unsafe extern "C" fn(*mut u32, *mut *mut c_void) -> u32;
#[allow(clippy::type_complexity)]
type Init = unsafe extern "C" fn(*mut u32, *mut c_void, *mut *mut c_void, *mut c_void, *const Oid, u32, u32, *mut c_void, *const Buffer, *mut *const Oid, *mut Buffer, *mut u32, *mut u32) -> u32;
type GetMic = unsafe extern "C" fn(*mut u32, *mut c_void, u32, *const Buffer, *mut Buffer) -> u32;
type Delete = unsafe extern "C" fn(*mut u32, *mut *mut c_void, *mut Buffer) -> u32;
type Display = unsafe extern "C" fn(*mut u32, u32, i32, *const Oid, *mut u32, *mut Buffer) -> u32;

/// "A service on a host", 1.2.840.113554.1.2.1.4.
static SERVICE: [u8; 10] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 1, 2, 1, 4];

const DELEGATE: u32 = 1;
const MUTUAL: u32 = 2;
const INTEGRITY: u32 = 32;
const CONTINUE: u32 = 1;
/// The upper half of a result holds what went wrong.
const FAULTS: u32 = 0xffff_0000;

fn oid(bytes: &'static [u8]) -> Oid { Oid { length: bytes.len() as u32, elements: bytes.as_ptr().cast() } }

pub struct Context { library: Library, name: *mut c_void, context: *mut c_void, flags: u32 }

// SAFETY: the two pointers belong to this value alone, and the library allows any thread, one after the other.
unsafe impl Send for Context {}

impl Context {
    pub fn new(host: &str, delegate: bool) -> Result<Context, String> {
        let load = |name: &str| {
            // SAFETY: a library of the system, whose start code does nothing special.
            unsafe { Library::new(name) }
        };
        let library = crate::os::KERBEROS.iter().find_map(|n| load(n).ok()).ok_or("Kerberos is not installed on this computer.")?;
        let mut new = Context { library, name: null_mut(), context: null_mut(), flags: MUTUAL | INTEGRITY | if delegate { DELEGATE } else { 0 } };
        let mut text = format!("host@{host}").into_bytes();
        let (service, mut minor) = (oid(&SERVICE), 0);
        let buffer = Buffer { length: text.len(), value: text.as_mut_ptr().cast() };
        // SAFETY: the type is the one in gssapi.h, and everything lives until the call is over.
        let major = unsafe { new.library.get::<ImportName>("gss_import_name").map_err(|e| e.to_string())?(&mut minor, &buffer, &service, &mut new.name) };
        if major & FAULTS != 0 { return Err(new.words(major, minor)) }
        Ok(new)
    }

    /// One step of the conversation: what to send, and whether it is complete.
    pub fn step(&mut self, input: Option<&[u8]>) -> Result<(Vec<u8>, bool), String> {
        let (mech, mut minor, mut out) = (oid(&KERBEROS), 0, Buffer { length: 0, value: null_mut() });
        let given = input.map(|i| Buffer { length: i.len(), value: i.as_ptr().cast_mut().cast() });
        let given = given.as_ref().map_or(null(), std::ptr::from_ref);
        // SAFETY: as above. The library only reads the input.
        let major = unsafe {
            self.library.get::<Init>("gss_init_sec_context").map_err(|e| e.to_string())?(
                &mut minor, null_mut(), &mut self.context, self.name, &mech, self.flags, 0, null_mut(), given, null_mut(), &mut out, null_mut(), null_mut(),
            )
        };
        let token = self.take(out);
        if major & FAULTS != 0 { return Err(self.words(major, minor)) }
        Ok((token, major & CONTINUE == 0))
    }

    /// Proves that both sides mean the same connection.
    pub fn seal(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        let (mut minor, mut out) = (0, Buffer { length: 0, value: null_mut() });
        let given = Buffer { length: data.len(), value: data.as_ptr().cast_mut().cast() };
        // SAFETY: as above.
        let major = unsafe { self.library.get::<GetMic>("gss_get_mic").map_err(|e| e.to_string())?(&mut minor, self.context, 0, &given, &mut out) };
        let seal = self.take(out);
        if major & FAULTS == 0 { Ok(seal) } else { Err(self.words(major, minor)) }
    }

    /// Copies what the library made, and gives its memory back.
    fn take(&self, mut buffer: Buffer) -> Vec<u8> {
        if buffer.value.is_null() { return vec![] }
        // SAFETY: the library filled the buffer with this many bytes, and it is released once.
        unsafe {
            let bytes = std::slice::from_raw_parts(buffer.value.cast::<u8>(), buffer.length).to_vec();
            if let Ok(release) = self.library.get::<Release>("gss_release_buffer") { release(&mut 0, &mut buffer); }
            bytes
        }
    }

    /// The library's own words for a problem.
    fn words(&self, major: u32, minor: u32) -> String {
        let mech = oid(&KERBEROS);
        let mut all = vec![];
        for (code, kind) in [(minor, 2), (major, 1)] {
            let (mut more, mut out) = (0, Buffer { length: 0, value: null_mut() });
            // SAFETY: as above.
            unsafe { if let Ok(display) = self.library.get::<Display>("gss_display_status") { display(&mut 0, code, kind, &mech, &mut more, &mut out); } }
            let text = String::from_utf8_lossy(&self.take(out)).into_owned();
            if code != 0 && !text.is_empty() { all.push(text) }
        }
        all.into_iter().next().unwrap_or_else(|| "Kerberos did not work.".into())
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: both were made by this library, or are still empty, which it accepts.
        unsafe {
            if let Ok(delete) = self.library.get::<Delete>("gss_delete_sec_context") && !self.context.is_null() { delete(&mut 0, &mut self.context, null_mut()); }
            if let Ok(release) = self.library.get::<ReleaseName>("gss_release_name") && !self.name.is_null() { release(&mut 0, &mut self.name); }
        }
    }
}
