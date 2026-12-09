//! Configuração do serviço do Windows que o `windows-service` não cobre
//! (fase Agente): tipo de SID, lista de privilégios, reinício após falha,
//! direito da conta virtual na LSA, PID do serviço e DACL de pastas.
#![allow(unsafe_code)]

use crate::FsError;
use crate::token::Sid;
use std::path::Path;
use std::ptr;
use windows_sys::Win32::Foundation::{GetLastError, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authentication::Identity::{
    LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING, LsaAddAccountRights, LsaClose,
    LsaNtStatusToWinError, LsaOpenPolicy, LsaRemoveAccountRights, POLICY_CREATE_ACCOUNT,
    POLICY_LOOKUP_NAMES,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ProgressInvokeNever, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW, TREE_SEC_INFO_RESET, TreeSetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, LookupAccountNameW,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
    SERVICE_CONFIG_SERVICE_SID_INFO, SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_STATUS,
    SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_RUNNING, SERVICE_SID_INFO,
    SERVICE_SID_TYPE_UNRESTRICTED, SERVICE_START, SERVICE_STATUS_PROCESS,
};

fn last() -> u32 {
    // SAFETY: sem pré-condições.
    unsafe { GetLastError() }
}

fn w(s: &str) -> Result<Vec<u16>, FsError> {
    crate::wide::os_to_wide(std::ffi::OsStr::new(s))
}

/// Privilégios que o serviço mantém (o Windows tira os demais do token):
/// ler para backup, atravessar pastas e agir como o cliente do pipe.
pub const SERVICE_PRIVILEGES: [&str; 3] = [
    "SeBackupPrivilege",
    "SeChangeNotifyPrivilege",
    "SeImpersonatePrivilege",
];

/// Conta virtual do serviço: `NT SERVICE\<nome>`.
pub fn virtual_account(service: &str) -> String {
    format!(r"NT SERVICE\{service}")
}

struct Scm(SC_HANDLE);
impl Drop for Scm {
    fn drop(&mut self) {
        // SAFETY: handle do SCM nosso, fechado uma vez.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn open_service(name: &str, access: u32) -> Result<Option<Scm>, FsError> {
    // SAFETY: máquina local, banco padrão.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return Err(FsError::last_win32("OpenSCManagerW"));
    }
    let scm = Scm(scm);
    let wname = w(name)?;
    // SAFETY: handle do SCM válido; nome terminado em NUL.
    let h = unsafe { OpenServiceW(scm.0, wname.as_ptr(), access) };
    if h.is_null() {
        // ERROR_SERVICE_DOES_NOT_EXIST
        if last() == 1060 {
            return Ok(None);
        }
        return Err(FsError::last_win32("OpenServiceW"));
    }
    Ok(Some(Scm(h)))
}

/// PID do serviço se estiver rodando (`None` se parado ou inexistente).
/// Usado pelo cliente para conferir que o servidor do pipe é o serviço.
pub fn service_pid(name: &str) -> Result<Option<u32>, FsError> {
    let Some(h) = open_service(name, SERVICE_QUERY_STATUS)? else {
        return Ok(None);
    };
    // SAFETY: estrutura simples, zerada.
    let mut ssp: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut need = 0;
    // SAFETY: buffer do tamanho da estrutura.
    if unsafe {
        QueryServiceStatusEx(
            h.0,
            SC_STATUS_PROCESS_INFO,
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut need,
        )
    } == 0
    {
        return Err(FsError::last_win32("QueryServiceStatusEx"));
    }
    Ok((ssp.dwCurrentState == SERVICE_RUNNING && ssp.dwProcessId != 0).then_some(ssp.dwProcessId))
}

/// O serviço está registrado?
pub fn service_exists(name: &str) -> Result<bool, FsError> {
    Ok(open_service(name, SERVICE_QUERY_STATUS)?.is_some())
}

/// Tipo de SID irrestrito (necessário para ACEs com `NT SERVICE\<nome>`),
/// lista fechada de privilégios e reinício automático após falha (5 s,
/// 30 s, 60 s; contagem zerada após um dia sem falhas).
pub fn configure_service(name: &str) -> Result<(), FsError> {
    let h = open_service(name, SERVICE_CHANGE_CONFIG | SERVICE_START)?.ok_or(FsError::Win32 {
        op: "OpenServiceW",
        code: 1060,
    })?;
    let mut sid = SERVICE_SID_INFO {
        dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED,
    };
    // SAFETY: estrutura do tipo pedido.
    if unsafe {
        ChangeServiceConfig2W(
            h.0,
            SERVICE_CONFIG_SERVICE_SID_INFO,
            (&mut sid as *mut SERVICE_SID_INFO).cast(),
        )
    } == 0
    {
        return Err(FsError::last_win32("ChangeServiceConfig2W(SID)"));
    }
    let mut multi: Vec<u16> = SERVICE_PRIVILEGES
        .iter()
        .flat_map(|p| p.encode_utf16().chain(std::iter::once(0)))
        .chain(std::iter::once(0))
        .collect();
    let mut req = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: multi.as_mut_ptr(),
    };
    // SAFETY: lista dupla-terminada em NUL, viva durante a chamada.
    if unsafe {
        ChangeServiceConfig2W(
            h.0,
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            (&mut req as *mut SERVICE_REQUIRED_PRIVILEGES_INFOW).cast(),
        )
    } == 0
    {
        return Err(FsError::last_win32("ChangeServiceConfig2W(privilégios)"));
    }
    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 30_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 60_000,
        },
    ];
    let mut fa = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: ptr::null_mut(),
        lpCommand: ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    // SAFETY: estrutura completa; vetor vivo durante a chamada.
    if unsafe {
        ChangeServiceConfig2W(
            h.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            (&mut fa as *mut SERVICE_FAILURE_ACTIONSW).cast(),
        )
    } == 0
    {
        return Err(FsError::last_win32("ChangeServiceConfig2W(falhas)"));
    }
    Ok(())
}

