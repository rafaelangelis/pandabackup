//! Spike da fase Agente (parte A). Subcomandos:
//!   install            registra o serviço PandaSpike (conta virtual) + SeBackupPrivilege
//!   uninstall          tira o direito e remove o serviço
//!   service            (chamado pelo SCM) roda as conferências e o pipe
//!   client <dir> [--restrito]  fala com o pipe (opcionalmente com token restrito)
//! Resultado do serviço: C:\ProgramData\PandaSpike\result.txt
#![allow(unsafe_op_in_unsafe_fn, clippy::missing_safety_doc)]

use std::ffi::{OsString, c_void};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::time::Duration;

use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authentication::Identity::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::*;

const SVC: &str = "PandaSpike";
const ACCOUNT: &str = "NT SERVICE\\PandaSpike";
const PIPE: &str = r"\\.\pipe\PandaSpike";
const DATA: &str = r"C:\ProgramData\PandaSpike";
const AUTHZ_DIR: &str = r"C:\spike-authz";

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn wp(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}
fn last() -> u32 {
    unsafe { GetLastError() }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let r = match args.get(1).map(String::as_str) {
        Some("install") => install(),
        Some("uninstall") => uninstall(),
        Some("service") => {
            service_dispatcher::start(SVC, ffi_service_main).map_err(|e| format!("dispatcher: {e}"))
        }
        Some("client") => client(&args[2..]),
        Some("filho-servico") => filho_servico(&args[2..]),
        _ => Err("uso: install|uninstall|service|client".into()),
    };
    if let Err(e) = r {
        eprintln!("ERRO: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------- SIDs

unsafe fn sid_string(sid: *mut c_void) -> String {
    let mut s: *mut u16 = null_mut();
    if ConvertSidToStringSidW(sid, &mut s) == 0 {
        return format!("<sid? {}>", last());
    }
    let mut n = 0;
    while *s.add(n) != 0 {
        n += 1;
    }
    let r = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
    LocalFree(s as _);
    r
}

fn lookup_sid(name: &str) -> Result<Vec<u8>, String> {
    let wn = w(name);
    let mut sid = vec![0u8; 256];
    let mut cb = sid.len() as u32;
    let mut dom = vec![0u16; 256];
    let mut cd = dom.len() as u32;
    let mut use_ = 0;
    let ok = unsafe {
        LookupAccountNameW(
            null(),
            wn.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut cb,
            dom.as_mut_ptr(),
            &mut cd,
            &mut use_,
        )
    };
    if ok == 0 {
        return Err(format!("LookupAccountNameW({name}) = {}", last()));
    }
    sid.truncate(cb as usize);
    Ok(sid)
}

unsafe fn token_user(token: HANDLE) -> String {
    let mut buf = vec![0u8; 512];
    let mut len = 0;
    if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), buf.len() as u32, &mut len)
        == 0
    {
        return format!("<token? {}>", last());
    }
    let tu = &*(buf.as_ptr() as *const TOKEN_USER);
    sid_string(tu.User.Sid)
}

/// `token` = 0 → token efetivo da thread/processo atual.
unsafe fn is_admin(token: HANDLE) -> bool {
    let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut cb = sid.len() as u32;
    if CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), sid.as_mut_ptr().cast(), &mut cb)
        == 0
    {
        return false;
    }
    let mut member = 0;
    CheckTokenMembership(token, sid.as_mut_ptr().cast(), &mut member) != 0 && member != 0
}

// ---------------------------------------------------------------- install

