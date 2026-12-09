//! Spike da fase Agente B2 (descartável). Ver Cargo.toml e run.ps1.
//!
//! Modos:
//! - `service <nome>`: roda como serviço; ao iniciar, executa o plano em
//!   `C:\ProgramData\<nome>\plan.txt` e escreve `result.txt` (termina com
//!   `=== fim`). Fica rodando até ser parado.
//! - `run <plano> <resultado>`: executa o plano no processo atual
//!   (administrador, para comparar).
//!
//! Plano: uma experiência por linha, campos separados por TAB.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use panda_fs_windows::vss::ShadowCopy;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::NetworkManagement::WNet::{
    NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W, WNetCancelConnection2W,
};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, LOGON32_LOGON_NEW_CREDENTIALS, LOGON32_PROVIDER_WINNT50,
    LogonUserW, RevertToSelf,
};

static OUT: Mutex<Option<std::fs::File>> = Mutex::new(None);
static SERVICE_NAME: Mutex<String> = Mutex::new(String::new());

fn line(s: &str) {
    println!("{s}");
    if let Ok(mut g) = OUT.lock()
        && let Some(f) = g.as_mut()
    {
        let _ = writeln!(f, "{s}");
        let _ = f.flush();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last() -> u32 {
    unsafe { GetLastError() }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("service") => {
            let name = args.get(2).cloned().unwrap_or_else(|| "PandaSpikeB2".into());
            *SERVICE_NAME.lock().unwrap() = name.clone();
            if let Err(e) = service_dispatcher::start(&name, ffi_service_main) {
                eprintln!("dispatcher: {e}");
            }
        }
        Some("grant") => {
            // O que a instalação do produto faz: direito SeBackupPrivilege
            // para a conta virtual (sem ele o serviço não inicia: 1297).
            let r = panda_fs_windows::svc::lookup_account(&args[2])
                .and_then(|sid| panda_fs_windows::svc::grant_right(&sid, "SeBackupPrivilege"));
            println!("grant {}: {r:?}", args[2]);
        }
        Some("revoke") => {
            // Limpeza (máquina local): tira da política LSA os direitos da conta.
            let r = panda_fs_windows::svc::lookup_account(&args[2])
                .and_then(|sid| panda_fs_windows::svc::revoke_all_rights(&sid));
            println!("revoke {}: {r:?}", args[2]);
        }
        Some("run") => {
            let plan = PathBuf::from(&args[2]);
            let result = PathBuf::from(&args[3]);
            run_plan(&plan, &result);
        }
        _ => eprintln!("uso: service <nome> | run <plano> <resultado>"),
    }
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_args: Vec<OsString>) {
    let name = SERVICE_NAME.lock().unwrap().clone();
    let (tx, rx) = mpsc::channel();
    let handler = move |c| match c {
        ServiceControl::Stop => {
            let _ = tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(h) = service_control_handler::register(&name, handler) else {
        return;
    };
    let status = |state, accept| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    };
    let _ = h.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP));
    let base = PathBuf::from(format!(r"C:\ProgramData\{name}"));
    let boot = std::fs::write(base.join("boot.txt"), format!("servico iniciou; privilegios: {}", privileges()));
    if let Err(e) = boot {
        let _ = std::fs::write(r"C:\spike-b2oot-erro.txt", format!("{e}"));
    }
    std::thread::spawn(move || run_plan(&base.join("plan.txt"), &base.join("result.txt")));
    let _ = rx.recv();
    let _ = h.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty()));
}

fn run_plan(plan: &Path, result: &Path) {
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(result) {
        *OUT.lock().unwrap() = Some(f);
    }
    line(&format!(
        "=== inicio conta={} elevado={} privilegios: {}",
        std::env::var("USERNAME").unwrap_or_default(),
        panda_fs_windows::vss::is_elevated(),
        privileges()
    ));
    let text = std::fs::read_to_string(plan).unwrap_or_default();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = l.split('\t').collect();
        let t = Instant::now();
        let r = std::panic::catch_unwind(|| run_one(&f));
        let msg = match r {
            Ok(m) => m,
            Err(_) => "PANICO".into(),
        };
        line(&format!("{} => {} ({} ms)", f[0], msg, t.elapsed().as_millis()));
    }
    line("=== fim");
}