/// SID de uma conta pelo nome (ex.: `NT SERVICE\PandaBackup`).
pub fn lookup_account(name: &str) -> Result<Sid, FsError> {
    let wn = w(name)?;
    let mut sid = vec![0u8; 256];
    let mut cb = sid.len() as u32;
    let mut dom = vec![0u16; 256];
    let mut cd = dom.len() as u32;
    let mut use_ = 0;
    // SAFETY: buffers com os tamanhos informados.
    if unsafe {
        LookupAccountNameW(
            ptr::null(),
            wn.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut cb,
            dom.as_mut_ptr(),
            &mut cd,
            &mut use_,
        )
    } == 0
    {
        return Err(FsError::last_win32("LookupAccountNameW"));
    }
    // Em caso de sucesso `cb` não diz quantos bytes foram usados.
    Sid::from_buffer_start(&sid)
}

fn lsa_open() -> Result<LSA_HANDLE, FsError> {
    // SAFETY: estrutura reservada, zerada como a documentação pede.
    let attrs: LSA_OBJECT_ATTRIBUTES = unsafe { std::mem::zeroed() };
    // SAFETY: LSA_HANDLE é um handle opaco; zerado até a chamada preencher.
    let mut pol: LSA_HANDLE = unsafe { std::mem::zeroed() };
    // SAFETY: sistema local; saída válida.
    let st = unsafe {
        LsaOpenPolicy(
            ptr::null(),
            &attrs,
            (POLICY_CREATE_ACCOUNT | POLICY_LOOKUP_NAMES) as u32,
            &mut pol,
        )
    };
    if st != 0 {
        return Err(FsError::Win32 {
            op: "LsaOpenPolicy",
            // SAFETY: conversão de NTSTATUS, sem pré-condições.
            code: unsafe { LsaNtStatusToWinError(st) },
        });
    }
    Ok(pol)
}

/// Concede um direito (ex.: `SeBackupPrivilege`) a uma conta.
pub fn grant_right(account: &Sid, right: &str) -> Result<(), FsError> {
    let pol = lsa_open()?;
    let mut name = w(right)?;
    let us = LSA_UNICODE_STRING {
        Length: ((name.len() - 1) * 2) as u16,
        MaximumLength: (name.len() * 2) as u16,
        Buffer: name.as_mut_ptr(),
    };
    // SAFETY: política aberta; SID válido; uma string viva.
    let st = unsafe { LsaAddAccountRights(pol, account.as_ptr(), &us, 1) };
    // SAFETY: política aberta por nós.
    unsafe { LsaClose(pol) };
    if st != 0 {
        return Err(FsError::Win32 {
            op: "LsaAddAccountRights",
            // SAFETY: conversão de NTSTATUS.
            code: unsafe { LsaNtStatusToWinError(st) },
        });
    }
    Ok(())
}

/// Tira todos os direitos dados à conta (desinstalação).
pub fn revoke_all_rights(account: &Sid) -> Result<(), FsError> {
    let pol = lsa_open()?;
    // SAFETY: política aberta; SID válido; "todos os direitos".
    let st = unsafe { LsaRemoveAccountRights(pol, account.as_ptr(), true, ptr::null(), 0) };
    // SAFETY: política aberta por nós.
    unsafe { LsaClose(pol) };
    // STATUS_OBJECT_NAME_NOT_FOUND: a conta não tinha direitos.
    if st != 0 && st != 0xC000_0034_u32 as i32 {
        return Err(FsError::Win32 {
            op: "LsaRemoveAccountRights",
            // SAFETY: conversão de NTSTATUS.
            code: unsafe { LsaNtStatusToWinError(st) },
        });
    }
    Ok(())
}

