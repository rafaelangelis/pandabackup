#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use panda_catalog::{Catalog, CatalogPaths};
use panda_monitor::{FolderSettings, MonitorOptions, Notice, RunSummary};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const APP: &str = "0.1.0-test";

pub fn catalog(base: &Path) -> Catalog {
    Catalog::open_or_create(&CatalogPaths::in_dir(base.join("catalog")), APP)
        .unwrap()
        .0
}

/// Tempos curtos para os testes.
pub fn fast_settings() -> FolderSettings {
    FolderSettings {
        stability: Duration::from_millis(300),
        max_wait: Duration::from_secs(3),
        reconcile_interval: Duration::from_secs(600),
    }
}

pub fn fast_options() -> MonitorOptions {
    let mut o = MonitorOptions::new(APP);
    o.tick = Duration::from_millis(50);
    o.heartbeat = Duration::from_millis(200);
    o.unavailable_poll = Duration::from_millis(300);
    o.busy_retry = Duration::from_millis(200);
    o.retry_min = Duration::from_millis(400);
    o.retry_max = Duration::from_secs(2);
    o
}

/// Pasta de teste: `catalog\`, `repo\`, `origem\`.
pub struct Env {
    pub dir: tempfile::TempDir,
}

impl Env {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("catalog")).unwrap();
        std::fs::create_dir(dir.path().join("origem")).unwrap();
        let env = Self { dir };
        let cat = catalog(env.base());
        panda_engine::init_repository(&cat, &env.repo(), APP).unwrap();
        env
    }

    pub fn base(&self) -> &Path {
        self.dir.path()
    }

    pub fn repo(&self) -> PathBuf {
        self.base().join("repo")
    }

    pub fn src(&self) -> PathBuf {
        self.base().join("origem")
    }

    pub fn add(&self, folder: &Path) -> String {
        let cat = catalog(self.base());
        panda_monitor::add_folder(&cat, &self.repo(), folder, fast_settings(), None)
            .unwrap()
            .id
    }
}

pub type Notices = Arc<Mutex<Vec<Notice>>>;

/// Monitor rodando numa thread (com catálogo próprio, como outro
/// processo faria).
pub struct Running {
    pub notices: Notices,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<RunSummary>>,
}

impl Running {
    pub fn start(base: &Path, opts: MonitorOptions) -> Self {
        let notices: Notices = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (n, s, b) = (Arc::clone(&notices), Arc::clone(&stop), base.to_path_buf());
        let handle = std::thread::spawn(move || {
            let cat = catalog(&b);
            panda_monitor::run(&cat, &opts, &s, &mut |x| n.lock().unwrap().push(x)).unwrap()
        });
        Self {
            notices,
            stop,
            handle: Some(handle),
        }
    }

    pub fn count(&self, f: impl Fn(&Notice) -> bool) -> usize {
        self.notices.lock().unwrap().iter().filter(|n| f(n)).count()
    }

    /// Espera até `cond` (sobre os avisos) ou falha depois de 30 s.
    pub fn wait(&self, what: &str, cond: impl Fn(&[Notice]) -> bool) {
        self.wait_up_to(what, Duration::from_secs(30), cond);
    }

    /// Como `wait`, com prazo próprio (testes que gravam muitos arquivos:
    /// cada objeto é gravado com flush, e o runner do CI é mais lento).
    pub fn wait_up_to(&self, what: &str, limit: Duration, cond: impl Fn(&[Notice]) -> bool) {
        let t = Instant::now();
        while t.elapsed() < limit {
            if cond(&self.notices.lock().unwrap()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "tempo esgotado esperando: {what}\navisos: {:#?}",
            self.notices.lock().unwrap()
        );
    }

    /// Espera o próximo ciclo concluído (gravado ou sem alterações) depois
    /// dos que já aconteceram.
    pub fn wait_cycle(&self, what: &str) -> Notice {
        let before = self.count(is_cycle);
        self.wait(what, |n| n.iter().filter(|x| is_cycle(x)).count() > before);
        self.notices
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|x| is_cycle(x))
            .cloned()
            .unwrap()
    }

    pub fn stop(mut self) -> RunSummary {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.take().unwrap().join().unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn is_cycle(n: &Notice) -> bool {
    matches!(n, Notice::Committed { .. } | Notice::Unchanged { .. })
}

pub fn last_committed(notices: &Notices) -> Option<String> {
    notices.lock().unwrap().iter().rev().find_map(|n| match n {
        Notice::Committed { snapshot_id, .. } => Some(snapshot_id.clone()),
        _ => None,
    })
}

/// Conteúdo de uma árvore (pastas = None).
pub fn contents(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                stack.push(p);
                out.insert(rel, None);
            } else {
                out.insert(rel, Some(std::fs::read(&p).unwrap()));
            }
        }
    }
    out
}

/// Restaura `snapshot` em `dest` e devolve o conteúdo restaurado.
pub fn restored(base: &Path, snapshot: &str, dest: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let cat = catalog(base);
    let opened = panda_engine::open_repository(&cat, &base.join("repo")).unwrap();
    panda_engine::restore_snapshot(
        &cat,
        &opened.repo,
        &panda_restore::RestoreRequest {
            snapshot_id: snapshot,
            destination: dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    contents(dest)
}
