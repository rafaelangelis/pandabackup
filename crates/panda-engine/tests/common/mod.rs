#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

pub mod lab;

use panda_catalog::{Catalog, CatalogPaths};
use std::path::{Path, PathBuf};

pub const APP: &str = "0.1.0-test";

/// Pasta de teste com `catalog\`, `repo\` e `origem\`.
pub struct Env {
    pub dir: tempfile::TempDir,
}

impl Env {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("catalog")).unwrap();
        std::fs::create_dir(dir.path().join("origem")).unwrap();
        Self { dir }
    }

    pub fn base(&self) -> &Path {
        self.dir.path()
    }

    pub fn repo_path(&self) -> PathBuf {
        repo_path(self.base())
    }

    pub fn catalog(&self) -> Catalog {
        catalog_at(self.base())
    }

    pub fn source(&self, name: &str, data: &[u8]) -> PathBuf {
        source_at(self.base(), name, data)
    }
}

pub fn repo_path(base: &Path) -> PathBuf {
    base.join("repo")
}

pub fn catalog_at(base: &Path) -> Catalog {
    Catalog::open_or_create(&CatalogPaths::in_dir(base.join("catalog")), APP)
        .unwrap()
        .0
}

pub fn source_at(base: &Path, name: &str, data: &[u8]) -> PathBuf {
    let p = base.join("origem").join(name);
    std::fs::write(&p, data).unwrap();
    p
}

/// Formato 4 (Fase 14c): repositório com pacotes e dois snapshots em que o
/// segundo troca metade dos arquivos pequenos e o grande. Esquecer o
/// primeiro deixa o pacote dele com mais de 1/4 sem uso (reempacotado).
pub mod packed {
    use super::{APP, Env};
    use panda_engine::*;
    use panda_repository::{Credentials, KdfParams};

    pub fn origin(env: &Env, round: u32) {
        let src = env.base().join("origem");
        for i in 0..40u32 {
            let body = if round > 0 && i % 2 == 0 {
                format!("arquivo {i} trocado na rodada {round} ").repeat(20 + i as usize)
            } else {
                format!("arquivo {i} ").repeat(40 + i as usize)
            };
            std::fs::write(src.join(format!("f{i}.txt")), body).unwrap();
        }
        std::fs::write(src.join("grande.bin"), vec![round as u8 + 1; 700_000]).unwrap();
    }

    /// Cria o repositório no formato padrão (5) e devolve os dois snapshots.
    pub fn env_with_snapshots(pw: &str) -> (Env, Vec<String>) {
        let env = Env::new();
        let cat = env.catalog();
        init_repository_encrypted_format(
            &cat,
            &env.repo_path(),
            APP,
            pw.as_bytes(),
            KdfParams::FLOOR,
            panda_repository::format::REPO_FORMAT_LATEST,
        )
        .unwrap();
        let src = env.base().join("origem");
        let mut o =
            open_repository_with(&cat, &env.repo_path(), &Credentials::password(pw)).unwrap();
        origin(&env, 0);
        let s1 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
        origin(&env, 1);
        let s2 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
        (env, vec![s1.snapshot_id, s2.snapshot_id])
    }

    /// Esquece `snap` direto no repositório (coleta com reempacotamento) e
    /// devolve quantos pacotes foram reempacotados.
    pub fn forget_and_repack(env: &Env, pw: &str, snap: &str) -> u64 {
        let cat = env.catalog();
        let mut o =
            open_repository_with(&cat, &env.repo_path(), &Credentials::password(pw)).unwrap();
        let run = o.repo.collect_garbage(&[snap.to_owned()]).unwrap();
        run.repacked_packs
    }
}