/// Aplica `sddl` (DACL protegida) a uma pasta e **a tudo dentro dela**
/// (substitui as permissões dos arquivos pelas herdadas), e o dono, se
/// dado. Usado na adoção do repositório pelo serviço e na devolução.
/// Exige administrador (direito de restaurar/tomar posse ligados).
pub fn reset_tree_security(dir: &Path, sddl: &str, owner: Option<&Sid>) -> Result<(), FsError> {
    let wsddl = w(sddl)?;
    let path = crate::wide::path_to_wide(dir)?;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: texto terminado em NUL; `sd` recebe LocalAlloc.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wsddl.as_ptr(),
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
    struct Free(PSECURITY_DESCRIPTOR);
    impl Drop for Free {
        fn drop(&mut self) {
            // SAFETY: memória do sistema.
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }
    let _free = Free(sd);
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: descritor válido.
    if unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } == 0
        || present == 0
    {
        return Err(FsError::last_win32("GetSecurityDescriptorDacl"));
    }
    let mut info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    let owner_ptr = match owner {
        Some(o) => {
            info |= OWNER_SECURITY_INFORMATION;
            o.as_ptr()
        }
        None => ptr::null_mut(),
    };
    // SAFETY: caminho terminado em NUL; DACL e dono vivos até o fim.
    let rc = unsafe {
        TreeSetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            info,
            owner_ptr,
            ptr::null_mut(),
            dacl,
            ptr::null(),
            TREE_SEC_INFO_RESET,
            None,
            ProgressInvokeNever,
            ptr::null(),
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "TreeSetNamedSecurityInfoW",
            code: rc,
        });
    }
    // O próprio topo, explicitamente (alguns sistemas de arquivos só
    // aplicam a proteção no SetNamedSecurityInfo).
    // SAFETY: idem.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            info,
            owner_ptr,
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

/// SID dentro de um SDDL (a forma `S-1-…` é aceita literalmente).
pub fn sddl_sid(sid: &Sid) -> String {
    sid.to_text()
}

/// DACL dos dados do serviço: SYSTEM, Administradores e a conta do
/// serviço; mais ninguém (nem "Usuários", que a ProgramData daria por
/// herança).
pub fn service_data_sddl(service_sid: &Sid) -> String {
    format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{})",
        sddl_sid(service_sid)
    )
}

/// Chave do Windows com os programas abertos no login de **todos** os
/// usuários (só administradores gravam).
const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";

/// Abre `command` no login de todos os usuários (valor `value` em
/// `HKLM\...\Run`; exige administrador). Usado pelo ícone da bandeja
/// (Agente B).
pub fn set_run_at_login(value: &str, command: &str) -> Result<(), FsError> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, REG_SZ, RegSetKeyValueW};
    let key = w(RUN_KEY)?;
    let name = w(value)?;
    let data = w(command)?;
    let bytes = u32::try_from(data.len() * 2).map_err(|_| FsError::InvalidPath("comando longo"))?;
    // SAFETY: textos terminados em NUL, vivos durante a chamada; o tamanho
    // inclui o NUL final, como REG_SZ pede.
    let rc = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            bytes,
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "RegSetKeyValueW",
            code: rc,
        });
    }
    Ok(())
}

/// Tira `value` dos programas abertos no login. `Ok(false)` se não havia.
pub fn remove_run_at_login(value: &str) -> Result<bool, FsError> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RegDeleteKeyValueW};
    let key = w(RUN_KEY)?;
    let name = w(value)?;
    // SAFETY: textos terminados em NUL, vivos durante a chamada.
    let rc = unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr()) };
    match rc {
        0 => Ok(true),
        2 => Ok(false),
        code => Err(FsError::Win32 {
            op: "RegDeleteKeyValueW",
            code,
        }),
    }
}

/// O comando registrado em `value` para abrir no login (`None` se não há).
pub fn run_at_login(value: &str) -> Result<Option<String>, FsError> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = w(RUN_KEY)?;
    let name = w(value)?;
    let mut buf = vec![0u16; 2048];
    let mut len = u32::try_from(buf.len() * 2).unwrap_or(u32::MAX);
    // SAFETY: buffer de `len` bytes; textos terminados em NUL.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    match rc {
        0 => {
            let n = (len as usize / 2).min(buf.len());
            let text = String::from_utf16_lossy(&buf[..n]);
            Ok(Some(text.trim_end_matches(char::from(0)).to_owned()))
        }
        2 => Ok(None),
        code => Err(FsError::Win32 {
            op: "RegGetValueW",
            code,
        }),
    }
}

// ---- Cópia de sombra pelo serviço (Agente B2) ----

