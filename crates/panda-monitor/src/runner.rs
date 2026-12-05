//! Laço do monitoramento: recebe avisos dos vigias, grava na fila,
//! decide quando rodar um ciclo e trata pastas que somem e voltam.

use crate::MonitorError;
use panda_catalog::{Catalog, GapReason, MonitorState, MonitoredFolder};
use panda_engine::{
    EngineError, FolderBackup, FolderBackupResult, VssMode, backup_folder, open_repository_with,
};
use panda_fs_windows::identity::{FileIdentity, identity_of};
use panda_fs_windows::watch::{DEFAULT_BUFFER_BYTES, DirWatcher, WatchMessage};
use panda_repository::Name;
use panda_repository::format::path_key;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Código de saída de uma queda provocada nos testes.
pub const CRASH_EXIT_CODE: i32 = 86;

/// Pontos onde os testes derrubam o processo de verdade.
#[cfg(feature = "fault-injection")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashPoint {
    /// Avisos gravados na fila; nenhum ciclo rodou.
    EventsPersisted,
    /// Snapshot concluído; a fila ainda não foi limpa.
    SnapshotCommitted,
    /// Ciclo fechado (fila limpa).
    CycleFinished,
}

#[cfg(feature = "fault-injection")]
impl CrashPoint {
    pub const ALL: [Self; 3] = [
        Self::EventsPersisted,
        Self::SnapshotCommitted,
        Self::CycleFinished,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::EventsPersisted => "events_persisted",
            Self::SnapshotCommitted => "snapshot_committed",
            Self::CycleFinished => "cycle_finished",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }
}

#[derive(Debug, Clone)]
pub struct MonitorOptions {
    pub app_version: String,
    /// Itens na fila por pasta, no máximo (além disso: lacuna + conferência).
    pub queue_limit: u64,
    pub watcher_buffer: usize,
    /// Intervalo do laço.
    pub tick: Duration,
    pub heartbeat: Duration,
    /// De quanto em quanto tempo uma pasta indisponível é procurada.
    pub unavailable_poll: Duration,
    /// Espera quando o repositório está ocupado por outro processo.
    pub busy_retry: Duration,
    /// Novas tentativas para arquivos em uso / erros: começa aqui, dobra,
    /// até o máximo.
    pub retry_min: Duration,
    pub retry_max: Duration,
    /// Formato 3: credenciais por repositório (caminho como cadastrado),
    /// em memória durante a execução. Sem entrada: abre sem senha
    /// (formatos 1 e 2); repositório cifrado sem credencial vira erro da
    /// pasta, sem gravar nada.
    pub credentials: HashMap<PathBuf, panda_repository::Credentials>,
    /// Cópia de sombra (VSS). `Auto`: só na nova tentativa de itens em uso
    /// ou que mudaram durante a leitura, que a cópia leria (não para acesso
    /// negado, erro de leitura nem arquivos que o Windows exclui das
    /// cópias). Criar a cópia a cada ciclo
    /// congelaria os programas com writers a cada poucos segundos).
    /// `Always`: em todo ciclo; sem VSS, o ciclo é um erro da pasta.
    pub vss: VssMode,
    #[cfg(feature = "fault-injection")]
    pub crash_at: Option<CrashPoint>,
    /// Atraso artificial ao entregar cada aviso do vigia (simula um
    /// consumidor lento para provocar perda de eventos no Windows).
    #[cfg(feature = "fault-injection")]
    pub watcher_sink_delay: Option<Duration>,
}

impl MonitorOptions {
    pub fn new(app_version: &str) -> Self {
        Self {
            app_version: app_version.to_owned(),
            queue_limit: 100_000,
            watcher_buffer: DEFAULT_BUFFER_BYTES,
            tick: Duration::from_millis(200),
            heartbeat: Duration::from_secs(30),
            unavailable_poll: Duration::from_secs(30),
            busy_retry: Duration::from_secs(5),
            retry_min: Duration::from_secs(30),
            retry_max: Duration::from_secs(15 * 60),
            credentials: HashMap::new(),
            vss: VssMode::Never,
            #[cfg(feature = "fault-injection")]
            crash_at: None,
            #[cfg(feature = "fault-injection")]
            watcher_sink_delay: None,
        }
    }

