//! Windows DPAPI secret protection for profile encryption keys.

use crate::PlatformError;
use windows::Win32::Foundation::LocalFree;
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};

fn as_blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 }
}

fn copy_and_free(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() || blob.cbData == 0 {
        return Vec::new();
    }
    let out = unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(windows::Win32::Foundation::HLOCAL(blob.pbData as *mut _));
    }
    out
}

/// Protects `plain` with DPAPI (current-user scope).
pub fn protect(plain: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let input = as_blob(plain);
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&input, None, None, None, None, 0, &mut output)
            .map_err(|e| PlatformError::Os(format!("DPAPI CryptProtectData failed: {e}")))?;
    }
    Ok(copy_and_free(output))
}

/// Unprotects a DPAPI blob created by [`protect`] (current-user scope).
pub fn unprotect(protected: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let input = as_blob(protected);
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&input, None, None, None, None, 0, &mut output)
            .map_err(|e| PlatformError::Os(format!("DPAPI CryptUnprotectData failed: {e}")))?;
    }
    Ok(copy_and_free(output))
}
