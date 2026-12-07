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
