//! Tokens de segurança do Windows (fase Agente): SID, membro de
//! Administradores, privilégios e personificação.
//!
//! O serviço lê arquivos de backup com a própria conta (direito de backup)
//! e grava o que o usuário pediu **com a identidade do usuário**: o token
//! do cliente do pipe é passado ao processo que executa o pedido, que o
//! usa só nas gravações ([`as_client`]). Assim uma restauração não grava
//! onde o usuário não poderia gravar.
#![allow(unsafe_code)]

use crate::FsError;
use std::cell::Cell;
use std::ptr;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, HLOCAL, LUID, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, CheckTokenMembership, CreateRestrictedToken, CreateWellKnownSid,
    DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, GetLengthSid, GetTokenInformation, IsValidSid,
    LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, RevertToSelf, SE_PRIVILEGE_ENABLED,
    SECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES,
    SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_TYPE, TOKEN_USER, TokenImpersonation,
    TokenImpersonationLevel, TokenType, TokenUser, WinBuiltinAdministratorsSid,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetThreadToken,
};

fn last() -> u32 {
    // SAFETY: sem pré-condições.
    unsafe { GetLastError() }
}

// ------------------------------------------------------------------ SID

/// SID binário (cópia própria).
#[derive(Clone, PartialEq, Eq)]
pub struct Sid(Vec<u8>);

impl std::fmt::Debug for Sid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sid({})", self.to_text())
    }
}

impl Sid {
    /// Copia um SID apontado pelo sistema.
    ///
    /// # Safety
    /// `p` aponta para um SID válido.
    pub(crate) unsafe fn copy_from(p: *mut core::ffi::c_void) -> Result<Self, FsError> {
        // SAFETY: pré-condição da função.
        if unsafe { IsValidSid(p) } == 0 {
            return Err(FsError::Win32 {
                op: "IsValidSid",
                code: 0,
            });
        }
        // SAFETY: SID válido.
        let n = unsafe { GetLengthSid(p) } as usize;
        // SAFETY: SID válido de `n` bytes.
        Ok(Self(
            unsafe { std::slice::from_raw_parts(p as *const u8, n) }.to_vec(),
        ))
    }

