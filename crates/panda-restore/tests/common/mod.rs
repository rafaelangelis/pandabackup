#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use panda_repository::{EntryMeta, Name, Repository, Times};
use std::path::{Path, PathBuf};

pub const APP: &str = "0.1.0-test";

pub fn names(parts: &[&str]) -> Vec<Name> {
    parts.iter().map(|p| Name::Text((*p).into())).collect()
}

pub fn new_repo(base: &Path) -> PathBuf {
    let root = base.join("repo");
    Repository::init(&root, APP).unwrap();
    root
}

/// Datas fixas e distintas para conferir a restauração.
pub const T_DIR: Times = Times {
    created: 130_000_000_000_000_000,
    modified: 131_000_000_000_000_007,
    changed: None,
};
pub const T_FILE: Times = Times {
    created: 132_000_000_000_000_000,
    modified: 133_000_000_000_001_234,
    changed: None,
};

pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

/// Snapshot v2 de exemplo:
/// ```text
/// docs\                (pasta, oculta)
/// docs\a.txt           "alfa" (somente leitura)
/// docs\sub\            (pasta)
/// docs\sub\grande.bin  9 MiB + 5 (2 pedaços)
/// vazia\               (pasta vazia)
/// raiz.txt             vazio
/// + não copiados: docs\link (link), bloqueado.db (em uso)
/// ```
pub fn sample_snapshot(repo: &mut Repository) -> String {
    let id = uuid_v4();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    w.set_source_label(Some(Name::Text("Origem".into())))
        .unwrap();
    w.add_directory(
        names(&["docs"]),
        EntryMeta::basic(Some(T_DIR), Some(0x2), None),
    )
    .unwrap();
    let c = w
        .capture_file(names(&["docs", "a.txt"]), &mut &b"alfa"[..])
        .unwrap()
        .unwrap();
    w.push_file(c, EntryMeta::basic(Some(T_FILE), Some(0x1), None))
        .unwrap();
    w.add_directory(
        names(&["docs", "sub"]),
        EntryMeta::basic(Some(T_DIR), Some(0), None),
    )
    .unwrap();
    let big = pattern(9 * 1024 * 1024 + 5, 3);
    let c = w
        .capture_file(names(&["docs", "sub", "grande.bin"]), &mut &big[..])
        .unwrap()
        .unwrap();
    w.push_file(c, EntryMeta::basic(Some(T_FILE), Some(0), None))
        .unwrap();
    w.add_directory(
        names(&["vazia"]),
        EntryMeta::basic(Some(T_DIR), Some(0), None),
    )
    .unwrap();
    let c = w
        .capture_file(names(&["raiz.txt"]), &mut &b""[..])
        .unwrap()
        .unwrap();
    w.push_file(c, EntryMeta::basic(Some(T_FILE), Some(0), None))
        .unwrap();
    w.add_skipped(
        names(&["docs", "link"]),
        panda_repository::SkipReason::Link,
        None,
    );
    w.add_skipped(
        names(&["bloqueado.db"]),
        panda_repository::SkipReason::InUse,
        Some("código 32".into()),
    );
    w.commit().unwrap();
    id
}

pub fn uuid_v4() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Limpa "somente leitura" para o diretório temporário poder ser apagado.
pub fn clear_readonly(dir: &Path) {
    for e in walk(dir) {
        let _ = panda_fs_windows::attributes::set_basic(&e, 0);
    }
}

pub fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out
}

/// Copia o repositório-modelo da Fase 2 para `dest` e cria as pastas
/// vazias que o Git não guarda.
pub fn copy_fixture(dest: &Path) {
    copy_named_fixture("repo-v1-fase2", dest);
}

/// Copia um repositório-fixture (gravado por uma fase anterior) e cria as
/// pastas vazias que o Git não guarda.
pub fn copy_named_fixture(name: &str, dest: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    copy_dir(&src, dest);
    std::fs::create_dir_all(dest.join("journal")).unwrap();
    std::fs::create_dir_all(dest.join("tmp")).unwrap();
    // Formato 4: `objects\` existe e fica vazia (o Git não guarda pasta vazia).
    std::fs::create_dir_all(dest.join("objects")).unwrap();
}

fn copy_dir(src: &Path, dest: &Path) {
    std::fs::create_dir_all(dest).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dest.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}
