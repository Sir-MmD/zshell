//! Kerberos tickets, which a computer in a Windows domain has from the start.

use super::wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{SEC_E_NO_CREDENTIALS, SEC_E_OK, SEC_E_TARGET_UNKNOWN, SEC_E_WRONG_PRINCIPAL, SEC_I_CONTINUE_NEEDED};
use windows_sys::Win32::Security::Authentication::Identity::{
    AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle, ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_DELEGATE, ISC_REQ_INTEGRITY, ISC_REQ_MUTUAL_AUTH, InitializeSecurityContextW,
    MakeSignature, QueryContextAttributesW, SECBUFFER_DATA, SECBUFFER_TOKEN, SECBUFFER_VERSION, SECPKG_ATTR_SIZES, SECPKG_CRED_OUTBOUND, SECURITY_NATIVE_DREP, SecBuffer, SecBufferDesc, SecPkgContext_Sizes,
};
use windows_sys::Win32::Security::Credentials::SecHandle;

pub struct Context { ticket: SecHandle, context: Option<SecHandle>, host: Vec<u16>, flags: u32 }

fn words(code: i32) -> String {
    match code {
        SEC_E_NO_CREDENTIALS => "There is no Kerberos ticket. This computer is probably not in a domain.".into(),
        SEC_E_TARGET_UNKNOWN | SEC_E_WRONG_PRINCIPAL => "The domain does not know this server.".into(),
        _ => format!("Kerberos did not work: {}", std::io::Error::from_raw_os_error(code)),
    }
}

fn list(buffers: &mut [SecBuffer]) -> SecBufferDesc { SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: buffers.len() as u32, pBuffers: buffers.as_mut_ptr() } }

impl Context {
    pub fn new(host: &str, delegate: bool) -> Result<Context, String> {
        let (package, mut ticket, mut until) = (wide("Kerberos"), SecHandle::default(), 0);
        // SAFETY: the name ends with a zero, and both results are on this stack. The rest may be empty.
        let code = unsafe { AcquireCredentialsHandleW(null(), package.as_ptr(), SECPKG_CRED_OUTBOUND, null(), null(), None, null(), &mut ticket, &mut until) };
        if code != SEC_E_OK { return Err(words(code)) }
        let flags = ISC_REQ_MUTUAL_AUTH | ISC_REQ_INTEGRITY | ISC_REQ_ALLOCATE_MEMORY | if delegate { ISC_REQ_DELEGATE } else { 0 };
        Ok(Context { ticket, context: None, host: wide(&format!("host/{host}")), flags })
    }

    /// One step of the conversation: what to send, and whether it is complete.
    pub fn step(&mut self, input: Option<&[u8]>) -> Result<(Vec<u8>, bool), String> {
        let mut given = [SecBuffer { cbBuffer: input.map_or(0, |i| i.len() as u32), BufferType: SECBUFFER_TOKEN, pvBuffer: input.map_or(null_mut(), |i| i.as_ptr().cast_mut().cast()) }];
        let mut made = [SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_TOKEN, pvBuffer: null_mut() }];
        let (given, mut out) = (list(&mut given), list(&mut made));
        let (mut next, mut got, mut until) = (self.context.unwrap_or_default(), 0, 0);
        // SAFETY: all buffers are as long as they say and live until the call is over. Windows only reads the input,
        // and what it makes is copied and then given back to it once.
        unsafe {
            let code = InitializeSecurityContextW(
                &self.ticket, self.context.as_ref().map_or(null(), std::ptr::from_ref), self.host.as_ptr(), self.flags, 0, SECURITY_NATIVE_DREP,
                if input.is_some() { &given } else { null() }, 0, &mut next, &mut out, &mut got, &mut until,
            );
            let token = if made[0].pvBuffer.is_null() { vec![] } else { std::slice::from_raw_parts(made[0].pvBuffer.cast::<u8>(), made[0].cbBuffer as usize).to_vec() };
            if !made[0].pvBuffer.is_null() { FreeContextBuffer(made[0].pvBuffer); }
            if code != SEC_E_OK && code != SEC_I_CONTINUE_NEEDED { return Err(words(code)) }
            self.context = Some(next);
            Ok((token, code == SEC_E_OK))
        }
    }

    /// Proves that both sides mean the same connection.
    pub fn seal(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        let Some(context) = &self.context else { return Err("Kerberos did not work.".into()) };
        // SAFETY: the context is alive, and all buffers are as long as they say.
        unsafe {
            let mut sizes: SecPkgContext_Sizes = std::mem::zeroed();
            let code = QueryContextAttributesW(context, SECPKG_ATTR_SIZES, (&raw mut sizes).cast());
            if code != SEC_E_OK { return Err(words(code)) }
            let mut seal = vec![0u8; sizes.cbMaxSignature as usize];
            let mut both = [
                SecBuffer { cbBuffer: data.len() as u32, BufferType: SECBUFFER_DATA, pvBuffer: data.as_ptr().cast_mut().cast() },
                SecBuffer { cbBuffer: seal.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: seal.as_mut_ptr().cast() },
            ];
            let code = MakeSignature(context, 0, &list(&mut both), 0);
            if code != SEC_E_OK { return Err(words(code)) }
            seal.truncate(both[1].cbBuffer as usize);
            Ok(seal)
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: both were made by Windows and are given back once.
        unsafe {
            if let Some(c) = &self.context { DeleteSecurityContext(c); }
            FreeCredentialsHandle(&self.ticket);
        }
    }
}