    /// SID a partir dos bytes (conferido).
    pub fn from_bytes(b: &[u8]) -> Result<Self, FsError> {
        if b.len() < 8 {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        let copy = b.to_vec();
        // SAFETY: `copy` vive durante a chamada; IsValidSid só lê, e o
        // tamanho declarado é conferido contra o buffer abaixo.
        if unsafe { IsValidSid(copy.as_ptr() as *mut _) } == 0 {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        // SAFETY: SID válido.
        let n = unsafe { GetLengthSid(copy.as_ptr() as *mut _) } as usize;
        if n != copy.len() {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        Ok(Self(copy))
    }

    /// SID no começo de um buffer maior, como o que `LookupAccountNameW`
    /// preenche: quando dá certo, ela não informa quantos bytes usou.
    /// O tamanho sai do cabeçalho (8 bytes + 4 por subautoridade).
    pub fn from_buffer_start(b: &[u8]) -> Result<Self, FsError> {
        if b.len() < 8 {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        let n = 8 + 4 * usize::from(b[1]);
        if n > b.len() {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        Self::from_bytes(&b[..n])
    }

    /// `S-1-5-21-…` → SID.
    pub fn parse(text: &str) -> Result<Self, FsError> {
        let w = crate::wide::os_to_wide(std::ffi::OsStr::new(text))?;
        let mut p: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: texto terminado em NUL; `p` recebe memória LocalAlloc.
        if unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut p) } == 0 {
            return Err(FsError::InvalidPath("SID inválido"));
        }
        // SAFETY: `p` é SID válido devolvido pelo sistema.
        let r = unsafe { Self::copy_from(p) };
        // SAFETY: memória do sistema.
        unsafe { LocalFree(p as HLOCAL) };
        r
    }

    /// SID de Administradores (`S-1-5-32-544`).
    pub fn administrators() -> Result<Self, FsError> {
        let mut buf = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut cb = buf.len() as u32;
        // SAFETY: buffer do tamanho máximo de um SID.
        if unsafe {
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut cb,
            )
        } == 0
        {
            return Err(FsError::last_win32("CreateWellKnownSid"));
        }
        buf.truncate(cb as usize);
        Ok(Self(buf))
    }

    pub fn as_ptr(&self) -> *mut core::ffi::c_void {
        self.0.as_ptr() as *mut _
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Forma texto (`S-1-5-…`).
    pub fn to_text(&self) -> String {
        let mut s: *mut u16 = ptr::null_mut();
        // SAFETY: SID válido (construído só por esta API); `s` recebe LocalAlloc.
        if unsafe { ConvertSidToStringSidW(self.as_ptr(), &mut s) } == 0 {
            return "S-?".into();
        }
        // SAFETY: string terminada em NUL alocada pelo sistema.
        let r = unsafe { crate::wide::from_wide_ptr(s) };
        // SAFETY: memória do sistema.
        unsafe { LocalFree(s as HLOCAL) };
        r
    }
}

// ---------------------------------------------------------------- Token

/// Token próprio (fechado no `Drop`).
#[derive(Debug)]
pub struct Token(HANDLE);

// SAFETY: um handle de token pode ser usado de qualquer thread.
unsafe impl Send for Token {}
// SAFETY: as operações usadas só leem o token.
unsafe impl Sync for Token {}

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: handle nosso, aberto e ainda não fechado.
        unsafe { CloseHandle(self.0) };
    }
}

impl Token {
    /// Assume um handle recebido (herdado de quem criou o processo) e
    /// confere que é um token de personificação utilizável.
    ///
    /// # Safety
    /// `raw` tem de ser um handle deste processo que ninguém mais fecha.
    pub unsafe fn from_raw(raw: usize) -> Result<Self, FsError> {
        let t = Self(raw as HANDLE);
        if t.info_u32(TokenType)? != TokenImpersonation as u32 {
            return Err(FsError::InvalidPath(
                "o token recebido não é de personificação",
            ));
        }
        let level = t.info_u32(TokenImpersonationLevel)?;
        if level < SecurityImpersonation as u32 {
            return Err(FsError::InvalidPath(
                "o token recebido não permite agir como o usuário",
            ));
        }
        Ok(t)
    }

    pub fn raw(&self) -> usize {
        self.0 as usize
    }

    fn info_u32(&self, class: i32) -> Result<u32, FsError> {
        let mut v = 0u32;
        let mut len = 0u32;
        // SAFETY: saída de 4 bytes (TOKEN_TYPE e SECURITY_IMPERSONATION_LEVEL são i32).
        if unsafe { GetTokenInformation(self.0, class, (&mut v as *mut u32).cast(), 4, &mut len) }
            == 0
        {
            return Err(FsError::last_win32("GetTokenInformation"));
        }
        Ok(v)
    }

    /// Usuário dono do token.
    pub fn user(&self) -> Result<Sid, FsError> {
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        // SAFETY: buffer de 512 bytes alinhado, maior que TOKEN_USER + SID.
        if unsafe {
            GetTokenInformation(
                self.0,
                TokenUser,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut len,
            )
        } == 0
        {
            return Err(FsError::last_win32("GetTokenInformation(TokenUser)"));
        }
        // SAFETY: preenchido com um TOKEN_USER no início de `buf`.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        // SAFETY: SID dentro de `buf`, vivo aqui.
        unsafe { Sid::copy_from(sid) }
    }

    /// Membro **ativo** de Administradores (um token sem elevação do UAC tem
    /// o grupo só para negar: conta como não). Exige token de
    /// personificação (o do cliente já é).
    pub fn is_admin(&self) -> Result<bool, FsError> {
        self.is_member(&Sid::administrators()?)
    }

