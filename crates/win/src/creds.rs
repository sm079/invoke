//! Secrets in Windows Credential Manager, stored as generic credentials
//! named `invoke/<name>`.

use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PWSTR};

fn target(name: &str) -> String {
    format!("invoke/{name}")
}

pub fn read(name: &str) -> Result<String, String> {
    unsafe {
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(&HSTRING::from(target(name)), CRED_TYPE_GENERIC, None, &mut cred)
            .map_err(|_| format!("No secret called “{name}”. Add it with: invoke secret set {name}"))?;
        let c = &*cred;
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let value = if bytes.len() % 2 == 0 && !bytes.is_empty() {
            let words: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
            String::from_utf16(&words).unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned())
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        };
        CredFree(cred as *const _);
        Ok(value)
    }
}

pub fn write(name: &str, value: &str) -> Result<(), String> {
    let mut target_w: Vec<u16> = crate::wide(&target(name));
    let mut user: Vec<u16> = crate::wide("invoke");
    let blob: Vec<u8> = value.encode_utf16().flat_map(|w| w.to_le_bytes()).collect();
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_ptr() as *mut u8,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    unsafe { CredWriteW(&cred, 0) }.map_err(|e| e.message())
}

pub fn delete(name: &str) -> Result<(), String> {
    unsafe { CredDeleteW(&HSTRING::from(target(name)), CRED_TYPE_GENERIC, None) }.map_err(|e| e.message())
}
