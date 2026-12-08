//! Leitura permitida ao dono da pasta (fase Agente).
//!
//! O serviço lê com o direito de backup, que ignora permissões. Sem esta
//! conferência, uma pasta cadastrada pelo usuário levaria para o backup
//! (e para a restauração dele) arquivos que ele mesmo não pode ler — de
//! outro usuário, por exemplo. Cada arquivo e pasta é conferido contra as
//! permissões do **dono da pasta** com `AuthzAccessCheck`, a partir do SID
//! dele (não há token do usuário quando o monitor roda sozinho).
//!
//! Diferenças medidas contra o acesso real (spike da fase Agente):
//! - grupos de logon interativo (INTERACTIVE, LOCAL, CONSOLE LOGON) não
//!   vêm do SID: são acrescentados aqui, como num logon na máquina;
//! - um administrador sem elevação do UAC conta como administrador (ele
//!   poderia elevar; não é fronteira entre usuários).
#![allow(unsafe_code)]

use crate::token::Sid;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{GetLastError, HLOCAL, LUID, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    AUTHZ_ACCESS_REPLY, AUTHZ_ACCESS_REQUEST, AUTHZ_CLIENT_CONTEXT_HANDLE,
    AUTHZ_RESOURCE_MANAGER_HANDLE, AUTHZ_RM_FLAG_NO_AUDIT, AuthzAccessCheck, AuthzAddSidsToContext,
    AuthzFreeContext, AuthzFreeResourceManager, AuthzInitializeContextFromSid,
    AuthzInitializeResourceManager, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, SID_AND_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, READ_CONTROL,
};

/// Atributos de grupo (winnt.h): obrigatório, ligado por padrão, ligado.
const GROUP_ON: u32 = 0x1 | 0x2 | 0x4;

/// Grupos de um logon interativo que o contexto pelo SID não traz.
const INTERACTIVE_SIDS: [&str; 3] = ["S-1-5-4", "S-1-2-0", "S-1-2-1"];

/// Contexto Authz do dono da pasta.
#[derive(Debug)]
pub struct ReadChecker {
    rm: AUTHZ_RESOURCE_MANAGER_HANDLE,
    ctx: AUTHZ_CLIENT_CONTEXT_HANDLE,
}

// SAFETY: os handles só são usados sob o Mutex de OWNER (uma chamada por vez).
unsafe impl Send for ReadChecker {}

impl Drop for ReadChecker {
    fn drop(&mut self) {
        // SAFETY: handles nossos, liberados uma vez.
        unsafe {
            AuthzFreeContext(self.ctx);
            AuthzFreeResourceManager(self.rm);
        }
    }
}

fn os_err(op: &str) -> std::io::Error {
    // SAFETY: sem pré-condições.
    let code = unsafe { GetLastError() };
    std::io::Error::other(format!("{op}: código Win32 {code}"))
}

impl ReadChecker {
    pub fn for_user(user: &Sid) -> std::io::Result<Self> {
        // SAFETY: handle opaco zerado até a chamada preencher.
        let mut rm: AUTHZ_RESOURCE_MANAGER_HANDLE = unsafe { std::mem::zeroed() };
        // SAFETY: sem callbacks; saída válida.
        if unsafe {
            AuthzInitializeResourceManager(
                AUTHZ_RM_FLAG_NO_AUDIT,
                None,
                None,
                None,
                ptr::null(),
                &mut rm,
            )
        } == 0
        {
            return Err(os_err("AuthzInitializeResourceManager"));
        }
        // SAFETY: handle opaco zerado.
        let mut base: AUTHZ_CLIENT_CONTEXT_HANDLE = unsafe { std::mem::zeroed() };
        let luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        // SAFETY: SID válido; resource manager aberto.
        if unsafe {
            AuthzInitializeContextFromSid(
                0,
                user.as_ptr(),
                rm,
                ptr::null(),
                luid,
                ptr::null(),
                &mut base,
            )
        } == 0
        {
            let e = os_err("AuthzInitializeContextFromSid");
            // SAFETY: aberto acima.
            unsafe { AuthzFreeResourceManager(rm) };
            return Err(e);
        }
        let extra: Vec<Sid> = INTERACTIVE_SIDS
            .iter()
            .filter_map(|s| Sid::parse(s).ok())
            .collect();
        let attrs: Vec<SID_AND_ATTRIBUTES> = extra
            .iter()
            .map(|s| SID_AND_ATTRIBUTES {
                Sid: s.as_ptr(),
                Attributes: GROUP_ON,
            })
            .collect();
        // SAFETY: handle opaco zerado.
        let mut ctx: AUTHZ_CLIENT_CONTEXT_HANDLE = unsafe { std::mem::zeroed() };
        // SAFETY: contexto válido; vetor de SIDs vivo durante a chamada.
        let ok = unsafe {
            AuthzAddSidsToContext(
                base,
                attrs.as_ptr(),
                attrs.len() as u32,
                ptr::null(),
                0,
                &mut ctx,
            )
        };
        // SAFETY: o contexto base não é mais necessário.
        unsafe { AuthzFreeContext(base) };
        if ok == 0 {
            let e = os_err("AuthzAddSidsToContext");
            // SAFETY: aberto acima.
            unsafe { AuthzFreeResourceManager(rm) };
            return Err(e);
        }
        Ok(Self { rm, ctx })
    }