    /// Membro **ativo** do grupo `group`. Exige token de personificação.
    pub fn is_member(&self, group: &Sid) -> Result<bool, FsError> {
        let mut member = 0;
        // SAFETY: token de personificação válido; SID válido.
        if unsafe { CheckTokenMembership(self.0, group.as_ptr(), &mut member) } == 0 {
            return Err(FsError::last_win32("CheckTokenMembership"));
        }
        Ok(member != 0)
    }

    /// Cópia herdável (para passar a um processo filho).
    pub fn duplicate_inheritable(&self) -> Result<Self, FsError> {
        self.duplicate(true, TOKEN_IMPERSONATE | TOKEN_QUERY)
    }

    /// Cópia não herdável que pode ser duplicada de novo (o serviço guarda
    /// a do dono por alguns minutos para as tarefas automáticas, ADR-026).
    pub fn duplicate_kept(&self) -> Result<Self, FsError> {
        self.duplicate(false, TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_DUPLICATE)
    }

    fn duplicate(&self, inheritable: bool, access: u32) -> Result<Self, FsError> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: i32::from(inheritable),
        };
        let mut out: HANDLE = ptr::null_mut();
        // SAFETY: token válido; `out` recebe handle novo.
        if unsafe {
            DuplicateTokenEx(
                self.0,
                access,
                &sa,
                SecurityImpersonation as SECURITY_IMPERSONATION_LEVEL,
                TokenImpersonation as TOKEN_TYPE,
                &mut out,
            )
        } == 0
        {
            return Err(FsError::last_win32("DuplicateTokenEx"));
        }
        Ok(Self(out))
    }

    /// Passa a agir com este token nesta thread até o guarda sair.
    pub fn impersonate(&self) -> Result<Impersonation, FsError> {
        // SAFETY: token de personificação válido; thread atual.
        if unsafe { SetThreadToken(ptr::null(), self.0) } == 0 {
            return Err(FsError::last_win32("SetThreadToken"));
        }
        Ok(Impersonation(()))
    }
}

/// Enquanto existir, a thread age com o token do cliente.
#[derive(Debug)]
pub struct Impersonation(());

impl Drop for Impersonation {
    fn drop(&mut self) {
        // SAFETY: volta ao token do processo; sem pré-condições.
        unsafe { RevertToSelf() };
    }
}

/// Token efetivo da thread (personificado), se houver.
pub fn thread_token() -> Option<Token> {
    let mut t: HANDLE = ptr::null_mut();
    // SAFETY: thread atual; OpenAsSelf = verdadeiro (acesso com a conta do processo).
    let ok = unsafe {
        OpenThreadToken(
            GetCurrentThread(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE,
            1,
            &mut t,
        )
    };
    (ok != 0).then_some(Token(t))
}

/// Cópia de personificação do token do processo.
pub fn process_token() -> Result<Token, FsError> {
    let mut t: HANDLE = ptr::null_mut();
    // SAFETY: pseudo-handle do processo atual.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut t) } == 0
    {
        return Err(FsError::last_win32("OpenProcessToken"));
    }
    let primary = Token(t);
    primary.duplicate(false, TOKEN_IMPERSONATE | TOKEN_QUERY)
}

/// O processo (ou a thread, se personificando) é administrador elevado?
pub fn current_is_admin() -> bool {
    let admins = match Sid::administrators() {
        Ok(s) => s,
        Err(_) => return false,
    };
    let mut member = 0;
    // SAFETY: token nulo = o da thread (ou cópia do processo); SID válido.
    unsafe {
        CheckTokenMembership(ptr::null_mut(), admins.as_ptr(), &mut member) != 0 && member != 0
    }
}

/// Liga um privilégio que a conta já tem. `Ok(false)` = a conta não tem.
pub fn enable_privilege(name: &str) -> Result<bool, FsError> {
    let mut t: HANDLE = ptr::null_mut();
    // SAFETY: pseudo-handle do processo atual.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut t,
        )
    } == 0
    {
        return Err(FsError::last_win32("OpenProcessToken"));
    }
    let tok = Token(t);
    let wname = crate::wide::os_to_wide(std::ffi::OsStr::new(name))?;
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: nome terminado em NUL; saída válida.
    if unsafe { LookupPrivilegeValueW(ptr::null(), wname.as_ptr(), &mut luid) } == 0 {
        return Err(FsError::last_win32("LookupPrivilegeValueW"));
    }
    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: token com TOKEN_ADJUST_PRIVILEGES; estrutura completa.
    let ok = unsafe { AdjustTokenPrivileges(tok.0, 0, &tp, 0, ptr::null_mut(), ptr::null_mut()) };
    let err = last();
    if ok == 0 {
        return Err(FsError::Win32 {
            op: "AdjustTokenPrivileges",
            code: err,
        });
    }
    Ok(err != ERROR_NOT_ALL_ASSIGNED)
}

