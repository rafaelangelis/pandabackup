//! Laço do monitoramento: recebe avisos dos vigias, grava na fila,
//! decide quando rodar um ciclo e trata pastas que somem e voltam.

use crate::MonitorError;
use panda_catalog::{
    AlertKind, Catalog, GapReason, JournalCycle, MonitorState, MonitoredFolder, PauseReason,
};
use panda_engine::activity::{ActivityExclusions, Thresholds, assess};
use panda_engine::journal::{self, FullReason, JournalCursor};
use panda_engine::{
    EngineError, FolderBackup, FolderBackupResult, VssMode, backup_folder, open_repository_with,
    security,
};
use panda_fs_windows::identity::{FileIdentity, identity_of};
use panda_fs_windows::medium::{Medium, medium_of};
use panda_fs_windows::watch::{DEFAULT_BUFFER_BYTES, DirWatcher, WatchMessage};
use panda_repository::format::path_key;
use panda_repository::{Id, Name, RepoError};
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
    /// Alerta de atividade gravado (com a pausa); o ciclo ainda não fechou.
    AlertRecorded,
}

#[cfg(feature = "fault-injection")]
impl CrashPoint {
    pub const ALL: [Self; 4] = [
        Self::EventsPersisted,
        Self::SnapshotCommitted,
        Self::CycleFinished,
        Self::AlertRecorded,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::EventsPersisted => "events_persisted",
            Self::SnapshotCommitted => "snapshot_committed",
            Self::CycleFinished => "cycle_finished",
            Self::AlertRecorded => "alert_recorded",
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
    /// De quanto em quanto tempo a pausa de cada pasta é relida (a CLI
    /// pausa e retoma em outro processo).
    pub pause_poll: Duration,
    /// Silêncio, depois de arquivos do repositório mudarem ou sumirem,
    /// antes de conferi-los (Fase 11).
    pub repo_check_delay: Duration,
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
    /// Registros do USN Journal lidos por ciclo, no máximo (além disso:
    /// conferência completa).
    pub journal_max_records: u64,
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
            pause_poll: Duration::from_secs(5),
            repo_check_delay: Duration::from_secs(2),
            retry_min: Duration::from_secs(30),
            retry_max: Duration::from_secs(15 * 60),
            credentials: HashMap::new(),
            vss: VssMode::Never,
            journal_max_records: journal::DEFAULT_MAX_RECORDS,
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
    AlertRecorded,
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
    /// Como o ciclo olhou a pasta: só o que o journal apontou, ou inteira
    /// (com o motivo).
    Scan {
        folder: String,
        by_journal: bool,
        listed_dirs: u64,
        records: u64,
        /// Motivo da conferência completa, para exibição.
        reason: Option<String>,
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
    /// Atividade suspeita numa pasta, ou dano no repositório (Fase 11).
    Alert {
        /// `None` = alerta do repositório.
        folder: Option<String>,
        alert_id: String,
        kind: AlertKind,
        reasons: Vec<String>,
    },
    /// Pasta pausada: os avisos continuam na fila, sem backup.
    Paused {
        folder: String,
        reason: PauseReason,
    },
    Resumed {
        folder: String,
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
    /// O próximo ciclo confere a pasta inteira mesmo com o journal (a
    /// pasta voltou depois de sumir: o disco pode ter sido mexido em
    /// outro computador, fora deste journal).
    full_due: bool,
    next_reconcile: Instant,
    retry_at: Option<Instant>,
    /// A nova tentativa agendada é de itens que a cópia de sombra leria.
    retry_vss: bool,
    retry_delay: Duration,
    hold_until: Option<Instant>,
    error_delay: Duration,
    next_poll: Instant,
    queue_full_noted: bool,
    /// Pausada (manual ou por alerta): sem ciclos.
    paused: bool,
    next_pause_check: Instant,
}

/// Vigia da pasta de um repositório: arquivos de `objects\`, `manifests\`
/// e `commits\` não mudam depois de gravados, e só a coleta os apaga.
/// Mudança ou sumiço dispara uma conferência (Fase 11).
struct RepoWatch {
    path: PathBuf,
    watcher: Option<DirWatcher>,
    /// Objetos alterados ou apagados (nome = identificador).
    touched: HashSet<String>,
    /// Commits/manifests tocados ou eventos perdidos: abrir e sincronizar.
    dirty: bool,
    last_event: Option<Instant>,
    hold_until: Option<Instant>,
    next_start: Instant,
    /// Até quando avisos de "alterado" são das gravações do próprio
    /// monitor (arquivo novo sendo escrito): ignorados. Sumiço e
    /// renomeação nunca são ignorados.
    own_until: Option<Instant>,
    /// Aberturas seguidas que falharam (sem ser "ocupado").
    open_failures: u32,
}

/// Aberturas seguidas que falham antes de virar alerta (uma pasta de rede
/// que cai por segundos não é ataque).
const OPEN_FAILURES_BEFORE_ALERT: u32 = 3;

/// O que um aviso do vigia do repositório pede.
fn repo_touch(path: &[u16], action: &str) -> Option<Option<String>> {
    if !matches!(action, "removed" | "modified" | "renamed_old") {
        return None;
    }
    let text = String::from_utf16_lossy(path);
    let parts: Vec<&str> = text.split('\\').filter(|c| !c.is_empty()).collect();
    let first = parts.first().map(|c| c.to_ascii_lowercase());
    match (first.as_deref(), parts.len()) {
        // Formato 4: pacotes no lugar dos objetos (o nome diz qual é qual
        // pelo formato do repositório).
        (Some("objects" | "packs"), 3) => Some(Some(parts[2].to_owned())),
        // A pasta de um prefixo "alterada" = um arquivo dentro dela mudou
        // (o aviso do arquivo vem junto); sumida ou renomeada = sincronizar.
        (Some("objects" | "packs"), 2) if action == "modified" => None,
        (Some("objects" | "manifests" | "commits" | "keys" | "packs" | "index"), _) => Some(None),
        // Cabeçalho e chave do índice (formato 2); o lock muda sempre.
        (Some(name), 1)
            if name.eq_ignore_ascii_case(panda_repository::HEADER_FILE)
                || name.eq_ignore_ascii_case(panda_repository::KEY_FILE) =>
        {
            Some(None)
        }
        _ => None,
    }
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
    repos: Vec<RepoWatch>,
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
            // O primeiro ciclo (ao iniciar) usa o journal se puder; a
            // conferência completa periódica vem um intervalo depois.
            reconcile_due: true,
            // Disco removível: pode ter sido mexido em outro computador
            // enquanto o monitor estava desligado; o primeiro ciclo
            // confere tudo.
            full_due: medium_of(&root) == Medium::Removable,
            next_reconcile: now + Duration::from_secs(rec.reconcile_interval_s),
            retry_at: None,
            retry_vss: false,
            retry_delay: opts.retry_min,
            hold_until: None,
            error_delay: opts.retry_min,
            next_poll: now,
            queue_full_noted: false,
            paused: false,
            next_pause_check: now,
            root,
            repo_path,
            rec,
        });
    }
    let mut repo_paths: Vec<PathBuf> = Vec::new();
    for l in &lives {
        if !repo_paths.contains(&l.repo_path) {
            repo_paths.push(l.repo_path.clone());
        }
    }
    let repos = repo_paths
        .into_iter()
        .map(|path| RepoWatch {
            path,
            watcher: None,
            touched: HashSet::new(),
            dirty: false,
            last_event: None,
            hold_until: None,
            next_start: now,
            own_until: None,
            open_failures: 0,
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    let mut r = Runner {
        catalog,
        opts,
        stop,
        notify,
        tx,
        lives,
        repos,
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
        for r in 0..self.repos.len() {
            self.start_repo_watch(r);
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
            for r in 0..self.repos.len() {
                if self.stop.load(Ordering::SeqCst) {
                    break;
                }
                self.step_repo(r)?;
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
        for w in &mut self.repos {
            if let Some(watcher) = w.watcher.take() {
                watcher.stop();
            }
        }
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
        self.poll_root(i)?;
        self.refresh_pause(i)?;
        Ok(())
    }

    /// Relê a pausa da pasta (a CLI pausa e retoma em outro processo).
    /// Devolve se está pausada.
    fn refresh_pause(&mut self, i: usize) -> Result<bool, MonitorError> {
        let id = self.lives[i].rec.id.clone();
        let p = self.catalog.folder_pause(&id)?;
        self.lives[i].next_pause_check = Instant::now() + self.opts.pause_poll;
        let paused = p.is_some();
        if paused != self.lives[i].paused {
            self.lives[i].paused = paused;
            let folder = self.folder(i);
            match p {
                Some(p) => (self.notify)(Notice::Paused {
                    folder,
                    reason: p.reason,
                }),
                None => {
                    // A fila acumulada vira backup na retomada.
                    self.lives[i].reconcile_due = true;
                    (self.notify)(Notice::Resumed { folder });
                }
            }
        }
        Ok(paused)
    }

    fn notify_repo_alert(&mut self, alert_id: &str, reasons: Vec<String>) {
        (self.notify)(Notice::Alert {
            folder: None,
            alert_id: alert_id.to_owned(),
            kind: AlertKind::Repository,
            reasons,
        });
    }

    /// O repositório parou de abrir depois de avisos na pasta dele
    /// (cabeçalho, chaves ou a pasta apagados ou cifrados): alerta.
    fn repo_unopenable(&mut self, path: &Path, code: &str, msg: &str) -> Result<(), MonitorError> {
        let Some(repo_id) = self
            .lives
            .iter()
            .find(|l| l.repo_path == path)
            .map(|l| l.rec.repository_id.clone())
        else {
            return Ok(());
        };
        let files = [(
            "(repositório)".to_owned(),
            format!("o repositório não abre mais [{code}]: {msg}"),
        )];
        if let Some(a) = security::record_repository_alert(self.catalog, &repo_id, &[], &files)? {
            self.notify_repo_alert(&a.id, vec![format!("o repositório não abre mais [{code}]")]);
        }
        Ok(())
    }

    fn start_repo_watch(&mut self, r: usize) {
        let base = self.lives.len();
        let tx = self.tx.clone();
        let w = &mut self.repos[r];
        if w.watcher.is_some() {
            return;
        }
        match DirWatcher::start(&w.path, self.opts.watcher_buffer, move |m| {
            let _ = tx.send((base + r, m));
        }) {
            Ok(watcher) => {
                w.watcher = Some(watcher);
                // Pode ter mudado algo enquanto ninguém vigiava.
                w.dirty = true;
            }
            Err(e) => {
                w.next_start = Instant::now() + self.opts.unavailable_poll;
                tracing::warn!(error = %e, "pasta do repositório não pôde ser vigiada; nova tentativa");
            }
        }
    }

    fn step_repo(&mut self, r: usize) -> Result<(), MonitorError> {
        let now = Instant::now();
        if self.repos[r].watcher.is_none() && now >= self.repos[r].next_start {
            self.start_repo_watch(r);
        }
        let w = &self.repos[r];
        let pending = w.dirty || !w.touched.is_empty();
        let waiting = w.hold_until.is_some_and(|t| now < t)
            || w.last_event
                .is_some_and(|t| now - t < self.opts.repo_check_delay);
        if !pending || waiting {
            return Ok(());
        }
        self.check_repo(r)
    }

    /// Abre o repositório (a sincronização acusa snapshot que passou a ter
    /// problema) e confere os objetos tocados.
    fn check_repo(&mut self, r: usize) -> Result<(), MonitorError> {
        let path = self.repos[r].path.clone();
        let creds = self
            .opts
            .credentials
            .get(&path)
            .cloned()
            .unwrap_or_default();
        let opened = match open_repository_with(self.catalog, &path, &creds) {
            Ok(o) => {
                self.repos[r].open_failures = 0;
                o
            }
            Err(e) if e.code() == "repo.busy" => {
                self.repos[r].hold_until = Some(Instant::now() + self.opts.busy_retry);
                return Ok(());
            }
            Err(e) => {
                tracing::warn!(
                    code = e.code(),
                    "conferência do repositório falhou; nova tentativa"
                );
                let w = &mut self.repos[r];
                w.open_failures += 1;
                w.hold_until = Some(Instant::now() + self.opts.retry_min);
                if w.open_failures == OPEN_FAILURES_BEFORE_ALERT {
                    self.repo_unopenable(&path, e.code(), &e.to_string())?;
                }
                return Ok(());
            }
        };
        if let Some(a) = opened.sync.alert_id.clone() {
            let n = opened.sync.newly_damaged.len();
            self.notify_repo_alert(&a, vec![format!("{n} snapshot(s) passaram a ter problema")]);
        }
        let touched = std::mem::take(&mut self.repos[r].touched);
        let mut bad = Vec::new();
        let mut retry = HashSet::new();
        let packed = opened.repo.header().is_packed();
        for name in touched {
            let Some(id) = Id::parse(&name) else { continue };
            let checked = if packed {
                opened.repo.check_pack_file(id)
            } else {
                opened.repo.check_object_file(id)
            };
            match checked {
                // Sumiço: a sincronização já conferiu quem usa o objeto (a
                // coleta apaga os que ninguém usa).
                Ok(()) | Err(RepoError::ObjectMissing(_)) => {}
                Err(RepoError::ObjectCorrupt(_)) => bad.push((
                    format!("objects\\{}\\{name}", &name[..2]),
                    "objeto alterado: o conteúdo não confere com o nome".to_owned(),
                )),
                Err(RepoError::PackCorrupt(_)) => bad.push((
                    format!("packs\\{}\\{name}", &name[..2]),
                    "pacote alterado: o conteúdo não confere com o nome ou com a chave".to_owned(),
                )),
                Err(e) => {
                    tracing::warn!(code = e.code(), "objeto ilegível agora; nova tentativa");
                    retry.insert(name);
                }
            }
        }
        let w = &mut self.repos[r];
        w.dirty = false;
        if !retry.is_empty() {
            w.touched = retry;
            w.hold_until = Some(Instant::now() + self.opts.retry_min);
        }
        if let Some(a) =
            security::record_repository_alert(self.catalog, opened.repo.id(), &[], &bad)?
        {
            let n = bad.len();
            self.notify_repo_alert(
                &a.id,
                vec![format!("{n} arquivo(s) do repositório alterado(s)")],
            );
        }
        Ok(())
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
                if matches!(
                    self.lives[i].status,
                    MonitorState::Unavailable | MonitorState::VolumeMismatch
                ) {
                    self.lives[i].full_due = true;
                }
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
                let Some(w) = self.repos.get_mut(i - self.lives.len()) else {
                    continue;
                };
                match m {
                    WatchMessage::Changes(list) => {
                        let own = w.own_until.is_some_and(|t| now < t);
                        for c in list {
                            if own && c.action.as_str() == "modified" {
                                continue;
                            }
                            match repo_touch(&c.path, c.action.as_str()) {
                                Some(Some(name)) => {
                                    w.touched.insert(name);
                                }
                                Some(None) => w.dirty = true,
                                None => continue,
                            }
                            w.last_event = Some(now);
                        }
                    }
                    WatchMessage::Overflow => {
                        w.dirty = true;
                        w.last_event = Some(now);
                    }
                    WatchMessage::Failed(code) => {
                        if let Some(watcher) = w.watcher.take() {
                            watcher.stop();
                        }
                        w.dirty = true;
                        w.next_start = now;
                        tracing::warn!(code, "vigia do repositório parou; reiniciando");
                    }
                }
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
                if now >= self.lives[i].next_pause_check {
                    self.refresh_pause(i)?;
                }
                let l = &self.lives[i];
                if l.paused || l.hold_until.is_some_and(|t| now < t) {
                    return Ok(());
                }
                let quiet = l.last_event.is_none_or(|t| now - t >= l.stability);
                let overdue = l.first_pending.is_some_and(|t| now - t >= l.max_wait);
                let wanted = l.reconcile_due || l.first_pending.is_some();
                let due = (wanted && (quiet || overdue))
                    || (quiet && l.retry_at.is_some_and(|t| now >= t))
                    || now >= l.next_reconcile;
                if due {
                    let full = if now >= self.lives[i].next_reconcile {
                        Some(FullReason::Periodic)
                    } else if self.lives[i].full_due {
                        Some(FullReason::Reconnected)
                    } else {
                        None
                    };
                    let r = self.cycle(i, full);
                    // Os avisos das gravações deste ciclo chegam depois dele.
                    let path = self.lives[i].repo_path.clone();
                    let until = Instant::now() + self.opts.repo_check_delay;
                    if let Some(w) = self.repos.iter_mut().find(|w| w.path == path) {
                        w.own_until = Some(until);
                    }
                    r?;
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
    fn cycle(&mut self, i: usize, force_full: Option<FullReason>) -> Result<(), MonitorError> {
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
        // Pausada agora há pouco (outro processo)?
        if self.refresh_pause(i)? {
            return Ok(());
        }
        self.summary.cycles += 1;
        let sec = self.catalog.folder_security(&id)?;
        let exclusions =
            ActivityExclusions::new(&sec.excluded_extensions, &sec.excluded_subfolders);
        let thresholds = Thresholds::for_sensitivity(sec.sensitivity);
        let watermark = self.catalog.monitor_event_watermark(&id)?;
        let mut dirty: HashSet<Vec<Vec<u16>>> = match watermark {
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
            Ok(o) => {
                if let Some(a) = &o.sync.alert_id {
                    let n = o.sync.newly_damaged.len();
                    self.notify_repo_alert(
                        a,
                        vec![format!("{n} snapshot(s) passaram a ter problema")],
                    );
                }
                o.repo
            }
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
        let base_committed_at = match &self.lives[i].rec.last_snapshot_id {
            Some(s) => self.catalog.snapshot(s)?.and_then(|r| r.committed_at),
            None => None,
        };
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
        // USN Journal (ADR-033): a posição só vale com o snapshot-base com
        // que foi gravada. Lida antes de percorrer a pasta.
        let cursor = match self.catalog.monitor_journal(&id)? {
            Some(j)
                if base.is_some() && j.base_snapshot_id == self.lives[i].rec.last_snapshot_id =>
            {
                j.position.map(|(journal_id, next_usn)| JournalCursor {
                    journal_id,
                    next_usn,
                })
            }
            _ => None,
        };
        let plan = journal::plan(
            &root,
            identity.file_id,
            base.as_ref(),
            cursor,
            self.opts.journal_max_records,
        );
        let (scope, full_reason) = match plan.scope.clone() {
            Ok(mut s) if force_full.is_none() && vss == VssMode::Never => {
                // Avisos do vigia entram também (o item e a pasta dele).
                for k in &dirty {
                    s.add_watched(k);
                }
                (Some(s), None)
            }
            Ok(s) => {
                // Conferência completa, mas o que o journal viu mudar é
                // relido mesmo com tamanho e datas iguais.
                dirty.extend(s.items);
                (None, Some(force_full.unwrap_or(FullReason::ShadowCopy)))
            }
            Err(r) => (None, Some(r)),
        };
        let req = FolderBackup {
            folder: &root,
            base: base.as_ref(),
            dirty: &dirty,
            expected_root: Some(identity),
            only_if_changed: base.is_some(),
            stop: Some(self.stop),
            vss,
            activity: Some(&exclusions),
            scope: scope.as_ref(),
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
        // Atividade suspeita: alerta, pausa e fechamento do ciclo numa
        // transação só.
        let mut alert = None;
        if let FolderBackupResult::Committed(o) = &outcome
            && let Some(signals) = &o.activity
        {
            let a = assess(signals, thresholds);
            if a.suspicious {
                let repo_id = self.lives[i].rec.repository_id.clone();
                match security::record_activity_alert(
                    self.catalog,
                    &repo_id,
                    &id,
                    &folder,
                    &o.snapshot_id,
                    base_committed_at.as_deref(),
                    watermark,
                    &a,
                ) {
                    Ok(opened) => {
                        self.opts.crash_if(Point::AlertRecorded);
                        alert = Some((opened.id, a.reasons));
                    }
                    Err(e) => return self.error(i, e.code(), e.to_string()),
                }
            }
        }
        let listed_dirs = match &outcome {
            FolderBackupResult::Committed(o) => o.listed_directories,
            FolderBackupResult::Unchanged {
                listed_directories, ..
            } => *listed_directories,
        };
        if alert.is_none() {
            let journal_cycle = JournalCycle {
                position: plan.next.map(|c| (c.journal_id, c.next_usn)),
                by_journal: scope.is_some(),
                reason: full_reason.as_ref().map(|r| r.code().to_owned()),
                records: plan.records,
                listed_dirs,
            };
            self.catalog.finish_monitor_cycle(
                &id,
                snapshot.as_deref(),
                watermark,
                Some(&journal_cycle),
            )?;
            self.opts.crash_if(Point::CycleFinished);
        }
        (self.notify)(Notice::Scan {
            folder: folder.clone(),
            by_journal: scope.is_some(),
            listed_dirs,
            records: plan.records,
            reason: full_reason.as_ref().map(FullReason::describe),
        });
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
        if let Some((alert_id, reasons)) = alert {
            l.paused = true;
            (self.notify)(Notice::Alert {
                folder: Some(folder.clone()),
                alert_id,
                kind: AlertKind::Activity,
                reasons,
            });
            (self.notify)(Notice::Paused {
                folder,
                reason: PauseReason::Alert,
            });
            return Ok(());
        }
        l.reconcile_due = false;
        l.full_due = false;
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

    #[test]
    fn packs_and_index_files_are_watched_like_objects() {
        let w = |p: &str, a: &str| repo_touch(&p.encode_utf16().collect::<Vec<_>>(), a);
        let id = "ab".to_owned() + &"0".repeat(62);
        // Arquivo de objeto ou de pacote: conferido pelo nome.
        assert_eq!(
            w(&format!("objects\\ab\\{id}"), "modified"),
            Some(Some(id.clone()))
        );
        assert_eq!(
            w(&format!("packs\\ab\\{id}"), "modified"),
            Some(Some(id.clone()))
        );
        assert_eq!(
            w(&format!("packs\\ab\\{id}"), "removed"),
            Some(Some(id.clone()))
        );
        // Pasta de prefixo "alterada": o aviso do arquivo vem junto.
        assert_eq!(w("packs\\ab", "modified"), None);
        // Índice e pastas sumidas: sincronizar.
        assert_eq!(w(&format!("index\\{id}"), "removed"), Some(None));
        assert_eq!(w("packs\\ab", "removed"), Some(None));
        // Criação não interessa; tmp e lock também não.
        assert_eq!(w(&format!("packs\\ab\\{id}"), "added"), None);
        assert_eq!(w("tmp\\x.tmp", "modified"), None);
    }
}