fn lsa_rights(sid: &[u8], add: bool) -> Result<(), String> {
    unsafe {
        let attrs: LSA_OBJECT_ATTRIBUTES = std::mem::zeroed();
        let mut pol: LSA_HANDLE = std::mem::zeroed();
        let st = LsaOpenPolicy(null(), &attrs, (POLICY_CREATE_ACCOUNT | POLICY_LOOKUP_NAMES) as u32, &mut pol);
        if st != 0 {
            return Err(format!("LsaOpenPolicy = {}", LsaNtStatusToWinError(st)));
        }
        let mut name = w("SeBackupPrivilege");
        let us = LSA_UNICODE_STRING {
            Length: ((name.len() - 1) * 2) as u16,
            MaximumLength: (name.len() * 2) as u16,
            Buffer: name.as_mut_ptr(),
        };
        let st = if add {
            LsaAddAccountRights(pol, sid.as_ptr() as _, &us, 1)
        } else {
            LsaRemoveAccountRights(pol, sid.as_ptr() as _, true, null(), 0)
        };
        LsaClose(pol);
        if st != 0 {
            return Err(format!("LsaAdd/RemoveAccountRights = {}", LsaNtStatusToWinError(st)));
        }
    }
    Ok(())
}

fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mgr = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| format!("SCM: {e}"))?;
    let info = ServiceInfo {
        name: OsString::from(SVC),
        display_name: OsString::from("Panda spike"),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::OnDemand,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("service")],
        dependencies: vec![],
        account_name: Some(OsString::from(ACCOUNT)),
        account_password: None,
    };
    mgr.create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::QUERY_STATUS)
        .map_err(|e| format!("create_service: {e}"))?;
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        let h = OpenServiceW(scm, w(SVC).as_ptr(), SERVICE_CHANGE_CONFIG);
        if h.is_null() {
            return Err(format!("OpenServiceW = {}", last()));
        }
        let mut sidinfo = SERVICE_SID_INFO { dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED };
        if ChangeServiceConfig2W(h, SERVICE_CONFIG_SERVICE_SID_INFO, (&mut sidinfo as *mut SERVICE_SID_INFO).cast()) == 0 {
            return Err(format!("SID_INFO = {}", last()));
        }
        let mut multi: Vec<u16> = "SeBackupPrivilege\0SeChangeNotifyPrivilege\0SeImpersonatePrivilege\0\0".encode_utf16().collect();
        let mut req = SERVICE_REQUIRED_PRIVILEGES_INFOW { pmszRequiredPrivileges: multi.as_mut_ptr() };
        if ChangeServiceConfig2W(h, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, (&mut req as *mut SERVICE_REQUIRED_PRIVILEGES_INFOW).cast()) == 0 {
            return Err(format!("REQUIRED_PRIVILEGES = {}", last()));
        }
        CloseServiceHandle(h);
        CloseServiceHandle(scm);
    }
    let sid = lookup_sid(ACCOUNT)?;
    println!("SID da conta virtual: {}", unsafe { sid_string(sid.as_ptr() as _) });
    lsa_rights(&sid, true)?;
    println!("instalado; SeBackupPrivilege concedido");
    Ok(())
}

fn uninstall() -> Result<(), String> {
    if let Ok(sid) = lookup_sid(ACCOUNT) {
        // Sem direitos sobrando: com AllRights a própria conta some da LSA.
        let r = lsa_rights(&sid, false);
        println!("direitos removidos: {r:?}");
    }
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("SCM: {e}"))?;
    let svc = mgr
        .open_service(SVC, ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS)
        .map_err(|e| format!("open: {e}"))?;
    let _ = svc.stop();
    svc.delete().map_err(|e| format!("delete: {e}"))?;
    println!("removido");
    Ok(())
}

// ---------------------------------------------------------------- serviço

define_windows_service!(ffi_service_main, service_main);

struct Log(std::fs::File);
impl Log {
    fn line(&mut self, s: &str) {
        let _ = writeln!(self.0, "{s}");
        let _ = self.0.flush();
    }
}

fn service_main(_args: Vec<OsString>) {
    let (tx, rx) = mpsc::channel();
    let handler = move |c| match c {
        ServiceControl::Stop => {
            let _ = tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(status) = service_control_handler::register(SVC, handler) else { return };
    let mut st = ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    };
    let _ = status.set_service_status(st.clone());

    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(DATA).join("result.txt"));
    match log {
        Ok(f) => {
            let mut log = Log(f);
            std::thread::spawn(pipe_server);
            checks(&mut log);
        }
        Err(e) => {
            let _ = std::fs::write(r"C:\Windows\Temp\panda-spike-err.txt", e.to_string());
        }
    }
    let _ = rx.recv();
    st.current_state = ServiceState::Stopped;
    st.controls_accepted = ServiceControlAccept::empty();
    let _ = status.set_service_status(st);
}