fn run_one(f: &[&str]) -> String {
    match f[0] {
        "vss" => vss_once(Path::new(f[1]), Path::new(f[2]), f[3]),
        "ciclos" => cycles(f[1].parse().unwrap_or(1), Path::new(f[2])),
        "escrita" => heavy_write(Path::new(f[1]), Path::new(f[2]), f[3].parse().unwrap_or(100)),
        "rede-direto" => rw(Path::new(f[1])),
        "rede-logon" => net_logon(Path::new(f[1]), f[2], f[3]),
        "rede-wnet" => net_wnet(f[1], f[2], f[3], Path::new(f[4])),
        // Código do produto (B2): conexão e espaço para diferenças.
        "rede-produto" => match panda_fs_windows::netuse::connect(f[1], f[2], f[3]) {
            Err(e) => format!("netuse::connect erro {e}"),
            Ok(c) => {
                let during = rw(Path::new(f[4]));
                drop(c);
                format!("netuse conectado: [{during}]")
            }
        },
        "espaco" => match panda_fs_windows::vss::room_for_shadow(Path::new(f[1])) {
            Ok(b) => format!("sobra para diferencas: {} MiB", b >> 20),
            Err(e) => format!("espaco erro {}", e.code()),
        },
        o => format!("experiencia desconhecida {o}"),
    }
}

fn vss_once(folder: &Path, locked: &Path, expected: &str) -> String {
    let direct = match std::fs::read(locked) {
        Ok(_) => "leu direto (nao estava travado!)".to_string(),
        Err(e) => format!("direto: {} ", e.raw_os_error().unwrap_or(0)),
    };
    match ShadowCopy::create_in_service(folder) {
        Err(e) => format!("{direct}; VSS FALHOU {} {:?}", e.code(), e),
        Ok(sc) => {
            let inside = sc.path_for(locked);
            let read = inside
                .as_deref()
                .map(std::fs::read_to_string)
                .map(|r| match r {
                    Ok(s) if s.trim() == expected => "conteudo certo".to_string(),
                    Ok(s) => format!("conteudo ERRADO {:?}", s.trim()),
                    Err(e) => format!("leitura na copia falhou {e}"),
                })
                .unwrap_or_else(|| "sem caminho na copia".into());
            let wp = sc.writer_problems().len();
            let fin = sc.finish();
            format!("{direct}; VSS OK; {read}; writers com problema: {wp}/{}", fin.len())
        }
    }
}

fn cycles(n: u32, folder: &Path) -> String {
    let (mut ok, mut errs) = (0, Vec::new());
    for _ in 0..n {
        match ShadowCopy::create_in_service(folder) {
            Ok(sc) => {
                ok += 1;
                let _ = sc.finish();
            }
            Err(e) => errs.push(e.code()),
        }
    }
    format!("{ok}/{n} ok; erros {errs:?}")
}

/// Cria a cópia, reescreve `mb` MiB de `file` (dados novos: o Windows
/// precisa guardar os antigos no espaço de diferenças) e confere se a
/// cópia sobreviveu.
fn heavy_write(folder: &Path, file: &Path, mb: u64) -> String {
    let sc = match ShadowCopy::create_in_service(folder) {
        Ok(s) => s,
        Err(e) => return format!("VSS FALHOU {}", e.code()),
    };
    let mut f = match OpenOptions::new().read(true).write(true).open(file) {
        Ok(f) => f,
        Err(e) => return format!("abrir {e}"),
    };
    let mut buf = vec![0u8; 1 << 20];
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ Instant::now().elapsed().as_nanos() as u64;
    let _ = f.seek(SeekFrom::Start(0));
    for _ in 0..mb {
        for c in buf.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            c.copy_from_slice(&x.to_le_bytes()[..c.len()]);
        }
        if let Err(e) = f.write_all(&buf) {
            return format!("escrever {e}");
        }
    }
    let _ = f.sync_all();
    let alive = sc.still_exists();
    let _ = sc.finish();
    format!("escreveu {mb} MiB; nossa copia sobreviveu: {alive}")
}

fn rw(p: &Path) -> String {
    let w = std::fs::write(p, b"rede");
    let r = std::fs::read(p);
    let d = std::fs::remove_file(p);
    format!(
        "gravar {} ler {} apagar {}",
        w.map(|_| "ok".into()).unwrap_or_else(|e| format!("ERRO {}", e.raw_os_error().unwrap_or(0))),
        r.map(|v| if v == b"rede" { "ok".into() } else { "diferente".into() })
            .unwrap_or_else(|e| format!("ERRO {}", e.raw_os_error().unwrap_or(0))),
        d.map(|_| "ok".into()).unwrap_or_else(|e: std::io::Error| format!("ERRO {}", e.raw_os_error().unwrap_or(0))),
    )
}