    #[cfg(feature = "fault-injection")]
    fn crash_if(&self, point: CrashPoint) {
        if self.crash_at == Some(point) {
            std::process::exit(CRASH_EXIT_CODE);
        }
    }

    #[cfg(not(feature = "fault-injection"))]
    fn crash_if(&self, _point: Point) {}
}

/// Pontos do ciclo (sem efeito fora dos testes).
#[cfg(not(feature = "fault-injection"))]
#[derive(Debug, Clone, Copy)]
enum Point {
    EventsPersisted,
    SnapshotCommitted,
    CycleFinished,
}
#[cfg(feature = "fault-injection")]
use CrashPoint as Point;

/// O que aconteceu, para quem acompanha (CLI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Watching {
        folder: String,
    },
    Unavailable {
        folder: String,
        detail: String,
    },
    VolumeMismatch {
        folder: String,
    },
    Gap {
        folder: String,
        reason: GapReason,
        since: String,
    },
    Committed {
        folder: String,
        snapshot_id: String,
        files: u64,
        unchanged: u64,
        kept_previous: u64,
        skipped: usize,
    },
    Unchanged {
        folder: String,
        files: u64,
    },
    RetryScheduled {
        folder: String,
        after: Duration,
    },
    /// Cópia de sombra pedida neste ciclo: usada (com eventuais writers com
    /// falha) ou não (motivo).
    Vss {
        folder: String,
        used: bool,
        detail: Option<String>,
    },
    Error {
        folder: String,
        code: &'static str,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunSummary {
    pub cycles: u64,
    pub snapshots: u64,
    pub unchanged: u64,
    pub errors: u64,
    pub events_stored: u64,
    pub events_rejected: u64,
}

struct Live {
    rec: MonitoredFolder,
    root: PathBuf,
    repo_path: PathBuf,
    identity: FileIdentity,
    stability: Duration,
    max_wait: Duration,
    reconcile_every: Duration,
    status: MonitorState,
    watcher: Option<DirWatcher>,
    /// Chave da pasta do repositório, se ela fica dentro da monitorada.
    ignore: Option<Vec<Vec<u16>>>,
    first_pending: Option<Instant>,
    last_event: Option<Instant>,
    reconcile_due: bool,
    next_reconcile: Instant,
    retry_at: Option<Instant>,
    /// A nova tentativa agendada é de itens que a cópia de sombra leria.
    retry_vss: bool,
    retry_delay: Duration,
    hold_until: Option<Instant>,
    error_delay: Duration,
    next_poll: Instant,
    queue_full_noted: bool,
}

/// Chave (sem maiúsculas) de um caminho relativo vindo do vigia.
fn key_of(path: &[u16]) -> Vec<Vec<u16>> {
    let names: Vec<Name> = path
        .split(|&u| u == u16::from(b'\\'))
        .filter(|c| !c.is_empty())
        .map(Name::from_utf16)
        .collect();
    path_key(&names)
}

fn ignore_key(root: &Path, repo: &Path) -> Option<Vec<Vec<u16>>> {
    let root = std::fs::canonicalize(root).ok()?;
    let repo = std::fs::canonicalize(repo).ok()?;
    let rel = repo.strip_prefix(&root).ok()?;
    let names: Vec<Name> = rel
        .components()
        .map(|c| Name::from_os(c.as_os_str()))
        .collect();
    (!names.is_empty()).then(|| path_key(&names))
}

struct Runner<'a> {
    catalog: &'a Catalog,
    opts: &'a MonitorOptions,
    stop: &'a AtomicBool,
    notify: &'a mut dyn FnMut(Notice),
    tx: mpsc::Sender<(usize, WatchMessage)>,
    lives: Vec<Live>,
    summary: RunSummary,
}