unsafe fn enable_privilege(name: &str) -> String {
    let mut tok: HANDLE = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 {
        return format!("OpenProcessToken {}", last());
    }
    let mut luid: LUID = std::mem::zeroed();
    if LookupPrivilegeValueW(null(), w(name).as_ptr(), &mut luid) == 0 {
        return format!("LookupPrivilegeValue {}", last());
    }
    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    let ok = AdjustTokenPrivileges(tok, 0, &tp, 0, null_mut(), null_mut());
    let e = last();
    CloseHandle(tok);
    if ok == 0 {
        format!("falhou {e}")
    } else if e == ERROR_NOT_ALL_ASSIGNED {
        "NÃO TEM (1300)".into()
    } else {
        "ligado".into()
    }
}

fn res<T: std::fmt::Debug>(r: std::io::Result<T>) -> String {
    match r {
        Ok(v) => format!("ok {v:?}").chars().take(120).collect(),
        Err(e) => format!("ERRO {} ({e})", e.raw_os_error().unwrap_or(-1)),
    }
}

fn checks(log: &mut Log) {
    log.line("=== início do serviço ===");
    unsafe {
        let mut tok: HANDLE = null_mut();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok);
        log.line(&format!("conta (SID do token): {}", token_user(tok)));
        log.line(&format!("é administrador: {}", is_admin(null_mut())));
        CloseHandle(tok);
        log.line(&format!("USERPROFILE={:?} LOCALAPPDATA={:?}", std::env::var("USERPROFILE"), std::env::var("LOCALAPPDATA")));
        log.line(&format!("SeBackupPrivilege: {}", enable_privilege("SeBackupPrivilege")));
        log.line(&format!("SeRestorePrivilege: {}", enable_privilege("SeRestorePrivilege")));
        log.line(&format!("SeSecurityPrivilege: {}", enable_privilege("SeSecurityPrivilege")));
    }
    dpapi_check(log);
    let secret = std::fs::read_to_string(Path::new(DATA).join("secret-dir.txt"))
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_default();
    log.line(&format!("pasta protegida: {}", secret.display()));
    let a = secret.join("a.txt");
    log.line(&format!("std::fs::read(a.txt): {}", res(std::fs::read(&a).map(|v| v.len()))));
    let bs = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&a)
        .and_then(|mut f| {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut f, &mut s).map(|_| s)
        });
    log.line(&format!("abrir com BACKUP_SEMANTICS: {}", res(bs)));
    log.line(&format!("std::fs::read_dir: {}", res(std::fs::read_dir(&secret).map(|r| r.filter_map(Result::ok).map(|e| e.file_name()).collect::<Vec<_>>()))));
    log.line(&format!("symlink_metadata: {}", res(std::fs::symlink_metadata(&a).map(|m| m.len()))));
    log.line(&format!("metadata(pasta): {}", res(std::fs::metadata(&secret).map(|m| m.is_dir()))));
    log.line(&format!("gravar na pasta protegida (espera ERRO 5): {}", res(std::fs::write(secret.join("svc.txt"), b"x"))));
    log.line(&format!("gravar em C:\\Windows (espera ERRO 5): {}", res(std::fs::write(r"C:\Windows\panda-spike-svc.txt", b"x"))));
    // Vigia: abre a pasta com BACKUP_SEMANTICS e espera uma mudança.
    let (tx, rx) = mpsc::channel();
    let dir = secret.clone();
    std::thread::spawn(move || {
        let _ = tx.send(watch_once(&dir));
    });
    std::thread::sleep(Duration::from_millis(500));
    log.line("PRONTO-VIGIA");
    match rx.recv_timeout(Duration::from_secs(90)) {
        Ok(r) => log.line(&format!("vigia: {r}")),
        Err(_) => log.line("vigia: nada em 90 s"),
    }
    log.line("=== fim das conferências ===");
}

