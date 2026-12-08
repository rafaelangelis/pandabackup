//! O serviço em si: fala com o Gerenciador de Serviços do Windows, mantém o
//! monitor rodando e atende o pipe.
//!
//! O monitor é um processo filho (`monitor run`) com a conta do serviço.
//! Ele para quando a entrada padrão dele fecha (o serviço fecha ao parar ou
//! para reiniciar): nada de matar no meio de um backup. Se ele cair, volta
//! depois de uma espera crescente (5 s até 5 min).

use crate::server::{self, ServerConfig};
use crate::{State, env};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

/// Log do serviço (`<base>\agente.log`, trocado ao passar de 10 MiB).
#[derive(Debug)]
pub struct Log {
    path: PathBuf,
    lock: Mutex<()>,
}

const LOG_MAX: u64 = 10 * 1024 * 1024;

impl Log {
    pub fn new(base: &Path) -> Self {
        Self {
            path: base.join("agente.log"),
            lock: Mutex::new(()),
        }
    }

    /// Uma linha com data (UTC). Nunca recebe segredos: só comandos,
    /// identidades e erros.
    pub fn line(&self, text: &str) {
        let Ok(_g) = self.lock.lock() else { return };
        if std::fs::metadata(&self.path).is_ok_and(|m| m.len() > LOG_MAX) {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "{now} {}", text.replace(['\r', '\n'], " "));
        }
    }
}

static NAME: OnceLock<String> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

/// Entrada do processo do serviço (chamada pelo Windows). `name` tem de
/// ser o nome com que o serviço foi registrado.
pub fn run(name: &str) -> Result<(), String> {
    NAME.set(name.to_owned())
        .map_err(|_| "serviço já iniciado".to_string())?;
    service_dispatcher::start(name, ffi_service_main)
        .map_err(|e| format!("este comando só roda como serviço do Windows ({e})"))
}

fn service_main(_args: Vec<OsString>) {
    let Some(name) = NAME.get().cloned() else {
        return;
    };
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let handler = move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(status) = service_control_handler::register(&name, handler) else {
        return;
    };
    let set = |state: ServiceState, accept: ServiceControlAccept, code: u32| {
        let _ = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(70),
            process_id: None,
        });
    };
    set(ServiceState::StartPending, ServiceControlAccept::empty(), 0);
    let code = match start(&name, &stop_rx, || {
        set(
            ServiceState::Running,
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            0,
        );
    }) {
        Ok(()) => 0,
        // ERROR_SERVICE_SPECIFIC_ERROR genérico: o motivo vai para o log.
        Err(_) => 1066,
    };
    set(ServiceState::Stopped, ServiceControlAccept::empty(), code);
}

fn start(name: &str, stop: &Receiver<()>, running: impl FnOnce()) -> Result<(), String> {
    let base = crate::service_base(name).map_err(|e| e.to_string())?;
    let log = Arc::new(Log::new(&base));
    log.line("serviço iniciando");
    match panda_fs_windows::token::enable_privilege("SeBackupPrivilege") {
        Ok(true) => {}
        Ok(false) => log.line("aviso: a conta do serviço não tem o direito de backup"),
        Err(e) => log.line(&format!("aviso: direito de backup: {e}")),
    }
    let exe = std::env::current_exe().map_err(|e| {
        log.line(&format!("executável: {e}"));
        e.to_string()
    })?;
    let (restart_tx, restart_rx) = mpsc::channel();
    let cfg = Arc::new(ServerConfig {
        service: name.to_owned(),
        base: base.clone(),
        exe: exe.clone(),
        monitor_restart: Mutex::new(restart_tx),
        log: Arc::clone(&log),
    });
    {
        let cfg = Arc::clone(&cfg);
        std::thread::spawn(move || {
            if let Err(e) = server::serve(cfg.clone()) {
                cfg.log.line(&format!("pipe parado: {e}"));
            }
        });
    }
    running();
    log.line("serviço rodando");
    supervise(&cfg, stop, &restart_rx);
    log.line("serviço parado");
    Ok(())
}

/// Monitor em execução.
struct Monitor {
    child: Child,
    since: Instant,
}

impl Monitor {
    /// Fecha a entrada (pedido de parada ordenada) e espera até 60 s.
    fn stop(mut self, log: &Log) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) => {
                    log.line(&format!("monitor parou ({s})"));
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                _ => {
                    log.line("monitor não parou em 60 s; encerrado à força");
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }
}

fn start_monitor(cfg: &ServerConfig) -> Option<Monitor> {
    let state = match State::load(&cfg.base) {
        Ok(Some(s)) => s,
        Ok(None) => return None,
        Err(e) => {
            cfg.log.line(&e);
            return None;
        }
    };
    let envs = [
        (env::CHILD, "1".to_string()),
        (env::MONITOR, "1".to_string()),
        (env::SERVICE, cfg.service.clone()),
        (env::DATA, cfg.base.display().to_string()),
        (env::CLIENT_SID, state.dono),
        (env::CLIENT_ADMIN, "0".to_string()),
        (env::NONCE, uuid::Uuid::new_v4().simple().to_string()),
    ];
    let args = ["--json".to_string(), "monitor".into(), "run".into()];
    match server::spawn(&cfg.exe, &args, &envs, None) {
        Ok(mut child) => {
            // Saídas do monitor vão para o log do serviço.
            for (stream, tag) in [
                (
                    child
                        .stdout
                        .take()
                        .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
                    "monitor",
                ),
                (
                    child
                        .stderr
                        .take()
                        .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
                    "monitor(erro)",
                ),
            ] {
                if let Some(s) = stream {
                    let log = Arc::clone(&cfg.log);
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        for line in std::io::BufReader::new(s).lines() {
                            match line {
                                Ok(l) => log.line(&format!("{tag}: {l}")),
                                Err(_) => break,
                            }
                        }
                    });
                }
            }
            cfg.log.line("monitor iniciado");
            Some(Monitor {
                child,
                since: Instant::now(),
            })
        }
        Err(e) => {
            cfg.log.line(&format!("monitor não iniciou: {e}"));
            None
        }
    }
}

fn supervise(cfg: &ServerConfig, stop: &Receiver<()>, restart: &Receiver<()>) {
    let mut monitor = start_monitor(cfg);
    let mut backoff = Duration::from_secs(5);
    let mut next_try = Instant::now() + backoff;
    loop {
        match stop.recv_timeout(Duration::from_secs(1)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(m) = monitor.take() {
                    m.stop(&cfg.log);
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        // Pastas mudaram (ou adoção): reinicia já.
        let mut wanted = false;
        while restart.try_recv().is_ok() {
            wanted = true;
        }
        if wanted {
            if let Some(m) = monitor.take() {
                m.stop(&cfg.log);
            }
            backoff = Duration::from_secs(5);
            monitor = start_monitor(cfg);
            next_try = Instant::now() + backoff;
            continue;
        }
        if let Some(m) = monitor.as_mut()
            && let Ok(Some(status)) = m.child.try_wait()
        {
            let lived = m.since.elapsed();
            cfg.log.line(&format!(
                "monitor saiu ({status}) depois de {} s",
                lived.as_secs()
            ));
            monitor = None;
            backoff = if lived > Duration::from_secs(600) {
                Duration::from_secs(5)
            } else {
                (backoff * 2).min(Duration::from_secs(300))
            };
            next_try = Instant::now() + backoff;
        }
        if monitor.is_none() && Instant::now() >= next_try {
            monitor = start_monitor(cfg);
            next_try = Instant::now() + backoff;
        }
    }
}
