//! Metadados do NTFS preservados a partir do manifest v4 (R24, ADR-032):
//! data de mudança (ChangeTime), número de nomes do arquivo (hard links),
//! permissões (dono, grupo e DACL em SDDL; a SACL fica de fora) e fluxos
//! alternativos de dados (ADS, ex.: a marca "baixado da internet").
//!
//! Na restauração: criar um fluxo, criar um hard link e aplicar as
//! permissões explícitas (as herdadas vêm do destino).

use crate::{FsError, wide};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use windows_sys::Win32::Foundation::{
    ERROR_HANDLE_EOF, ERROR_MORE_DATA, GetLastError, HANDLE, HLOCAL, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_REVISION_DS, ACL_SIZE_INFORMATION, AclSizeInformation, AddAce,
    DACL_SECURITY_INFORMATION, EqualSid, GROUP_SECURITY_INFORMATION, GetAce, GetAclInformation,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    INHERITED_ACE, InitializeAcl, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateHardLinkW, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileBasicInfo, FileStandardInfo, FileStreamInfo,
    GetFileInformationByHandleEx, READ_CONTROL,
};

/// Teto de fluxos alternativos por arquivo ou pasta (o formato recusa
/// mais; o que passar disso vira metadado faltando, nunca some calado).
pub const MAX_STREAMS: usize = 256;

/// Datas e contagem de nomes lidas do próprio item aberto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NtfsInfo {
    /// FILETIME da última mudança do registro (conteúdo, permissões,
    /// atributos, fluxos, nomes). Muda quando a data de modificação não muda
    /// (ex.: trocar uma permissão).
    pub change_time: u64,
    /// Quantos nomes (hard links) o arquivo tem no volume.
    pub links: u32,
}

/// Abre um arquivo ou pasta só para ler metadados e permissões, sem
/// seguir links e sem conflitar com quem o tem aberto. Com o direito de
/// backup (serviço), lê também onde a conta do serviço não está na DACL.
pub fn open_for_metadata(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn raw(file: &std::fs::File) -> HANDLE {
    file.as_raw_handle()
}

/// Data de mudança e número de nomes do item aberto.
#[allow(unsafe_code)]
pub fn info(file: &std::fs::File) -> std::io::Result<NtfsInfo> {
    // SAFETY: estruturas de inteiros; zeradas são válidas.
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: handle válido enquanto `file` vive; buffer = estrutura pedida.
    if unsafe {
        GetFileInformationByHandleEx(
            raw(file),
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: idem.
    let mut standard: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: idem.
    if unsafe {
        GetFileInformationByHandleEx(
            raw(file),
            FileStandardInfo,
            (&raw mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(NtfsInfo {
        change_time: u64::try_from(basic.ChangeTime).unwrap_or(0),
        links: standard.NumberOfLinks,
    })
}

/// Dono, grupo e DACL do item aberto, em SDDL. A SACL (auditoria) não é
/// lida: exige outro privilégio e é política da máquina.
#[allow(unsafe_code)]
pub fn security_sddl(file: &std::fs::File) -> std::io::Result<String> {
    let what = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: handle válido; saídas opcionais nulas; `sd` recebe LocalAlloc.
    let rc = unsafe {
        GetSecurityInfo(
            raw(file),
            SE_FILE_OBJECT,
            what,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc as i32));
    }
    let _sd = LocalGuard(sd);
    let mut out: *mut u16 = ptr::null_mut();
    // SAFETY: `sd` válido; `out` recebe LocalAlloc.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            what,
            &mut out,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    let _out = LocalGuard(out.cast());
    // SAFETY: string terminada em NUL alocada pelo sistema.
    Ok(unsafe { wide::from_wide_ptr(out) })
}

/// Fluxo alternativo de dados encontrado num item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    /// Nome sem os `:` e sem o tipo (`Zone.Identifier`).
    pub name: Vec<u16>,
    pub size: u64,
}

/// Fluxos de dados e tipos de fluxo que não são de dados (não guardados:
/// o chamador registra o metadado faltando).
pub type Streams = (Vec<StreamInfo>, Vec<String>);

/// Fluxos alternativos de dados do item aberto (o conteúdo principal,
/// `::$DATA`, fica de fora). Devolve também os tipos de fluxo que não são
/// de dados, que não são guardados.
#[allow(unsafe_code)]
pub fn streams(file: &std::fs::File) -> std::io::Result<Streams> {
    let mut buf: Vec<u64> = vec![0; 1024];
    loop {
        let bytes = buf.len() * 8;
        // SAFETY: buffer alinhado a 8 bytes com `bytes` bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                raw(file),
                FileStreamInfo,
                buf.as_mut_ptr().cast(),
                u32::try_from(bytes).unwrap_or(u32::MAX),
            )
        };
        if ok != 0 {
            break;
        }
        // SAFETY: lê o último erro da thread.
        match unsafe { GetLastError() } {
            // Nenhum fluxo (pastas sem fluxos nomeados).
            ERROR_HANDLE_EOF => return Ok((Vec::new(), Vec::new())),
            ERROR_MORE_DATA if bytes < 64 * 1024 * 1024 => buf.resize(buf.len() * 4, 0),
            _ => return Err(std::io::Error::last_os_error()),
        }
    }
    let base = buf.as_ptr().cast::<u8>();
    let total = buf.len() * 8;
    let mut out = Vec::new();
    let mut other = Vec::new();
    let mut off = 0usize;
    loop {
        // Cabeçalho fixo: NextEntryOffset(4) StreamNameLength(4) StreamSize(8)
        // StreamAllocationSize(8), nome a partir do byte 24.
        if off + 24 > total {
            break;
        }
        // SAFETY: `off + 24 <= total`; leituras sem alinhamento.
        let (next, name_len, size) = unsafe {
            (
                ptr::read_unaligned(base.add(off).cast::<u32>()) as usize,
                ptr::read_unaligned(base.add(off + 4).cast::<u32>()) as usize,
                ptr::read_unaligned(base.add(off + 8).cast::<i64>()),
            )
        };
        if off + 24 + name_len > total || name_len % 2 != 0 {
            return Err(std::io::Error::other("lista de fluxos inválida"));
        }
        let units: Vec<u16> = (0..name_len / 2)
            // SAFETY: dentro do buffer (conferido acima).
            .map(|i| unsafe { ptr::read_unaligned(base.add(off + 24 + i * 2).cast::<u16>()) })
            .collect();
        // Forma ":nome:$TIPO"; o principal é "::$DATA".
        if let Some(rest) = units.strip_prefix(&[u16::from(b':')]) {
            let split = rest.iter().rposition(|&u| u == u16::from(b':'));
            if let Some(p) = split {
                let (name, kind) = (&rest[..p], &rest[p + 1..]);
                let is_data = kind == "$DATA".encode_utf16().collect::<Vec<_>>().as_slice();
                if !name.is_empty() {
                    if is_data {
                        out.push(StreamInfo {
                            name: name.to_vec(),
                            size: u64::try_from(size).unwrap_or(0),
                        });
                    } else {
                        other.push(String::from_utf16_lossy(kind));
                    }
                }
            }
        }
        if next == 0 {
            break;
        }
        off += next;
    }
    Ok((out, other))
}

/// Caminho de um fluxo: `arquivo:nome`.
pub fn stream_path(path: &Path, name: &[u16]) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":");
    s.push(OsString::from_wide(name));
    PathBuf::from(s)
}