fn watch_once(dir: &Path) -> String {
    unsafe {
        let h = CreateFileW(
            wp(dir).as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return format!("abrir pasta ERRO {}", last());
        }
        let mut buf = vec![0u32; 1024];
        let mut got = 0;
        let ok = ReadDirectoryChangesW(
            h,
            buf.as_mut_ptr().cast(),
            (buf.len() * 4) as u32,
            1,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
            &mut got,
            null_mut(),
            None,
        );
        let e = last();
        CloseHandle(h);
        if ok == 0 {
            return format!("ReadDirectoryChangesW ERRO {e}");
        }
        let info = &*(buf.as_ptr() as *const FILE_NOTIFY_INFORMATION);
        let n = info.FileNameLength as usize / 2;
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(info.FileName.as_ptr(), n));
        format!("mudança vista: ação {} em {name}", info.Action)
    }
}

fn dpapi_check(log: &mut Log) {
    let path = Path::new(DATA).join("dpapi.bin");
    let secret = b"panda-spike-segredo";
    unsafe {
        if let Ok(blob) = std::fs::read(&path) {
            let inb = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as _ };
            let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
            let ok = CryptUnprotectData(&inb, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out);
            if ok == 0 {
                log.line(&format!("DPAPI abrir blob do início anterior: ERRO {}", last()));
            } else {
                let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize);
                log.line(&format!("DPAPI abrir blob do início anterior: {}", if v == secret { "IGUAL" } else { "DIFERENTE" }));
                LocalFree(out.pbData as _);
            }
        } else {
            let inb = CRYPT_INTEGER_BLOB { cbData: secret.len() as u32, pbData: secret.as_ptr() as _ };
            let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
            let ok = CryptProtectData(&inb, w("spike").as_ptr(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out);
            if ok == 0 {
                log.line(&format!("DPAPI proteger: ERRO {}", last()));
            } else {
                let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
                LocalFree(out.pbData as _);
                log.line(&format!("DPAPI proteger: ok, gravar blob: {}", res(std::fs::write(&path, v))));
            }
        }
    }
}

// ---------------------------------------------------------------- pipe

fn pipe_server() {
    // Conectar: usuários autenticados (leitura+gravação); SYSTEM e
    // Administradores tudo. Sem rede (PIPE_REJECT_REMOTE_CLIENTS).
    let sddl = w("D:P(A;;GRGW;;;AU)(A;;GA;;;SY)(A;;GA;;;BA)");
    let mut first = true;
    loop {
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut());
            let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
            let mut mode = PIPE_ACCESS_DUPLEX;
            if first {
                mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            let h = CreateNamedPipeW(
                w(PIPE).as_ptr(),
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &sa,
            );
            LocalFree(sd as _);
            first = false;
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            if ConnectNamedPipe(h, null_mut()) == 0 && last() != ERROR_PIPE_CONNECTED {
                CloseHandle(h);
                continue;
            }
            // Atende numa thread; o laço já cria a próxima instância.
            let hv = h as usize;
            std::thread::spawn(move || handle_conn(hv as HANDLE));
        }
    }
}

unsafe fn handle_conn(h: HANDLE) {
    let mut buf = [0u8; 4096];
    let mut n = 0;
    ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, null_mut());
    let path = String::from_utf8_lossy(&buf[..n as usize]).trim().to_string();
    let reply = serve_one(h, &path);
    let mut wrote = 0;
    WriteFile(h, reply.as_ptr(), reply.len() as u32, &mut wrote, null_mut());
    FlushFileBuffers(h);
    DisconnectNamedPipe(h);
    CloseHandle(h);
}