/// Monitora todas as pastas cadastradas até `stop` ser ligado. Ao parar,
/// os vigias são fechados e cada pasta é marcada como parada normalmente;
/// a fila pendente fica para a próxima execução.
pub fn run(
    catalog: &Catalog,
    opts: &MonitorOptions,
    stop: &AtomicBool,
    notify: &mut dyn FnMut(Notice),
) -> Result<RunSummary, MonitorError> {
    let folders = catalog.monitored_folders()?;
    if folders.is_empty() {
        return Err(MonitorError::Settings(
            "nenhuma pasta monitorada; cadastre uma com `monitor add`".into(),
        ));
    }
    let repos: HashMap<String, String> = catalog
        .repositories()?
        .into_iter()
        .map(|r| (r.id, r.location))
        .collect();
    let now = Instant::now();
    let mut lives = Vec::with_capacity(folders.len());
    for rec in folders {
        let repo_path = PathBuf::from(
            repos
                .get(&rec.repository_id)
                .ok_or(MonitorError::RepositoryUnknown)?,
        );
        let identity = FileIdentity::parse(&rec.root_identity).ok_or_else(|| {
            MonitorError::Settings("identidade da pasta inválida no catálogo".into())
        })?;
        let root = PathBuf::from(&rec.source_path);
        lives.push(Live {
            ignore: ignore_key(&root, &repo_path),
            identity,
            stability: Duration::from_millis(rec.stability_ms),
            max_wait: Duration::from_millis(rec.max_wait_ms),
            reconcile_every: Duration::from_secs(rec.reconcile_interval_s),
            status: MonitorState::Stopped,
            watcher: None,
            first_pending: None,
            last_event: None,
            reconcile_due: true,
            next_reconcile: now,
            retry_at: None,
            retry_vss: false,
            retry_delay: opts.retry_min,
            hold_until: None,
            error_delay: opts.retry_min,
            next_poll: now,
            queue_full_noted: false,
            root,
            repo_path,
            rec,
        });
    }
    let (tx, rx) = mpsc::channel();
    let mut r = Runner {
        catalog,
        opts,
        stop,
        notify,
        tx,
        lives,
        summary: RunSummary::default(),
    };
    let result = r.main_loop(&rx);
    r.shutdown();
    result.map(|()| r.summary)
}

