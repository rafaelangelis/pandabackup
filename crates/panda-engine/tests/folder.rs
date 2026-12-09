//! Backup de pasta + restauração, com arquivos reais no disco (aceite da
//! Fase 3: pequenos, grandes, vazios, Unicode, nomes e caminhos longos;
//! conteúdo restaurado idêntico).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_catalog::SnapshotStatus;
use panda_engine::*;
use panda_repository::{FaultAction, FaultPlan, FaultPoint, SkipReason, VerifyLevel};
use panda_restore::RestoreRequest;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, PartialEq, Eq)]
struct Item {
    dir: bool,
    hash: Option<String>,
    modified: u64,
    created: u64,
    attrs: u32,
}

/// Estado de uma árvore: caminho relativo → tipo, conteúdo, datas, atributos.
fn tree(root: &Path) -> BTreeMap<PathBuf, Item> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let m = std::fs::symlink_metadata(&p).unwrap();
            let dir = m.is_dir();
            if dir {
                stack.push(p.clone());
            }
            out.insert(
                p.strip_prefix(root).unwrap().to_path_buf(),
                Item {
                    dir,
                    hash: (!dir).then(|| {
                        blake3::hash(&std::fs::read(&p).unwrap())
                            .to_hex()
                            .to_string()
                    }),
                    modified: m.last_write_time(),
                    created: m.creation_time(),
                    attrs: m.file_attributes() & 0x7,
                },
            );
        }
    }
    out
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn set_times(p: &Path, modified_secs: u64, created_secs: u64) {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS (pastas)
        .open(p)
        .unwrap();
    f.set_times(
        std::fs::FileTimes::new()
            .set_modified(UNIX_EPOCH + Duration::new(modified_secs, 123_456_700))
            .set_created(UNIX_EPOCH + Duration::from_secs(created_secs)),
    )
    .unwrap();
}

/// Árvore de teste com todos os casos do critério de aceite.
fn build_source(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("vazio.txt"), b"").unwrap();
    std::fs::write(root.join("pequeno.txt"), b"ola, mundo").unwrap();
    std::fs::write(root.join("grande.bin"), pattern(20 * 1024 * 1024 + 7, 5)).unwrap();
    std::fs::create_dir(root.join("Pasta Vazia")).unwrap();
    let uni = root.join("Ünïcødé 日本語 🐼");
    std::fs::create_dir(&uni).unwrap();
    for n in [
        "relatório de ação.txt",
        "emoji 🐼✓.txt",
        "日本語のファイル.txt",
        "e\u{301}-combinado.txt",
        "Ελληνικά и кириллица.txt",
    ] {
        std::fs::write(uni.join(n), n.as_bytes()).unwrap();
    }
    // Nome com 255 caracteres (máximo do NTFS).
    std::fs::write(root.join(format!("{}.txt", "n".repeat(251))), b"nome longo").unwrap();
    // Surrogate isolado: válido no NTFS, inválido em UTF-8.
    std::fs::write(
        root.join(OsString::from_wide(&[0x61, 0xD800, 0x62])),
        b"wtf16",
    )
    .unwrap();
    // Caminho total bem acima de 260 caracteres.
    let mut deep = root.join("fundo");
    for i in 0..5 {
        deep.push(format!("{i}-{}", "p".repeat(70)));
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("arquivo no fundo.txt"), b"fundo").unwrap();
    assert!(deep.as_os_str().len() > 400);

    // Metadados.
    let ro = root.join("somente-leitura.txt");
    std::fs::write(&ro, b"ro").unwrap();
    set_times(&ro, 1_000_000_000, 900_000_000);
    panda_fs_windows::attributes::set_basic(&ro, 0x1).unwrap();
    let hidden = root.join("oculta");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::write(hidden.join("dentro.txt"), b"x").unwrap();
    panda_fs_windows::attributes::set_basic(&hidden, 0x2).unwrap();
    set_times(&root.join("pequeno.txt"), 1_500_000_000, 1_400_000_000);
    // Data de pasta por último (gravar dentro dela muda a data).
    set_times(&hidden, 1_200_000_000, 1_100_000_000);
}

fn clear_readonly(root: &Path) {
    for p in tree(root).keys() {
        let _ = panda_fs_windows::attributes::set_basic(&root.join(p), 0);
    }
}

