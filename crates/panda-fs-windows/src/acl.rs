//! DACL protegida: acesso total apenas ao usuário atual e ao SYSTEM, sem
//! herança de permissões da pasta pai.

use crate::{FsError, wide};
use std::path::Path;
use std::ptr;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// SID do usuário do processo atual, em formato texto (`S-1-5-21-…`).
#[allow(unsafe_code)]
pub fn current_user_sid() -> Result<String, FsError> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: GetCurrentProcess retorna pseudo-handle; `token` é ponteiro válido.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(FsError::last_win32("OpenProcessToken"));
    }
    let _guard = HandleGuard(token);

    let mut needed = 0u32;
    // SAFETY: consulta de tamanho com buffer nulo, conforme a documentação.
    unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(FsError::last_win32("GetTokenInformation(tamanho)"));
    }
    // Buffer alinhado a 8 bytes para conter TOKEN_USER.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buf` tem pelo menos `needed` bytes.
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(FsError::last_win32("GetTokenInformation"));
    }
    // SAFETY: a chamada acima preencheu um TOKEN_USER no início de `buf`.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut sid_str: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` aponta para dentro de `buf`, vivo nesta função.
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_str) } == 0 {
        return Err(FsError::last_win32("ConvertSidToStringSidW"));
    }
    // SAFETY: string alocada pelo sistema, terminada em NUL; liberada com LocalFree.
    let s = unsafe { wide::from_wide_ptr(sid_str) };
    // SAFETY: memória alocada pelo sistema via LocalAlloc.
    unsafe { LocalFree(sid_str as HLOCAL) };
    Ok(s)
}

/// Aplica DACL protegida `D:P(A;OICI;FA;;;<usuário>)(A;OICI;FA;;;SY)` a uma
/// pasta (herdada por arquivos e subpastas, inclusive os já existentes).
#[allow(unsafe_code)]
pub fn restrict_to_current_user(dir: &Path) -> Result<(), FsError> {
    let sid = current_user_sid()?;
    let sddl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)");
    let sddl_w = wide::os_to_wide(std::ffi::OsStr::new(&sddl))?;
    let path_w = wide::path_to_wide(dir)?;

    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl_w` é UTF-16 terminado em NUL; `sd` recebe memória LocalAlloc.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(FsError::last_win32(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW",
        ));
    }
    let _sd_guard = LocalGuard(sd);

    let mut present = 0i32;
    let mut defaulted = 0i32;
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `sd` é um descritor válido; saídas são ponteiros válidos.
    if unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } == 0
        || present == 0
    {
        return Err(FsError::last_win32("GetSecurityDescriptorDacl"));
    }
    // SAFETY: `path_w` termina em NUL; `dacl` pertence a `sd`, vivo até o fim.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "SetNamedSecurityInfoW",
            code: rc,
        });
    }
    Ok(())
}

/// DACL atual do caminho em SDDL (para diagnóstico e testes).
#[allow(unsafe_code)]
pub fn dacl_sddl(path: &Path) -> Result<String, FsError> {
    let path_w = wide::path_to_wide(path)?;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: saídas opcionais nulas; `sd` recebe memória LocalAlloc.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "GetNamedSecurityInfoW",
            code: rc,
        });
    }
    let _sd_guard = LocalGuard(sd);
    let mut out: *mut u16 = ptr::null_mut();
    // SAFETY: `sd` válido; `out` recebe memória LocalAlloc.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut out,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(FsError::last_win32(
            "ConvertSecurityDescriptorToStringSecurityDescriptorW",
        ));
    }
    let _out_guard = LocalGuard(out.cast());
    // SAFETY: string terminada em NUL alocada pelo sistema.
    Ok(unsafe { wide::from_wide_ptr(out) })
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: handle aberto por OpenProcessToken.
        #[allow(unsafe_code)]
        unsafe {
            CloseHandle(self.0)
        };
    }
}

struct LocalGuard(*mut core::ffi::c_void);
impl Drop for LocalGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: memória alocada pelo sistema com LocalAlloc.
            #[allow(unsafe_code)]
            unsafe {
                LocalFree(self.0 as HLOCAL)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION;

    /// Como o Windows escreve este SID dentro de um SDDL. SIDs conhecidos
    /// viram apelidos (ex.: o Administrador local embutido, RID 500, vira
    /// `LA`), então o texto `S-1-5-…` nem sempre aparece literalmente.
    #[allow(unsafe_code)]
    fn sddl_token_for_sid(sid: &str) -> String {
        let src = wide::os_to_wide(std::ffi::OsStr::new(&format!("O:{sid}"))).unwrap();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `src` termina em NUL; `sd` recebe memória LocalAlloc.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                src.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0);
        let _g = LocalGuard(sd);
        let mut out: *mut u16 = ptr::null_mut();
        // SAFETY: `sd` válido; `out` recebe memória LocalAlloc.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION,
                &mut out,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0);
        let _g2 = LocalGuard(out.cast());
        // SAFETY: string terminada em NUL alocada pelo sistema.
        let s = unsafe { wide::from_wide_ptr(out) };
        s.strip_prefix("O:").unwrap().to_owned()
    }

    #[test]
    fn sddl_token_keeps_unknown_sids_and_aliases_well_known() {
        // SID de domínio qualquer fica literal; SIDs conhecidos viram apelido.
        assert_eq!(
            sddl_token_for_sid("S-1-5-21-1-2-3-500"),
            "S-1-5-21-1-2-3-500"
        );
        assert_eq!(sddl_token_for_sid("S-1-5-18"), "SY");
    }

    #[test]
    fn sid_looks_like_a_user_sid() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
    }

    #[test]
    fn restricted_dir_has_only_user_and_system_and_children_inherit() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("filho.txt");
        std::fs::write(&child, b"x").unwrap();

        restrict_to_current_user(dir.path()).unwrap();

        let user = format!(";;;{})", sddl_token_for_sid(&current_user_sid().unwrap()));
        let sddl = dacl_sddl(dir.path()).unwrap();
        assert!(sddl.starts_with("D:P"), "DACL não protegida: {sddl}");
        assert!(sddl.contains(&user), "{sddl}");
        assert!(sddl.contains(";;;SY)"), "{sddl}");
        assert_eq!(sddl.matches("(A;").count(), 2, "ACEs extras: {sddl}");
        for broad in [";;;BU)", ";;;WD)", ";;;AU)", ";;;BA)"] {
            assert!(!sddl.contains(broad), "ACE ampla {broad} em {sddl}");
        }

        // Arquivo pré-existente passa a herdar apenas as duas ACEs.
        let child_sddl = dacl_sddl(&child).unwrap();
        assert_eq!(child_sddl.matches("(A;").count(), 2, "{child_sddl}");
        assert!(child_sddl.contains(&user), "{child_sddl}");
        // E continua acessível ao usuário.
        assert_eq!(std::fs::read(&child).unwrap(), b"x");
    }
}