impl Runner<'_> {
    fn main_loop(
        &mut self,
        rx: &mpsc::Receiver<(usize, WatchMessage)>,
    ) -> Result<(), MonitorError> {
        for i in 0..self.lives.len() {
            self.startup(i)?;
        }
        let mut next_beat = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let mut msgs = Vec::new();
            if let Ok(m) = rx.recv_timeout(self.opts.tick) {
                msgs.push(m);
            }
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
            self.handle(msgs)?;
            for i in 0..self.lives.len() {
                if self.stop.load(Ordering::SeqCst) {
                    break;
                }
                self.step(i)?;
            }
            if Instant::now() >= next_beat {
                for l in &self.lives {
                    self.catalog.monitor_heartbeat(&l.rec.id)?;
                }
                next_beat = Instant::now() + self.opts.heartbeat;
            }
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        for l in &mut self.lives {
            if let Some(w) = l.watcher.take() {
                w.stop();
            }
            let _ = self.catalog.close_monitor_gaps(&l.rec.id);
            if let Err(e) = self.catalog.mark_monitor_stopped(&l.rec.id) {
                tracing::error!(code = e.code(), "não foi possível marcar a parada");
            }
        }
    }

    fn folder(&self, i: usize) -> String {
        self.lives[i].rec.source_path.clone()
    }

    fn gap(
        &mut self,
        i: usize,
        started: &str,
        ended: Option<&str>,
        reason: GapReason,
    ) -> Result<(), MonitorError> {
        self.catalog
            .record_monitor_gap(&self.lives[i].rec.id, started, ended, reason)?;
        let folder = self.folder(i);
        (self.notify)(Notice::Gap {
            folder,
            reason,
            since: started.to_owned(),
        });
        Ok(())
    }

    /// Ao iniciar: registra o período em que o monitor esteve desligado e
    /// procura a pasta.
    fn startup(&mut self, i: usize) -> Result<(), MonitorError> {
        let id = self.lives[i].rec.id.clone();
        self.catalog.close_monitor_gaps(&id)?;
        if let Some(since) = self.lives[i].rec.last_alive_at.clone() {
            let reason = if self.lives[i].rec.stopped_cleanly {
                GapReason::Stopped
            } else {
                GapReason::Interrupted
            };
            let now = panda_repository::now_utc();
            self.gap(i, &since, Some(&now), reason)?;
        }
        self.catalog.monitor_heartbeat(&id)?;
        self.poll_root(i)
    }

    /// Procura a pasta: mesma identidade → ativa; outra → recusa; ausente
    /// → indisponível.
    fn poll_root(&mut self, i: usize) -> Result<(), MonitorError> {
        let l = &mut self.lives[i];
        l.next_poll = Instant::now() + self.opts.unavailable_poll;
        match identity_of(&l.root) {
            Ok(id) if id == l.identity => self.activate(i),
            Ok(_) => self.go_mismatch(i),
            Err(e) => self.go_unavailable(i, e.to_string()),
        }
    }

    fn activate(&mut self, i: usize) -> Result<(), MonitorError> {
        if self.lives[i].status == MonitorState::Active && self.lives[i].watcher.is_some() {
            return Ok(());
        }
        let tx = self.tx.clone();
        #[cfg(feature = "fault-injection")]
        let delay = self.opts.watcher_sink_delay;
        let started = DirWatcher::start(&self.lives[i].root, self.opts.watcher_buffer, move |m| {
            let _ = tx.send((i, m));
            #[cfg(feature = "fault-injection")]
            if let Some(d) = delay {
                std::thread::sleep(d);
            }
        });
        match started {
            Ok(w) => {
                let id = self.lives[i].rec.id.clone();
                self.catalog.close_monitor_gaps(&id)?;
                self.catalog
                    .set_monitor_state(&id, MonitorState::Active, None)?;
                let l = &mut self.lives[i];
                l.watcher = Some(w);
                l.status = MonitorState::Active;
                l.reconcile_due = true;
                let folder = self.folder(i);
                (self.notify)(Notice::Watching { folder });
                Ok(())
            }
            Err(e) => self.go_unavailable(i, e.to_string()),
        }
    }

    fn leave(
        &mut self,
        i: usize,
        state: MonitorState,
        reason: GapReason,
        detail: Option<&str>,
    ) -> Result<bool, MonitorError> {
        if let Some(w) = self.lives[i].watcher.take() {
            w.stop();
        }
        let l = &mut self.lives[i];
        l.next_poll = Instant::now() + self.opts.unavailable_poll;
        if l.status == state {
            return Ok(false);
        }
        l.status = state;
        let id = l.rec.id.clone();
        self.catalog.close_monitor_gaps(&id)?;
        self.catalog.set_monitor_state(&id, state, detail)?;
        let now = panda_repository::now_utc();
        self.gap(i, &now, None, reason)?;
        Ok(true)
    }

    fn go_unavailable(&mut self, i: usize, detail: String) -> Result<(), MonitorError> {
        if self.leave(
            i,
            MonitorState::Unavailable,
            GapReason::Unavailable,
            Some(&detail),
        )? {
            let folder = self.folder(i);
            (self.notify)(Notice::Unavailable { folder, detail });
        }
        Ok(())
    }

    fn go_mismatch(&mut self, i: usize) -> Result<(), MonitorError> {
        if self.leave(
            i,
            MonitorState::VolumeMismatch,
            GapReason::VolumeMismatch,
            Some("outro disco ou outra pasta no lugar da monitorada; nada foi gravado"),
        )? {
            let folder = self.folder(i);
            (self.notify)(Notice::VolumeMismatch { folder });
        }
        Ok(())
    }

    /// Grava os avisos na fila (antes de qualquer processamento).
    fn handle(&mut self, msgs: Vec<(usize, WatchMessage)>) -> Result<(), MonitorError> {
        let mut changes: HashMap<usize, Vec<(Vec<u16>, &'static str)>> = HashMap::new();
        let mut failed = Vec::new();
        let now = Instant::now();
        for (i, m) in msgs {
            if i >= self.lives.len() {
                continue;
            }
            match m {
                WatchMessage::Changes(list) => {
                    let ignore = self.lives[i].ignore.clone();
                    let v = changes.entry(i).or_default();
                    for c in list {
                        if let Some(prefix) = &ignore
                            && key_of(&c.path).starts_with(prefix)
                        {
                            continue;
                        }
                        v.push((c.path, c.action.as_str()));
                    }
                }
                WatchMessage::Overflow => {
                    let at = panda_repository::now_utc();
                    self.gap(i, &at, Some(&at), GapReason::Overflow)?;
                    let l = &mut self.lives[i];
                    l.reconcile_due = true;
                    l.last_event = Some(now);
                    l.first_pending.get_or_insert(now);
                }
                WatchMessage::Failed(code) => failed.push((i, code)),
            }
        }
        let mut persisted = false;
        for (i, list) in changes {
            if list.is_empty() {
                continue;
            }
            let id = self.lives[i].rec.id.clone();
            let out = self
                .catalog
                .enqueue_monitor_events(&id, &list, self.opts.queue_limit)?;
            persisted |= out.stored > 0;
            self.summary.events_stored += out.stored;
            self.summary.events_rejected += out.rejected;
            if out.rejected > 0 && !self.lives[i].queue_full_noted {
                let at = panda_repository::now_utc();
                self.gap(i, &at, Some(&at), GapReason::QueueFull)?;
                self.lives[i].queue_full_noted = true;
            }
            let l = &mut self.lives[i];
            if out.rejected > 0 {
                l.reconcile_due = true;
            }
            l.last_event = Some(now);
            l.first_pending.get_or_insert(now);
        }
        if persisted {
            self.opts.crash_if(Point::EventsPersisted);
        }
        for (i, code) in failed {
            if let Some(w) = self.lives[i].watcher.take() {
                w.stop();
            }
            match identity_of(&self.lives[i].root) {
                Ok(id) if id == self.lives[i].identity => {
                    // A pasta continua lá: lacuna pontual e vigia de novo.
                    let at = panda_repository::now_utc();
                    self.gap(i, &at, Some(&at), GapReason::WatcherFailed)?;
                    tracing::warn!(code, "vigia parou; reiniciando");
                    self.lives[i].status = MonitorState::Stopped;
                    self.activate(i)?;
                }
                Ok(_) => self.go_mismatch(i)?,
                Err(e) => self.go_unavailable(i, e.to_string())?,
            }
        }
        Ok(())
    }

    fn step(&mut self, i: usize) -> Result<(), MonitorError> {
        let now = Instant::now();
        let l = &self.lives[i];
        match l.status {
            MonitorState::Unavailable | MonitorState::VolumeMismatch => {
                if now >= l.next_poll {
                    self.poll_root(i)?;
                }
                Ok(())
            }
            MonitorState::Stopped => Ok(()),
            MonitorState::Active => {
                // A pasta renomeada/movida continua sendo vigiada no lugar
                // novo, e uma letra desmapeada não derruba o vigia: confere
                // de tempos em tempos se o caminho ainda é a mesma pasta.
                if now >= l.next_poll {
                    self.lives[i].next_poll = now + self.opts.unavailable_poll;
                    match identity_of(&self.lives[i].root) {
                        Ok(id) if id == self.lives[i].identity => {}
                        Ok(_) => return self.go_mismatch(i),
                        Err(e) => return self.go_unavailable(i, e.to_string()),
                    }
                }
                let l = &self.lives[i];
                if l.hold_until.is_some_and(|t| now < t) {
                    return Ok(());
                }
                let quiet = l.last_event.is_none_or(|t| now - t >= l.stability);
                let overdue = l.first_pending.is_some_and(|t| now - t >= l.max_wait);
                let wanted = l.reconcile_due || l.first_pending.is_some();
                let due = (wanted && (quiet || overdue))
                    || (quiet && l.retry_at.is_some_and(|t| now >= t))
                    || now >= l.next_reconcile;
                if due {
                    self.cycle(i)?;
                }
                Ok(())
            }
        }
    }

    fn error(&mut self, i: usize, code: &'static str, message: String) -> Result<(), MonitorError> {
        self.summary.errors += 1;
        let l = &mut self.lives[i];
        l.hold_until = Some(Instant::now() + l.error_delay);
        let after = l.error_delay;
        l.error_delay = (l.error_delay * 2).min(self.opts.retry_max);
        l.reconcile_due = true;
        let id = l.rec.id.clone();
        self.catalog.set_monitor_state(
            &id,
            MonitorState::Active,
            Some(&format!("{code}: {message}")),
        )?;
        let folder = self.folder(i);
        tracing::error!(code, "ciclo de monitoramento falhou");
        (self.notify)(Notice::Error {
            folder: folder.clone(),
            code,
            message,
        });
        (self.notify)(Notice::RetryScheduled { folder, after });
        Ok(())
    }

    /// Um ciclo: confere a pasta contra o último snapshot e grava um novo
    /// se algo mudou. A fila só é limpa depois.
    fn cycle(&mut self, i: usize) -> Result<(), MonitorError> {
        let (root, identity, repo_path, id) = {
            let l = &self.lives[i];
            (
                l.root.clone(),
                l.identity,
                l.repo_path.clone(),
                l.rec.id.clone(),
            )
        };
        match identity_of(&root) {
            Ok(got) if got == identity => {}
            Ok(_) => return self.go_mismatch(i),
            Err(e) => return self.go_unavailable(i, e.to_string()),
        }
        self.summary.cycles += 1;
        let watermark = self.catalog.monitor_event_watermark(&id)?;
        let dirty: HashSet<Vec<Vec<u16>>> = match watermark {
            Some(w) => self
                .catalog
                .monitor_events_up_to(&id, w)?
                .iter()
                .map(|e| key_of(&e.path))
                .collect(),
            None => HashSet::new(),
        };
        let creds = self
            .opts
            .credentials
            .get(&repo_path)
            .cloned()
            .unwrap_or_default();
        let mut repo = match open_repository_with(self.catalog, &repo_path, &creds) {
            Ok(o) => o.repo,
            Err(e) if e.code() == "repo.busy" => {
                self.lives[i].hold_until = Some(Instant::now() + self.opts.busy_retry);
                return Ok(());
            }
            Err(e) => return self.error(i, e.code(), e.to_string()),
        };
        // O repositório nesse local precisa ser o mesmo cadastrado (um
        // cabeçalho trocado por outro id não recebe os backups).
        if repo.id() != self.lives[i].rec.repository_id {
            return self.error(
                i,
                "monitor.repository_replaced",
                format!(
                    "o repositório em {} não é mais o cadastrado para esta pasta; nada foi gravado",
                    repo_path.display()
                ),
            );
        }
        let base = match self.lives[i].rec.last_snapshot_id.clone() {
            Some(s) => match repo.read_snapshot(&s) {
                Ok((_, m)) => Some(m),
                Err(e) => {
                    tracing::warn!(code = e.code(), "snapshot-base ilegível; backup completo");
                    None
                }
            },
            None => None,
        };
        let vss = match self.opts.vss {
            VssMode::Auto if !self.lives[i].retry_vss => VssMode::Never,
            m => m,
        };
        let req = FolderBackup {
            folder: &root,
            base: base.as_ref(),
            dirty: &dirty,
            expected_root: Some(identity),
            only_if_changed: base.is_some(),
            stop: Some(self.stop),
            vss,
        };
        let result = backup_folder(self.catalog, &mut repo, &req, &self.opts.app_version);
        drop(repo);
        let folder = self.folder(i);
        let outcome = match result {
            Ok(r) => r,
            Err(EngineError::Cancelled) => return Ok(()),
            Err(EngineError::SourceReplaced) => return self.go_mismatch(i),
            Err(e) => {
                // A pasta sumiu no meio?
                if let Err(io) = identity_of(&root) {
                    return self.go_unavailable(i, io.to_string());
                }
                return self.error(i, e.code(), e.to_string());
            }
        };
        let snapshot = match &outcome {
            FolderBackupResult::Committed(o) => {
                self.opts.crash_if(Point::SnapshotCommitted);
                Some(o.snapshot_id.clone())
            }
            FolderBackupResult::Unchanged { .. } => None,
        };
        self.catalog
            .finish_monitor_cycle(&id, snapshot.as_deref(), watermark)?;
        self.opts.crash_if(Point::CycleFinished);
        if vss != VssMode::Never {
            let report = match &outcome {
                FolderBackupResult::Committed(o) => &o.vss,
                FolderBackupResult::Unchanged { vss, .. } => vss,
            };
            let detail = if report.used {
                (!report.writer_problems.is_empty()).then(|| report.writer_problems.join("; "))
            } else {
                report.not_used_reason.clone()
            };
            (self.notify)(Notice::Vss {
                folder: folder.clone(),
                used: report.used,
                detail,
            });
        }
        match &outcome {
            FolderBackupResult::Committed(o) => {
                self.summary.snapshots += 1;
                (self.notify)(Notice::Committed {
                    folder: folder.clone(),
                    snapshot_id: o.snapshot_id.clone(),
                    files: o.files,
                    unchanged: o.unchanged_files,
                    kept_previous: o.kept_previous,
                    skipped: o.skipped.len(),
                });
            }
            FolderBackupResult::Unchanged { files, .. } => {
                self.summary.unchanged += 1;
                (self.notify)(Notice::Unchanged {
                    folder: folder.clone(),
                    files: *files,
                });
            }
        }
        let still_pending = self.catalog.monitor_event_watermark(&id)?.is_some();
        self.catalog
            .set_monitor_state(&id, MonitorState::Active, None)?;
        let now = Instant::now();
        let retry = outcome.retry_suggested();
        let retry_vss = retry && outcome.vss_would_help();
        let l = &mut self.lives[i];
        if let Some(s) = snapshot {
            l.rec.last_snapshot_id = Some(s);
        }
        l.reconcile_due = false;
        l.queue_full_noted = false;
        l.next_reconcile = now + l.reconcile_every;
        l.hold_until = None;
        l.error_delay = self.opts.retry_min;
        l.first_pending = still_pending.then_some(now);
        l.retry_vss = retry_vss;
        if retry {
            l.retry_at = Some(now + l.retry_delay);
            let after = l.retry_delay;
            l.retry_delay = (l.retry_delay * 2).min(self.opts.retry_max);
            (self.notify)(Notice::RetryScheduled { folder, after });
        } else {
            l.retry_at = None;
            l.retry_delay = self.opts.retry_min;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_paths_become_case_insensitive_keys() {
        let k = key_of(&"Docs\\Sub\\ação.TXT".encode_utf16().collect::<Vec<_>>());
        let k2 = key_of(&"docs\\SUB\\AÇÃO.txt".encode_utf16().collect::<Vec<_>>());
        assert_eq!(k.len(), 3);
        assert_eq!(k, k2);
        // Surrogate isolado não quebra a chave.
        assert_eq!(key_of(&[0x61, 0xD800]).len(), 1);
    }
}