unsafe fn serve_one(pipe: HANDLE, path: &str) -> String {
    let mut pid = 0;
    GetNamedPipeClientProcessId(pipe, &mut pid);
    if ImpersonateNamedPipeClient(pipe) == 0 {
        return format!("personificar ERRO {}", last());
    }
    let mut tok: HANDLE = null_mut();
    OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut tok);
    let who = token_user(tok);
    let admin = is_admin(tok);
    CloseHandle(tok);
    let mut real = Vec::new();
    if let Ok(rd) = std::fs::read_dir(AUTHZ_DIR) {
        for e in rd.flatten() {
            let r = std::fs::File::open(e.path()).map(|_| ()).map_err(|e| e.raw_os_error().unwrap_or(-1));
            real.push((e.file_name().to_string_lossy().into_owned(), r));
        }
    }
    let sid_bytes = token_user_sid(tok_for_sid());
    let created = std::fs::OpenOptions::new().write(true).create_new(true).open(path);
    let created = match created {
        Ok(mut f) => {
            let _ = f.write_all(b"gravado pelo servico personificando o cliente");
            drop(f);
            format!("criado; dono = {}", owner_of(path))
        }
        Err(e) => format!("ERRO {} ({e})", e.raw_os_error().unwrap_or(-1)),
    };
    // Token do cliente para um processo filho (herdável, nível personificação).
    let mut t: HANDLE = null_mut();
    OpenThreadToken(GetCurrentThread(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE, 1, &mut t);
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let mut dup: HANDLE = null_mut();
    let dok = DuplicateTokenEx(t, TOKEN_IMPERSONATE | TOKEN_QUERY, &sa, SecurityImpersonation, TokenImpersonation, &mut dup);
    let derr = last();
    CloseHandle(t);
    RevertToSelf();
    let filho = if dok == 0 {
        format!("DuplicateTokenEx ERRO {derr}")
    } else {
        let r = spawn_child(dup, &format!("{path}.filho"));
        CloseHandle(dup);
        r
    };
    let mut cmp = String::new();
    real.sort();
    for (name, r) in &real {
        let az = authz_read(&sid_bytes, &Path::new(AUTHZ_DIR).join(name));
        let rr = match r { Ok(()) => "LÊ".to_string(), Err(e) => format!("nega({e})") };
        let mark = if (r.is_ok()) == (az == "LÊ") { "=" } else { "≠" };
        cmp += &format!("\n    {name}: real={rr} authz={az} {mark}");
    }
    format!("cliente pid={pid} sid={who} admin={admin} | {path}: {created}\n  filho do serviço: {filho}\n  comparação real × authz:{cmp}\n")
}

unsafe fn spawn_child(tok: HANDLE, path: &str) -> String {
    let out = Path::new(DATA).join(format!("filho-{}.txt", GetCurrentThreadId()));
    let _ = std::fs::remove_file(&out);
    let exe = match std::env::current_exe() { Ok(e) => e, Err(e) => return e.to_string() };
    let mut cmd = w(&format!("\"{}\" filho-servico {} \"{path}\" \"{}\"", exe.display(), tok as usize, out.display()));
    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    if CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 1, CREATE_NO_WINDOW, null(), null(), &si, &mut pi) == 0 {
        return format!("CreateProcessW ERRO {}", last());
    }
    WaitForSingleObject(pi.hProcess, 30_000);
    let mut code = 0;
    GetExitCodeProcess(pi.hProcess, &mut code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    format!("saiu {code}: {}", std::fs::read_to_string(&out).unwrap_or_else(|e| format!("sem saída {e}")).trim())
}