/// Cria `new` como outro nome do arquivo `existing` (mesmo volume).
#[allow(unsafe_code)]
pub fn create_hard_link(new: &Path, existing: &Path) -> Result<(), FsError> {
    let n = wide::path_to_wide(new)?;
    let e = wide::path_to_wide(existing)?;
    // SAFETY: as duas strings terminam em NUL; sem atributos de segurança.
    if unsafe { CreateHardLinkW(n.as_ptr(), e.as_ptr(), ptr::null()) } == 0 {
        return Err(FsError::last_win32("CreateHardLinkW"));
    }
    Ok(())
}

/// O que foi aplicado das permissões gravadas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityApplied {
    /// DACL explícita e dono.
    Full,
    /// DACL explícita; o dono não pôde ser trocado (o Windows só deixa com
    /// o direito de restaurar) e ficou o de quem restaurou.
    OwnerKept,
    /// O backup tem DACL nula ("todos podem tudo"): não aplicada, para não
    /// abrir o arquivo a qualquer um.
    NullDaclSkipped,
}

/// Aplica as permissões gravadas (SDDL) a um item restaurado: só as
/// entradas **explícitas** da DACL (as herdadas vêm da pasta de destino),
/// com a mesma proteção contra herança, e o dono quando possível. O grupo
/// não é aplicado.
#[allow(unsafe_code)]
pub fn apply_security(path: &Path, sddl: &str) -> Result<SecurityApplied, FsError> {
    let sddl_w = wide::os_to_wide(std::ffi::OsStr::new(sddl))?;
    let path_w = wide::path_to_wide(path)?;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl_w` termina em NUL; `sd` recebe LocalAlloc.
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
    let _sd = LocalGuard(sd);
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: `sd` válido; saídas são ponteiros válidos.
    if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
        return Err(FsError::last_win32("GetSecurityDescriptorControl"));
    }
    let (mut present, mut defaulted) = (0i32, 0i32);
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: idem.
    if unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } == 0 {
        return Err(FsError::last_win32("GetSecurityDescriptorDacl"));
    }
    let mut owner: PSID = ptr::null_mut();
    let mut owner_defaulted = 0i32;
    // SAFETY: idem.
    if unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut owner_defaulted) } == 0 {
        return Err(FsError::last_win32("GetSecurityDescriptorOwner"));
    }
    // Dono igual ao que o item já tem: nada a trocar (trocar pede um direito
    // que nem o dono atual tem).
    let owner = if !owner.is_null() && same_owner(&path_w, owner)? {
        ptr::null_mut()
    } else {
        owner
    };
    let owner_wanted = !owner.is_null();
    if present == 0 {
        // Sem DACL gravada: só o dono, se houver.
        return apply(&path_w, owner, None, 0).map(|o| {
            if o || !owner_wanted {
                SecurityApplied::Full
            } else {
                SecurityApplied::OwnerKept
            }
        });
    }
    if dacl.is_null() {
        return Ok(SecurityApplied::NullDaclSkipped);
    }
    let explicit = explicit_aces(dacl)?;
    let protection = if control & SE_DACL_PROTECTED != 0 {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    let owner_set = apply(
        &path_w,
        owner,
        Some(explicit.as_ptr().cast_mut().cast()),
        protection,
    )?;
    Ok(if owner_set || !owner_wanted {
        SecurityApplied::Full
    } else {
        SecurityApplied::OwnerKept
    })
}

/// O item já tem este dono?
#[allow(unsafe_code)]
fn same_owner(path_w: &[u16], wanted: PSID) -> Result<bool, FsError> {
    let mut current: PSID = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `path_w` termina em NUL; `current` aponta para dentro de `sd`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut current,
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
    let _sd = LocalGuard(sd);
    // SAFETY: os dois SIDs são válidos (descritores vivos).
    Ok(!current.is_null() && unsafe { EqualSid(current, wanted) } != 0)
}

/// Aplica DACL (se houver) e tenta o dono; sem permissão para o dono,
/// aplica só a DACL. Devolve se o dono foi aplicado.
#[allow(unsafe_code)]
fn apply(
    path_w: &[u16],
    owner: PSID,
    dacl: Option<*mut ACL>,
    protection: u32,
) -> Result<bool, FsError> {
    let dacl_flags = if dacl.is_some() {
        DACL_SECURITY_INFORMATION | protection
    } else {
        0
    };
    let dacl_ptr = dacl.unwrap_or(ptr::null_mut());
    if !owner.is_null() {
        // SAFETY: `path_w` termina em NUL; `owner` e `dacl_ptr` pertencem a
        // descritores vivos durante a chamada.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                path_w.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | dacl_flags,
                owner,
                ptr::null_mut(),
                dacl_ptr,
                ptr::null(),
            )
        };
        match rc {
            0 => return Ok(true),
            // Dono inválido aqui, sem o privilégio ou acesso negado ao dono:
            // segue só com a DACL.
            1307 | 1314 | 5 => {}
            code => {
                return Err(FsError::Win32 {
                    op: "SetNamedSecurityInfoW",
                    code,
                });
            }
        }
    }
    if dacl_flags == 0 {
        return Ok(false);
    }
    // SAFETY: idem, sem o dono.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            dacl_flags,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl_ptr,
            ptr::null(),
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "SetNamedSecurityInfoW",
            code: rc,
        });
    }
    Ok(false)
}

/// Cópia da DACL só com as entradas explícitas (sem `INHERITED_ACE`).
/// Devolve o buffer (alinhado) que contém a ACL nova.
#[allow(unsafe_code)]
fn explicit_aces(dacl: *mut ACL) -> Result<Vec<u64>, FsError> {
    // SAFETY: estrutura de inteiros.
    let mut size: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `dacl` válida (do descritor vivo); buffer = a estrutura pedida.
    if unsafe {
        GetAclInformation(
            dacl,
            (&raw mut size).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(FsError::last_win32("GetAclInformation"));
    }
    let bytes = (size.AclBytesInUse as usize).max(size_of::<ACL>());
    let mut buf = vec![0u64; bytes.div_ceil(8)];
    let new_acl = buf.as_mut_ptr().cast::<ACL>();
    // SAFETY: buffer com `bytes` bytes, alinhado.
    if unsafe {
        InitializeAcl(
            new_acl,
            u32::try_from(bytes).unwrap_or(u32::MAX),
            ACL_REVISION_DS,
        )
    } == 0
    {
        return Err(FsError::last_win32("InitializeAcl"));
    }
    for i in 0..size.AceCount {
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: índice dentro da contagem.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
            return Err(FsError::last_win32("GetAce"));
        }
        // SAFETY: toda ACE começa com ACE_HEADER.
        let header = unsafe { ptr::read_unaligned(ace.cast::<ACE_HEADER>()) };
        if u32::from(header.AceFlags) & INHERITED_ACE != 0 {
            continue;
        }
        // SAFETY: copia a ACE inteira (AceSize bytes) para o fim da ACL nova.
        if unsafe {
            AddAce(
                new_acl,
                ACL_REVISION_DS,
                u32::MAX,
                ace,
                u32::from(header.AceSize),
            )
        } == 0
        {
            return Err(FsError::last_win32("AddAce"));
        }
    }
    Ok(buf)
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
mod tests;
