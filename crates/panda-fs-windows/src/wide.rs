use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Acima deste tamanho o caminho vai para a API Win32 com o prefixo de
/// caminho longo, como a própria biblioteca padrão faz.
const LONG_PATH_UNITS: usize = 240;

/// `\\?\`
const VERBATIM: [u16; 4] = [0x5C, 0x5C, 0x3F, 0x5C];

/// Converte um caminho para UTF-16 terminado em NUL. Recusa NUL interno.
/// Caminhos longos são normalizados (`std::path::absolute`) e recebem o
/// prefixo `\\?\` (ou `\\?\UNC\`), sem o qual a API Win32 recusa mais de
/// 260 caracteres.
pub(crate) fn path_to_wide(path: &Path) -> Result<Vec<u16>, crate::FsError> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.len() < LONG_PATH_UNITS || units.starts_with(&VERBATIM) {
        return os_to_wide(path.as_os_str());
    }
    let abs = std::path::absolute(path).map_err(|e| crate::FsError::io("normalizar caminho", e))?;
    let abs: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let mut out: Vec<u16> = if abs.starts_with(&VERBATIM) {
        abs
    } else if abs.starts_with(&[0x5C, 0x5C]) {
        // \\servidor\pasta → \\?\UNC\servidor\pasta
        let mut v: Vec<u16> = r"\\?\UNC".encode_utf16().collect();
        v.extend_from_slice(&abs[1..]);
        v
    } else {
        let mut v = VERBATIM.to_vec();
        v.extend_from_slice(&abs);
        v
    };
    if out.contains(&0) {
        return Err(crate::FsError::InvalidPath("contém caractere NUL"));
    }
    out.push(0);
    Ok(out)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn text(v: &[u16]) -> String {
        String::from_utf16_lossy(&v[..v.len() - 1])
    }

    #[test]
    fn short_paths_are_unchanged_and_long_ones_get_the_prefix() {
        assert_eq!(
            text(&path_to_wide(Path::new(r"C:\a\b")).unwrap()),
            r"C:\a\b"
        );
        let long = format!(r"C:\x\{}\..\y\{}", "a".repeat(200), "b".repeat(100));
        let got = text(&path_to_wide(Path::new(&long)).unwrap());
        assert_eq!(got, format!(r"\\?\C:\x\y\{}", "b".repeat(100)));
        let unc = format!(r"\\srv\share\{}", "c".repeat(250));
        let got = text(&path_to_wide(Path::new(&unc)).unwrap());
        assert_eq!(got, format!(r"\\?\UNC\srv\share\{}", "c".repeat(250)));
        let verbatim = format!(r"\\?\C:\{}", "d".repeat(250));
        assert_eq!(text(&path_to_wide(Path::new(&verbatim)).unwrap()), verbatim);
    }
}