/// Processo filho do serviço: mesma conta do serviço; usa o token do
/// cliente (handle herdado) só para criar o arquivo pedido.
fn filho_servico(args: &[String]) -> Result<(), String> {
    let tok = args.first().and_then(|s| s.parse::<usize>().ok()).ok_or("handle")? as HANDLE;
    let path = args.get(1).ok_or("path")?;
    let out = args.get(2).ok_or("out")?;
    let mut r = String::new();
    unsafe {
        let mut me: HANDLE = null_mut();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut me);
        r += &format!("conta={} ", token_user(me));
        CloseHandle(me);
        r += &format!("SeBackup={} ", enable_privilege("SeBackupPrivilege"));
        let secret = std::fs::read_to_string(Path::new(DATA).join("secret-dir.txt")).unwrap_or_default();
        let a = Path::new(secret.trim()).join("a.txt");
        let bs = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&a).map(|_| ());
        r += &format!("ler protegido={} ", res(bs));
        if SetThreadToken(null(), tok) == 0 {
            r += &format!("SetThreadToken ERRO {}", last());
        } else {
            let c = std::fs::OpenOptions::new().write(true).create_new(true).open(path);
            r += &match c {
                Ok(_) => format!("criou {path} dono={}", owner_of(path)),
                Err(e) => format!("criar {path}: ERRO {}", e.raw_os_error().unwrap_or(-1)),
            };
            // Ainda personificando: arquivo protegido só do serviço.
            let p = Path::new(DATA).join("result.txt");
            r += &format!(" | ler result.txt como cliente={}", res(std::fs::read(&p).map(|v| v.len())));
            SetThreadToken(null(), null_mut());
            r += &format!(" | depois de voltar={}", res(std::fs::read(&p).map(|v| v.len())));
        }
    }
    std::fs::write(out, r).map_err(|e| e.to_string())
}

unsafe fn owner_of(path: &str) -> String {
    let mut owner: PSID = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let r = GetNamedSecurityInfoW(w(path).as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, null_mut(), null_mut(), null_mut(), &mut sd);
    if r != 0 {
        return format!("<dono? {r}>");
    }
    let s = sid_string(owner);
    LocalFree(sd as _);
    s
}

// ---------------------------------------------------------------- cliente

fn service_pid() -> Result<u32, String> {
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(format!("OpenSCManager {}", last()));
        }
        let h = OpenServiceW(scm, w(SVC).as_ptr(), SERVICE_QUERY_STATUS);
        if h.is_null() {
            return Err(format!("OpenService {}", last()));
        }
        let mut ssp: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut need = 0;
        let ok = QueryServiceStatusEx(h, SC_STATUS_PROCESS_INFO, (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast(), size_of::<SERVICE_STATUS_PROCESS>() as u32, &mut need);
        CloseServiceHandle(h);
        CloseServiceHandle(scm);
        if ok == 0 {
            return Err(format!("QueryServiceStatusEx {}", last()));
        }
        Ok(ssp.dwProcessId)
    }
}

fn ask(path: &str) -> String {
    ask_try(path, 0)
}

fn ask_try(path: &str, tries: u32) -> String {
    unsafe {
        let h = CreateFileW(
            w(PIPE).as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            let e = last();
            if (e == ERROR_PIPE_BUSY || e == ERROR_FILE_NOT_FOUND) && tries < 50 {
                std::thread::sleep(Duration::from_millis(100));
                return ask_try(path, tries + 1);
            }
            return format!("conectar ERRO {e}");
        }
        let mut spid = 0;
        GetNamedPipeServerProcessId(h, &mut spid);
        let svc = service_pid();
        let ident = match svc {
            Ok(p) if p == spid => format!("servidor pid={spid} = processo do serviço (ok)"),
            other => format!("servidor pid={spid} ≠ serviço {other:?} (RECUSAR)"),
        };
        let mut n = 0;
        WriteFile(h, path.as_ptr(), path.len() as u32, &mut n, null_mut());
        let mut buf = [0u8; 4096];
        let mut got = 0;
        ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut got, null_mut());
        CloseHandle(h);
        format!("{ident}\n  resposta: {}", String::from_utf8_lossy(&buf[..got as usize]).trim())
    }
}