#[test]
fn folder_backup_restores_identical_content_names_dates_and_attributes() {
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem").join("Documentos");
    build_source(&src);
    let expected = tree(&src);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();

    let out = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let files = expected.values().filter(|i| !i.dir).count() as u64;
    let dirs = expected.values().filter(|i| i.dir).count() as u64;
    assert_eq!((out.files, out.directories), (files, dirs));
    let rec = cat.snapshot(&out.snapshot_id).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Committed);
    assert_eq!(rec.source_path.as_deref(), src.to_str());
    assert_eq!(rec.skipped_count, Some(0));
    assert_eq!(rec.entry_count, Some(files + dirs));
    let (_, m) = o.repo.read_snapshot(&out.snapshot_id).unwrap();
    assert_eq!(
        m.source_label,
        Some(panda_repository::Name::Text("Documentos".into()))
    );
    assert!(o.repo.verify(VerifyLevel::Full).unwrap().is_ok());

    // Os originais mudam e somem depois do backup (TESTING.md §6).
    clear_readonly(&src);
    std::fs::write(src.join("pequeno.txt"), b"alterado depois").unwrap();
    std::fs::remove_file(src.join("grande.bin")).unwrap();
    std::fs::remove_dir_all(src.join("Ünïcødé 日本語 🐼")).unwrap();

    let dest = env.base().join("restaurado");
    let r = restore_snapshot(
        &cat,
        &o.repo,
        &RestoreRequest {
            snapshot_id: &out.snapshot_id,
            destination: &dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert!(r.metadata_warnings.is_empty(), "{:?}", r.metadata_warnings);
    assert_eq!((r.files, r.directories), (files, dirs));
    assert_eq!(r.bytes_verified, out.logical_bytes);

    // Mesma árvore: nomes, conteúdo, datas e atributos.
    let got = tree(&dest);
    assert_eq!(got.len(), expected.len());
    for (path, want) in &expected {
        assert_eq!(got.get(path), Some(want), "{}", path.display());
    }
    let audit: Vec<String> = cat
        .recent_audit_events(20)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert!(audit.contains(&"restore.completed".to_owned()));
    clear_readonly(&dest);
}

#[test]
fn special_items_are_listed_as_not_copied_never_silently_dropped() {
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem").join("fonte");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("normal.txt"), b"ok").unwrap();
    // Junction para fora da pasta: não pode ser seguida.
    let outside = env.base().join("fora");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("segredo.txt"), b"nao deve entrar").unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(src.join("atalho"))
        .arg(&outside)
        .output()
        .unwrap();
    assert!(status.status.success());
    // Arquivo bloqueado (sem compartilhamento) e outro aberto para escrita.
    std::fs::write(src.join("bloqueado.db"), b"lock").unwrap();
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(src.join("bloqueado.db"))
        .unwrap();
    std::fs::write(src.join("sendo-escrito.log"), b"log").unwrap();
    let _writer = std::fs::OpenOptions::new()
        .append(true)
        .share_mode(0x7)
        .open(src.join("sendo-escrito.log"))
        .unwrap();
    // O repositório fica dentro da pasta de origem.
    let repo = src.join("meu-repo");
    init_repository(&cat, &repo, APP).unwrap();
    let mut o = open_repository(&cat, &repo).unwrap();

    let out = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    let mut skipped: Vec<(String, SkipReason)> = out
        .skipped
        .iter()
        .map(|s| (s.path.clone(), s.reason))
        .collect();
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        skipped,
        vec![
            ("atalho".to_owned(), SkipReason::Link),
            ("bloqueado.db".to_owned(), SkipReason::InUse),
            ("meu-repo".to_owned(), SkipReason::Repository),
            ("sendo-escrito.log".to_owned(), SkipReason::InUse),
        ]
    );
    assert_eq!(out.files, 1);
    let rec = cat.snapshot(&out.snapshot_id).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Committed);
    assert_eq!(rec.skipped_count, Some(4));
    assert!(o.repo.verify(VerifyLevel::Full).unwrap().is_ok());

    let dest = env.base().join("restaurado");
    let r = restore_snapshot(
        &cat,
        &o.repo,
        &RestoreRequest {
            snapshot_id: &out.snapshot_id,
            destination: &dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert_eq!(r.not_in_backup.len(), 4);
    let names: Vec<_> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![OsString::from("normal.txt")]);

    // O catálogo reconstruído também sabe quantos itens não foram copiados.
    let other = Env::new();
    let fresh = other.catalog();
    drop(o);
    let o = open_repository(&fresh, &repo).unwrap();
    assert_eq!(o.sync.discovered, 1);
    let rebuilt = fresh.snapshot(&out.snapshot_id).unwrap().unwrap();
    assert_eq!(rebuilt.skipped_count, Some(4));
    assert_eq!(rebuilt.source_path, None);
}

#[test]
fn bad_source_folders_are_refused_before_anything_is_recorded() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();
    let real = env.base().join("real");
    std::fs::create_dir(&real).unwrap();
    let junction = env.base().join("juncao");
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real)
            .output()
            .unwrap()
            .status
            .success()
    );
    let file = env.source("arquivo.txt", b"x");
    for bad in [
        junction,
        env.repo_path(),
        env.repo_path().join("objects"),
        file,
        env.base().join("nao-existe"),
    ] {
        let err = create_snapshot_from_folder(&cat, &mut o.repo, &bad, APP).unwrap_err();
        assert_eq!(err.code(), "engine.source_file", "{}", bad.display());
    }
    assert!(list_snapshots(&cat, &o.repo).unwrap().is_empty());
}

#[test]
fn injected_error_during_folder_backup_never_leaves_a_false_snapshot() {
    for point in FaultPoint::ALL {
        let env = Env::new();
        let cat = env.catalog();
        let src = env.base().join("origem").join("p");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"primeiro").unwrap();
        std::fs::write(src.join("sub").join("b.txt"), b"segundo").unwrap();
        init_repository(&cat, &env.repo_path(), APP).unwrap();
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        let skip = u32::from(matches!(
            point,
            FaultPoint::ObjectTempWritten
                | FaultPoint::ObjectBeforePublish
                | FaultPoint::ObjectPublished
        ));
        o.repo.set_fault_plan(Some(FaultPlan {
            point,
            skip,
            action: FaultAction::Error,
        }));
        let result = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP);
        o.repo.set_fault_plan(None);
        let list = list_snapshots(&cat, &o.repo).unwrap();
        assert_eq!(list.len(), 1, "{point:?}");
        if point.is_after_commit() {
            // Commit já publicado: o snapshot existe e está certo.
            assert_eq!(list[0].status, SnapshotStatus::Committed, "{point:?}");
        } else {
            assert!(result.is_err(), "{point:?}");
            assert_eq!(list[0].status, SnapshotStatus::Failed, "{point:?}");
        }
        assert!(
            o.repo.verify(VerifyLevel::Full).unwrap().is_ok(),
            "{point:?}"
        );
        // E o próximo backup funciona.
        create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    }
}
