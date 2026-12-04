use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Converte um caminho para UTF-16 terminado em NUL. Recusa NUL interno.
pub(crate) fn path_to_wide(path: &Path) -> Result<Vec<u16>, crate::FsError> {
    os_to_wide(path.as_os_str())
}

pub(crate) fn os_to_wide(s: &OsStr) -> Result<Vec<u16>, crate::FsError> {
    let mut v: Vec<u16> = s.encode_wide().collect();
    if v.contains(&0) {
        return Err(crate::FsError::InvalidPath("contém caractere NUL"));
    }
    v.push(0);
    Ok(v)
}

/// Lê uma string UTF-16 terminada em NUL.
///
/// # Safety
/// `ptr` deve apontar para uma string UTF-16 válida terminada em NUL.
#[allow(unsafe_code)]
pub(crate) unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    let mut len = 0usize;
    // SAFETY: o chamador garante terminação em NUL.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}