fn client(args: &[String]) -> Result<(), String> {
    let dir = args.first().ok_or("falta <dir>")?.clone();
    let restrito = args.iter().any(|a| a == "--restrito");
    let filho = args.iter().position(|a| a == "--filho").and_then(|i| args.get(i + 1)).cloned();
    if restrito && filho.is_none() {
        return relaunch_restricted(&dir);
    }
    if args.iter().any(|a| a == "--thread-restrita") {
        return thread_restricted(&dir);
    }
    let tag = if filho.is_some() { "restrito" } else { "normal" };
    let mut out = String::new();
    out += &format!("[{tag}] cliente é administrador: {}\n", unsafe { is_admin(null_mut()) });
    out += &format!("[{tag}] {}\n", ask(&format!("{dir}\\do-servico-{tag}.txt")));
    out += &format!("[{tag}] {}\n", ask(&format!("C:\\Windows\\panda-spike-{tag}.txt")));
    match filho {
        Some(f) => std::fs::write(f, out).map_err(|e| e.to_string()),
        None => {
            print!("{out}");
            Ok(())
        }
    }
}

fn relaunch_restricted(dir: &str) -> Result<(), String> {
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut tok) == 0 {
            return Err(format!("OpenProcessToken {}", last()));
        }
        let mut admins = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut cb = admins.len() as u32;
        CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), admins.as_mut_ptr().cast(), &mut cb);
        let dis = SID_AND_ATTRIBUTES { Sid: admins.as_mut_ptr().cast(), Attributes: 0 };
        let mut rtok: HANDLE = null_mut();
        if CreateRestrictedToken(tok, DISABLE_MAX_PRIVILEGE, 1, &dis, 0, null(), 0, null(), &mut rtok) == 0 {
            return Err(format!("CreateRestrictedToken {}", last()));
        }
        let out = std::env::temp_dir().join("panda-spike-filho.txt");
        let _ = std::fs::remove_file(&out);
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = w(&format!("\"{}\" client \"{dir}\" --filho \"{}\"", exe.display(), out.display()));
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut desk = w("winsta0\\default");
        si.lpDesktop = desk.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessAsUserW(rtok, null(), cmd.as_mut_ptr(), null(), null(), 0, CREATE_NO_WINDOW, null(), null(), &si, &mut pi) == 0 {
            return Err(format!("CreateProcessAsUserW {}", last()));
        }
        WaitForSingleObject(pi.hProcess, 60_000);
        let mut code = 0;
        GetExitCodeProcess(pi.hProcess, &mut code);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        println!("filho restrito saiu com {code}");
        print!("{}", std::fs::read_to_string(&out).unwrap_or_else(|e| format!("sem saída: {e}\n")));
    }
    Ok(())
}


/// Token restrito (Administradores só para negar, sem privilégios) usado
/// pela própria thread do cliente: o servidor do pipe vê essa identidade.
unsafe fn restricted_impersonation() -> Result<HANDLE, String> {
    let mut tok: HANDLE = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut tok) == 0 {
        return Err(format!("OpenProcessToken {}", last()));
    }
    let mut admins = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut cb = admins.len() as u32;
    CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), admins.as_mut_ptr().cast(), &mut cb);
    let dis = SID_AND_ATTRIBUTES { Sid: admins.as_mut_ptr().cast(), Attributes: 0 };
    let mut rtok: HANDLE = null_mut();
    if CreateRestrictedToken(tok, DISABLE_MAX_PRIVILEGE, 1, &dis, 0, null(), 0, null(), &mut rtok) == 0 {
        return Err(format!("CreateRestrictedToken {}", last()));
    }
    let mut imp: HANDLE = null_mut();
    if DuplicateTokenEx(rtok, TOKEN_IMPERSONATE | TOKEN_QUERY, null(), SecurityImpersonation, TokenImpersonation, &mut imp) == 0 {
        return Err(format!("DuplicateTokenEx {}", last()));
    }
    CloseHandle(rtok);
    CloseHandle(tok);
    Ok(imp)
}