/// Cópia restrita do token do processo: Administradores só para negar e
/// nenhum privilégio além do básico. Só **tira** direitos (usada em testes
/// e para conferir o que um programa comum do usuário consegue fazer).
pub fn restricted_process_token() -> Result<Token, FsError> {
    let mut t: HANDLE = ptr::null_mut();
    // SAFETY: pseudo-handle do processo atual.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut t) } == 0
    {
        return Err(FsError::last_win32("OpenProcessToken"));
    }
    let primary = Token(t);
    let admins = Sid::administrators()?;
    let disable = SID_AND_ATTRIBUTES {
        Sid: admins.as_ptr(),
        Attributes: 0,
    };
    let mut r: HANDLE = ptr::null_mut();
    // SAFETY: token válido; uma entrada em `disable`, SID vivo até o fim.
    if unsafe {
        CreateRestrictedToken(
            primary.0,
            DISABLE_MAX_PRIVILEGE,
            1,
            &disable,
            0,
            ptr::null(),
            0,
            ptr::null(),
            &mut r,
        )
    } == 0
    {
        return Err(FsError::last_win32("CreateRestrictedToken"));
    }
    Token(r).duplicate(false, TOKEN_IMPERSONATE | TOKEN_QUERY)
}

// ------------------------------------------- gravar como o cliente

static CLIENT: OnceLock<Token> = OnceLock::new();

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Define o token do usuário que pediu a operação (uma vez por processo).
/// A partir daí, [`as_client`] executa com a identidade dele.
pub fn set_client(token: Token) -> Result<(), FsError> {
    CLIENT
        .set(token)
        .map_err(|_| FsError::InvalidPath("o token do cliente já foi definido"))
}

/// Há um cliente definido (processo executando pedido do serviço)?
pub fn has_client() -> bool {
    CLIENT.get().is_some()
}

/// Executa `f` com a identidade do cliente, se houver uma definida (senão,
/// com a do processo). Usado em toda abertura/criação/renomeação no lado do
/// usuário (restauração, cópia em pasta, exportação). Chamadas aninhadas
/// reaproveitam a personificação já ativa. Se não for possível agir como o
/// cliente, `f` **não** roda (nunca vira "gravar como o serviço").
pub fn as_client_io<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    as_client(|e| e, f)
}

/// [`as_client_io`] para qualquer tipo de erro: `on_fail` converte a falha
/// de personificação.
pub fn as_client<T, E>(
    on_fail: impl FnOnce(std::io::Error) -> E,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let Some(tok) = CLIENT.get() else {
        return f();
    };
    with_token(tok, on_fail, f)
}

