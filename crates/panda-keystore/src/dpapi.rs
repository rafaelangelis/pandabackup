//! Wrapper mínimo de `CryptProtectData`/`CryptUnprotectData` (escopo do
//! usuário atual, sem interface gráfica).
#![allow(unsafe_code)]

use crate::KeyStoreError;
use std::ptr;
use windows_sys::Win32::Foundation::{GetLastError, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use zeroize::{Zeroize, Zeroizing};

fn blob(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB, KeyStoreError> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len())
            .map_err(|_| KeyStoreError::Corrupt("dados grandes demais"))?,
        pbData: data.as_ptr().cast_mut(),
    })
}

pub(crate) fn protect(
    plain: &[u8],
    entropy: &[u8],
    description: &str,
) -> Result<Vec<u8>, KeyStoreError> {
    let input = blob(plain)?;
    let ent = blob(entropy)?;
    let desc: Vec<u16> = description
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: blobs apontam para buffers vivos durante a chamada; a API só os lê.
    let ok = unsafe {
        CryptProtectData(
            &input,
            desc.as_ptr(),
            &ent,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        // SAFETY: sem pré-condições.
        return Err(KeyStoreError::DpapiProtect(unsafe { GetLastError() }));
    }
    // SAFETY: em sucesso, `out` descreve um buffer LocalAlloc de cbData bytes.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: buffer alocado pelo sistema.
    unsafe { LocalFree(out.pbData as HLOCAL) };
    Ok(v)
}

pub(crate) fn unprotect(
    protected: &[u8],
    entropy: &[u8],
) -> Result<Zeroizing<Vec<u8>>, KeyStoreError> {
    let input = blob(protected)?;
    let ent = blob(entropy)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: blobs apontam para buffers vivos durante a chamada.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &ent,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        // SAFETY: sem pré-condições.
        return Err(KeyStoreError::DpapiUnprotect(unsafe { GetLastError() }));
    }
    // SAFETY: em sucesso, `out` descreve um buffer LocalAlloc de cbData bytes,
    // que é nosso até o LocalFree.
    let slice = unsafe { std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize) };
    let v = Zeroizing::new(slice.to_vec());
    // Zera a cópia do sistema antes de devolvê-la ao heap.
    slice.zeroize();
    // SAFETY: buffer alocado pelo sistema.
    unsafe { LocalFree(out.pbData as HLOCAL) };
    Ok(v)
}