fn split_user(u: &str) -> (String, String) {
    match u.split_once('\\') {
        Some((d, n)) => (d.into(), n.into()),
        None => (".".into(), u.into()),
    }
}

fn net_logon(p: &Path, user: &str, pw: &str) -> String {
    let (dom, name) = split_user(user);
    let (dw, nw, pww) = (wide(&dom), wide(&name), wide(pw));
    let mut tok: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        LogonUserW(
            nw.as_ptr(),
            dw.as_ptr(),
            pww.as_ptr(),
            LOGON32_LOGON_NEW_CREDENTIALS,
            LOGON32_PROVIDER_WINNT50,
            &mut tok,
        )
    };
    if ok == 0 {
        return format!("LogonUserW erro {}", last());
    }
    if unsafe { ImpersonateLoggedOnUser(tok) } == 0 {
        let e = last();
        unsafe { CloseHandle(tok) };
        return format!("Impersonate erro {e}");
    }
    let during = rw(p);
    // Local continua como o serviço? (NEW_CREDENTIALS só muda a rede.)
    let local = std::fs::write(r"C:\ProgramData\spike-b2-local.txt", b"x")
        .map(|_| "grava local (como o servico)".to_string())
        .unwrap_or_else(|e| format!("local ERRO {}", e.raw_os_error().unwrap_or(0)));
    let _ = std::fs::remove_file(r"C:\ProgramData\spike-b2-local.txt");
    unsafe {
        RevertToSelf();
        CloseHandle(tok);
    }
    // Outra thread, sem personificar: não herda a credencial.
    let p2 = p.to_path_buf();
    let other = std::thread::spawn(move || rw(&p2)).join().unwrap_or_default();
    let after = rw(p);
    format!("personificando: [{during}] {local}; outra thread: [{other}]; depois: [{after}]")
}

fn net_wnet(share: &str, user: &str, pw: &str, p: &Path) -> String {
    let sw = wide(share);
    let (uw, pww) = (wide(user), wide(pw));
    let nr = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        lpRemoteName: sw.as_ptr() as *mut u16,
        ..unsafe { std::mem::zeroed() }
    };
    let rc = unsafe { WNetAddConnection2W(&nr, pww.as_ptr(), uw.as_ptr(), 0) };
    if rc != 0 {
        return format!("WNetAddConnection2W erro {rc}");
    }
    let during = rw(p);
    let p2 = p.to_path_buf();
    let other = std::thread::spawn(move || rw(&p2)).join().unwrap_or_default();
    let rc2 = unsafe { WNetCancelConnection2W(sw.as_ptr(), 0, 1) };
    std::thread::sleep(Duration::from_secs(2));
    let after = rw(p);
    let mut probe = String::new();
    let _ = std::fs::File::open(p).and_then(|mut f| f.read_to_string(&mut probe));
    format!("conectado: [{during}]; outra thread: [{other}]; cancel={rc2}; depois: [{after}]")
}

/// Privilégios do token deste processo (nome, + = ligado).
fn privileges() -> String {
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupPrivilegeNameW, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenPrivileges,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut t: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return format!("OpenProcessToken {}", last());
        }
        let mut buf = vec![0u64; 512];
        let mut len = 0u32;
        let ok = GetTokenInformation(t, TokenPrivileges, buf.as_mut_ptr().cast(), 4096, &mut len);
        CloseHandle(t);
        if ok == 0 {
            return format!("GetTokenInformation {}", last());
        }
        let tp = &*(buf.as_ptr() as *const TOKEN_PRIVILEGES);
        let arr = std::slice::from_raw_parts(tp.Privileges.as_ptr(), tp.PrivilegeCount as usize);
        let mut out = Vec::new();
        for p in arr {
            let mut name = [0u16; 128];
            let mut n = 128u32;
            if LookupPrivilegeNameW(std::ptr::null(), &p.Luid, name.as_mut_ptr(), &mut n) != 0 {
                let on = if p.Attributes & 2 != 0 { "+" } else { "" };
                out.push(format!("{}{on}", String::from_utf16_lossy(&name[..n as usize])));
            }
        }
        out.join(",")
    }
}