fn thread_restricted(dir: &str) -> Result<(), String> {
    unsafe {
        let imp = restricted_impersonation()?;
        if SetThreadToken(null(), imp) == 0 {
            return Err(format!("SetThreadToken {}", last()));
        }
        println!("[thread-restrita] cliente é administrador: {}", is_admin(null_mut()));
        println!("[thread-restrita] {}", ask(&format!("{dir}\\do-servico-thread.txt")));
        println!("[thread-restrita] {}", ask("C:\\Windows\\panda-spike-thread.txt"));
        let prot = Path::new(DATA).join("protegido.txt");
        println!("[thread-restrita] apagar {} = {}", prot.display(), res(std::fs::remove_file(&prot)));
        println!("[thread-restrita] gravar em {} = {}", prot.display(), res(std::fs::write(&prot, b"x")));
        SetThreadToken(null(), null_mut());
        println!("[normal de novo] cliente é administrador: {}", is_admin(null_mut()));
        CloseHandle(imp);
    }
    Ok(())
}


/// Token da thread (personificada) para ler o SID do cliente.
unsafe fn tok_for_sid() -> HANDLE {
    let mut t: HANDLE = null_mut();
    OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut t);
    t
}

unsafe fn token_user_sid(token: HANDLE) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    let mut len = 0;
    let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), buf.len() as u32, &mut len);
    CloseHandle(token);
    if ok == 0 {
        return Vec::new();
    }
    let tu = &*(buf.as_ptr() as *const TOKEN_USER);
    let n = GetLengthSid(tu.User.Sid) as usize;
    std::slice::from_raw_parts(tu.User.Sid as *const u8, n).to_vec()
}

/// Leitura permitida ao SID (contexto Authz montado pelo SID, sem token),
/// com o descritor lido pelo serviço (BACKUP_SEMANTICS).
unsafe fn authz_read(sid: &[u8], path: &Path) -> String {
    if sid.is_empty() {
        return "sem SID".into();
    }
    let f = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path);
    let f = match f {
        Ok(f) => f,
        Err(e) => return format!("abrir SD ERRO {}", e.raw_os_error().unwrap_or(-1)),
    };
    use std::os::windows::io::AsRawHandle;
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let r = GetSecurityInfo(
        f.as_raw_handle(),
        SE_FILE_OBJECT,
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
        null_mut(), null_mut(), null_mut(), null_mut(), &mut sd,
    );
    if r != 0 {
        return format!("GetSecurityInfo ERRO {r}");
    }
    let mut rm: AUTHZ_RESOURCE_MANAGER_HANDLE = std::mem::zeroed();
    if AuthzInitializeResourceManager(AUTHZ_RM_FLAG_NO_AUDIT, None, None, None, null(), &mut rm) == 0 {
        LocalFree(sd as _);
        return format!("RM ERRO {}", last());
    }
    let mut ctx: AUTHZ_CLIENT_CONTEXT_HANDLE = std::mem::zeroed();
    let luid: LUID = std::mem::zeroed();
    if AuthzInitializeContextFromSid(0, sid.as_ptr() as _, rm, null(), luid, null(), &mut ctx) == 0 {
        let e = last();
        AuthzFreeResourceManager(rm);
        LocalFree(sd as _);
        return format!("contexto ERRO {e}");
    }
    let req = AUTHZ_ACCESS_REQUEST {
        DesiredAccess: FILE_GENERIC_READ,
        PrincipalSelfSid: null_mut(),
        ObjectTypeList: null_mut(),
        ObjectTypeListLength: 0,
        OptionalArguments: null_mut(),
    };
    let mut granted: u32 = 0;
    let mut err: u32 = 0;
    let mut reply = AUTHZ_ACCESS_REPLY {
        ResultListLength: 1,
        GrantedAccessMask: &mut granted,
        SaclEvaluationResults: null_mut(),
        Error: &mut err,
    };
    let ok = AuthzAccessCheck(0, ctx, &req, std::mem::zeroed(), sd, null(), 0, &mut reply, null_mut());
    let e = last();
    AuthzFreeContext(ctx);
    AuthzFreeResourceManager(rm);
    LocalFree(sd as _);
    if ok == 0 {
        return format!("AccessCheck ERRO {e}");
    }
    if err == 0 { "LÊ".into() } else { format!("nega({err})") }
}