/// Executa `f` agindo com `tok` nesta thread (núcleo de [`as_client`]).
fn with_token<T, E>(
    tok: &Token,
    on_fail: impl FnOnce(std::io::Error) -> E,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if DEPTH.with(|d| d.get() > 0) {
        return f();
    }
    let guard = match tok.impersonate() {
        Ok(g) => g,
        Err(e) => {
            return Err(on_fail(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("não foi possível agir como o usuário: {e}"),
            )));
        }
    };
    // Zera a marca mesmo se `f` entrar em pânico (senão as próximas
    // chamadas pulariam a personificação).
    struct Depth;
    impl Drop for Depth {
        fn drop(&mut self) {
            DEPTH.with(|d| d.set(0));
        }
    }
    DEPTH.with(|d| d.set(1));
    let depth = Depth;
    let r = f();
    drop(depth);
    drop(guard);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um token que não pode ser usado para personificar (sem
    /// TOKEN_IMPERSONATE): a operação NÃO roda com a identidade do processo.
    #[test]
    fn failed_impersonation_never_runs_the_operation() {
        let mut t: HANDLE = ptr::null_mut();
        // SAFETY: pseudo-handle do processo atual.
        let ok =
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut t) };
        assert_ne!(ok, 0);
        let tok = Token(t).duplicate(false, TOKEN_QUERY).unwrap();
        let mut ran = false;
        let r: Result<(), std::io::Error> = with_token(
            &tok,
            |e| e,
            || {
                ran = true;
                Ok(())
            },
        );
        let e = r.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!ran, "a operação rodou sem a identidade do cliente");
        assert!(thread_token().is_none(), "ficou personificando");
        // E a marca de aninhamento não ficou presa.
        assert_eq!(DEPTH.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn a_sid_is_found_at_the_start_of_a_larger_buffer() {
        let me = process_token().unwrap().user().unwrap();
        let mut buf = me.0.clone();
        buf.resize(256, 0xAB);
        assert_eq!(Sid::from_buffer_start(&buf).unwrap(), me);
        // O buffer inteiro não é um SID: o tamanho não bate.
        assert!(Sid::from_bytes(&buf).is_err());
        // Cabeçalho que promete mais subautoridades do que cabem.
        let short = &me.0[..me.0.len() - 1];
        assert!(Sid::from_buffer_start(short).is_err());
        assert!(Sid::from_buffer_start(&[1, 0, 0]).is_err());
    }

    #[test]
    fn sid_round_trips_through_text() {
        let me = process_token().unwrap().user().unwrap();
        let text = me.to_text();
        assert!(text.starts_with("S-1-5-"), "{text}");
        assert_eq!(Sid::parse(&text).unwrap(), me);
        assert!(Sid::parse("isto não é sid").is_err());
    }

    #[test]
    fn restricted_token_is_never_admin_and_keeps_the_user() {
        let r = restricted_process_token().unwrap();
        assert!(!r.is_admin().unwrap());
        assert_eq!(r.user().unwrap(), process_token().unwrap().user().unwrap());
        let _g = r.impersonate().unwrap();
        assert!(!current_is_admin());
        assert!(thread_token().is_some());
    }

    #[test]
    fn impersonation_ends_with_the_guard() {
        let r = restricted_process_token().unwrap();
        {
            let _g = r.impersonate().unwrap();
            assert!(thread_token().is_some());
        }
        assert!(thread_token().is_none());
    }

    #[test]
    fn a_primary_token_is_refused_as_client() {
        let mut t: HANDLE = ptr::null_mut();
        // SAFETY: pseudo-handle do processo.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) };
        assert_ne!(ok, 0);
        // SAFETY: handle nosso, assumido aqui e fechado pelo Drop.
        assert!(unsafe { Token::from_raw(t as usize) }.is_err());
    }

    #[test]
    fn the_backup_privilege_is_not_held_by_an_ordinary_process() {
        // Testes locais rodam sem elevação; no CI (administrador) o
        // privilégio existe e a função tem de dizer que ligou.
        let r = enable_privilege("SeBackupPrivilege").unwrap();
        assert_eq!(r, crate::vss::is_elevated());
        assert!(enable_privilege("SeNaoExiste").is_err());
    }
}