    /// O dono pode ler `path` (arquivo, ou listar a pasta)? Lê o descritor
    /// do próprio item (sem seguir link) com o direito de backup.
    pub fn can_read(&self, path: &Path) -> std::io::Result<bool> {
        let f = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL)
            .share_mode(0x7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path);
        let f = match f {
            Ok(f) => f,
            // Sem ler nem as permissões: na dúvida, o dono não lê.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(false),
            Err(e) => return Err(e),
        };
        self.check_handle(&f)
    }

    /// Mesma conferência sobre um arquivo **já aberto** (sem janela entre
    /// conferir e ler: o descritor é o do objeto que será lido).
    pub fn can_read_file(&self, f: &std::fs::File) -> std::io::Result<bool> {
        self.check_handle(f)
    }

    fn check_handle(&self, f: &std::fs::File) -> std::io::Result<bool> {
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: handle aberto com READ_CONTROL; `sd` recebe LocalAlloc.
        let rc = unsafe {
            GetSecurityInfo(
                f.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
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
        struct Free(PSECURITY_DESCRIPTOR);
        impl Drop for Free {
            fn drop(&mut self) {
                // SAFETY: memória do sistema.
                unsafe { LocalFree(self.0 as HLOCAL) };
            }
        }
        let _free = Free(sd);
        let req = AUTHZ_ACCESS_REQUEST {
            DesiredAccess: FILE_GENERIC_READ,
            PrincipalSelfSid: ptr::null_mut(),
            ObjectTypeList: ptr::null_mut(),
            ObjectTypeListLength: 0,
            OptionalArguments: ptr::null_mut(),
        };
        let mut granted = 0u32;
        let mut err = 0u32;
        let mut reply = AUTHZ_ACCESS_REPLY {
            ResultListLength: 1,
            GrantedAccessMask: &mut granted,
            SaclEvaluationResults: ptr::null_mut(),
            Error: &mut err,
        };
        // SAFETY: contexto e descritor válidos; resposta com 1 resultado.
        if unsafe {
            AuthzAccessCheck(
                0,
                self.ctx,
                &req,
                std::mem::zeroed(),
                sd,
                ptr::null(),
                0,
                &mut reply,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(os_err("AuthzAccessCheck"));
        }
        Ok(err == 0)
    }
}

static OWNER: OnceLock<Mutex<ReadChecker>> = OnceLock::new();

/// A partir daqui (uma vez por processo), toda leitura de origem confere o
/// dono da pasta. Só o processo que executa pedidos do serviço chama.
pub fn restrict_reads_to(user: &Sid) -> std::io::Result<()> {
    let c = ReadChecker::for_user(user)?;
    OWNER
        .set(Mutex::new(c))
        .map_err(|_| std::io::Error::other("dono da pasta já definido"))
}

/// O dono da pasta pode ler `path`? Sem dono definido (uso normal da
/// CLI), `true`: valem as permissões do próprio processo.
pub fn owner_may_read(path: &Path) -> std::io::Result<bool> {
    let Some(m) = OWNER.get() else {
        return Ok(true);
    };
    let c = m
        .lock()
        .map_err(|_| std::io::Error::other("conferência de permissão envenenada"))?;
    c.can_read(path)
}

/// Idem, para um arquivo já aberto (o arquivo que será lido).
pub fn owner_may_read_file(f: &std::fs::File) -> std::io::Result<bool> {
    let Some(m) = OWNER.get() else {
        return Ok(true);
    };
    let c = m
        .lock()
        .map_err(|_| std::io::Error::other("conferência de permissão envenenada"))?;
    c.can_read_file(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_reads_own_files_and_not_a_file_only_for_system() {
        let me = crate::token::process_token().unwrap().user().unwrap();
        let c = ReadChecker::for_user(&me).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("meu.txt");
        std::fs::write(&mine, b"x").unwrap();
        assert!(c.can_read(&mine).unwrap());
        assert!(c.can_read(dir.path()).unwrap());
        // O usuário só vê atributos e permissões, não o conteúdo: Authz
        // tem de dizer que ele não lê (o descritor ele consegue ler).
        let only_meta = dir.path().join("so-metadados.txt");
        std::fs::write(&only_meta, b"x").unwrap();
        let sddl = format!("D:P(A;;0x00120080;;;{})(A;;FA;;;SY)", me.to_text());
        if let Err(e) = crate::svc::reset_tree_security(&only_meta, &sddl, None) {
            panic!("{e}")
        }
        assert!(!c.can_read(&only_meta).unwrap());
        // Nem o descritor dá para ler (só SYSTEM, processo sem direito de
        // backup): na dúvida, não lê.
        let sys = dir.path().join("sistema.txt");
        std::fs::write(&sys, b"x").unwrap();
        if let Err(e) = crate::svc::reset_tree_security(&sys, "D:P(A;;FA;;;SY)", None) {
            panic!("{e}")
        }
        assert!(!c.can_read(&sys).unwrap());
    }

    #[test]
    fn without_an_owner_everything_is_left_to_the_process() {
        assert!(owner_may_read(Path::new(r"C:\nao-existe")).unwrap());
    }
}