/// SID do grupo local "Operadores de Backup" (nome muda com o idioma).
pub const BACKUP_OPERATORS_SID: &str = "S-1-5-32-551";

/// Nome local de um grupo pelo SID (o Windows traduz os nomes).
fn group_name(sid: &Sid) -> Result<Vec<u16>, FsError> {
    use windows_sys::Win32::Security::LookupAccountSidW;
    let mut name = vec![0u16; 256];
    let mut cn = name.len() as u32;
    let mut dom = vec![0u16; 256];
    let mut cd = dom.len() as u32;
    let mut use_ = 0;
    // SAFETY: SID válido; buffers com os tamanhos informados.
    if unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid.as_ptr(),
            name.as_mut_ptr(),
            &mut cn,
            dom.as_mut_ptr(),
            &mut cd,
            &mut use_,
        )
    } == 0
    {
        return Err(FsError::last_win32("LookupAccountSidW"));
    }
    name.truncate(cn as usize);
    name.push(0);
    Ok(name)
}

/// Põe (`true`) ou tira (`false`) a conta do grupo Operadores de Backup.
/// Devolve se mudou algo (já estava como pedido: `false`).
///
/// Só para a conta virtual do serviço: com a lista de privilégios fixa do
/// serviço, o grupo não traz o direito de restaurar (medido no spike B2);
/// o que ele dá é a permissão de pedir cópias de sombra ao VSS.
pub fn set_backup_operator(account: &Sid, member: bool) -> Result<bool, FsError> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        LOCALGROUP_MEMBERS_INFO_0, NetLocalGroupAddMembers, NetLocalGroupDelMembers,
    };
    const ERROR_MEMBER_NOT_IN_ALIAS: u32 = 1377;
    const ERROR_MEMBER_IN_ALIAS: u32 = 1378;
    let group = group_name(&Sid::parse(BACKUP_OPERATORS_SID)?)?;
    let info = LOCALGROUP_MEMBERS_INFO_0 {
        lgrmi0_sid: account.as_ptr(),
    };
    // SAFETY: nome do grupo terminado em NUL; um elemento nível 0 com SID
    // válido enquanto `account` vive.
    let rc = unsafe {
        if member {
            NetLocalGroupAddMembers(ptr::null(), group.as_ptr(), 0, (&raw const info).cast(), 1)
        } else {
            NetLocalGroupDelMembers(ptr::null(), group.as_ptr(), 0, (&raw const info).cast(), 1)
        }
    };
    match rc {
        0 => Ok(true),
        ERROR_MEMBER_IN_ALIAS if member => Ok(false),
        ERROR_MEMBER_NOT_IN_ALIAS if !member => Ok(false),
        code => Err(FsError::Win32 {
            op: if member {
                "NetLocalGroupAddMembers"
            } else {
                "NetLocalGroupDelMembers"
            },
            code,
        }),
    }
}

/// A conta está no grupo Operadores de Backup (membro direto)?
pub fn is_backup_operator(account: &Sid) -> Result<bool, FsError> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        LOCALGROUP_MEMBERS_INFO_0, MAX_PREFERRED_LENGTH, NetApiBufferFree, NetLocalGroupGetMembers,
    };
    let group = group_name(&Sid::parse(BACKUP_OPERATORS_SID)?)?;
    let mut buf: *mut u8 = ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    // SAFETY: nome terminado em NUL; o Windows aloca `buf` (liberado abaixo).
    let rc = unsafe {
        NetLocalGroupGetMembers(
            ptr::null(),
            group.as_ptr(),
            0,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "NetLocalGroupGetMembers",
            code: rc,
        });
    }
    let mut found = false;
    if !buf.is_null() {
        // SAFETY: `read` elementos nível 0 devolvidos pelo Windows.
        let items = unsafe {
            std::slice::from_raw_parts(buf.cast::<LOCALGROUP_MEMBERS_INFO_0>(), read as usize)
        };
        for it in items {
            // SAFETY: SID válido dentro do buffer.
            if let Ok(s) = unsafe { Sid::copy_from(it.lgrmi0_sid) } {
                found |= s.bytes() == account.bytes();
            }
        }
        // SAFETY: buffer alocado pelo Windows, liberado uma vez.
        unsafe { NetApiBufferFree(buf.cast()) };
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_up_the_current_user_by_name_gives_the_token_sid() {
        let name = format!(
            r"{}\{}",
            std::env::var("USERDOMAIN").unwrap(),
            std::env::var("USERNAME").unwrap()
        );
        let me = crate::token::process_token().unwrap().user().unwrap();
        assert_eq!(lookup_account(&name).unwrap(), me);
        assert!(lookup_account(r"conta-que-nao-existe-panda\ninguem").is_err());
    }
}
