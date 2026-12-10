//! Backup incremental (Fase 4): reaproveita o que não mudou, relê o que o
//! vigia marcou, mantém a versão anterior do que não pôde ser lido e nunca
//! publica nada se a pasta for trocada ou o backup for interrompido.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::*;
use panda_fs_windows::identity::identity_of;
use panda_repository::format::{Manifest, path_key};
use panda_repository::{Name, Repository, SkipReason, VerifyLevel};
use panda_restore::RestoreRequest;
use std::collections::{BTreeMap, HashSet};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn contents(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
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

fn manifest(repo: &Repository, id: &str) -> Manifest {
    repo.read_snapshot(id).unwrap().1
}

fn key(parts: &[&str]) -> Vec<Vec<u16>> {
    let names: Vec<Name> = parts.iter().map(|p| Name::Text((*p).into())).collect();
    path_key(&names)
}

fn incremental<'a>(
    folder: &'a Path,
    base: Option<&'a Manifest>,
    dirty: &'a HashSet<Vec<Vec<u16>>>,
) -> FolderBackup<'a> {
    FolderBackup {
        folder,
        base,
        dirty,
        expected_root: Some(identity_of(folder).unwrap()),
        only_if_changed: true,
        stop: None,
        vss: VssMode::Never,
        activity: None,
        scope: None,
    }
}

fn restore_to(cat: &panda_catalog::Catalog, repo: &Repository, id: &str, dest: &Path) {
    let r = restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: id,
            destination: dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert!(r.metadata_warnings.is_empty(), "{:?}", r.metadata_warnings);
}

fn committed(r: FolderBackupResult) -> FolderSnapshotOutcome {
    match r {
        FolderBackupResult::Committed(o) => *o,
        other => panic!("esperava snapshot gravado: {other:?}"),
    }
}

fn setup(env: &Env) -> PathBuf {
    let src = env.base().join("origem");
    std::fs::create_dir_all(src.join("docs").join("sub")).unwrap();
    std::fs::write(src.join("docs").join("a.txt"), b"alfa").unwrap();
    std::fs::write(
        src.join("docs").join("sub").join("grande.bin"),
        vec![5u8; 9_000_000],
    )
    .unwrap();
    std::fs::write(src.join("raiz.txt"), b"raiz").unwrap();
    std::fs::write(src.join("vai-sumir.txt"), b"tchau").unwrap();
    src
}

#[test]
fn changes_are_captured_and_unchanged_files_are_reused() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    let mut repo = init_repository(&cat, &env.repo_path(), APP)
        .map(|_| open_repository(&cat, &env.repo_path()).unwrap().repo)
        .unwrap();
    let none = HashSet::new();
    let first =
        committed(backup_folder(&cat, &mut repo, &incremental(&src, None, &none), APP).unwrap());
    assert_eq!(first.unchanged_files, 0);
    let base = manifest(&repo, &first.snapshot_id);

    // Sem nenhuma mudança: nada é gravado, nem no catálogo.
    let before = list_snapshots(&cat, &repo).unwrap().len();
    match backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap() {
        FolderBackupResult::Unchanged { files, .. } => assert_eq!(files, 4),
        other => panic!("{other:?}"),
    }
    assert_eq!(list_snapshots(&cat, &repo).unwrap().len(), before);

    // Altera, cria, apaga, renomeia pasta e muda atributo.
    std::fs::write(src.join("docs").join("a.txt"), b"alfa versao 2").unwrap();
    std::fs::write(src.join("novo.txt"), b"novo").unwrap();
    std::fs::remove_file(src.join("vai-sumir.txt")).unwrap();
    std::fs::rename(src.join("docs").join("sub"), src.join("docs").join("sub2")).unwrap();
    panda_fs_windows::attributes::set_basic(&src.join("raiz.txt"), 0x2).unwrap();
    let second = committed(
        backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap(),
    );
    // raiz.txt: só o atributo mudou (conteúdo reaproveitado).
    assert_eq!(second.unchanged_files, 1);
    assert_eq!(second.files, 4);
    let dest = env.base().join("restaurado-2");
    restore_to(&cat, &repo, &second.snapshot_id, &dest);
    assert_eq!(contents(&dest), contents(&src));
    // O snapshot anterior continua com o que foi apagado/renomeado.
    let dest1 = env.base().join("restaurado-1");
    restore_to(&cat, &repo, &first.snapshot_id, &dest1);
    assert_eq!(
        std::fs::read(dest1.join("vai-sumir.txt")).unwrap(),
        b"tchau"
    );
    assert!(dest1.join("docs").join("sub").join("grande.bin").is_file());
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn change_with_same_size_and_dates_needs_the_watcher_hint() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let first =
        committed(backup_folder(&cat, &mut repo, &incremental(&src, None, &none), APP).unwrap());
    let base = manifest(&repo, &first.snapshot_id);

    // Mesmo tamanho, data de modificação devolvida ao valor antigo.
    let f = src.join("raiz.txt");
    let mtime = std::fs::metadata(&f).unwrap().modified().unwrap();
    std::fs::write(&f, b"RAIZ").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    // Sem aviso do vigia: indistinguível pela listagem (limitação documentada).
    assert!(matches!(
        backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap(),
        FolderBackupResult::Unchanged { .. }
    ));
    // Com o aviso: relido e gravado.
    let dirty: HashSet<_> = [key(&["raiz.txt"])].into_iter().collect();
    let second = committed(
        backup_folder(
            &cat,
            &mut repo,
            &incremental(&src, Some(&base), &dirty),
            APP,
        )
        .unwrap(),
    );
    let dest = env.base().join("r");
    restore_to(&cat, &repo, &second.snapshot_id, &dest);
    assert_eq!(std::fs::read(dest.join("raiz.txt")).unwrap(), b"RAIZ");
}

#[test]
fn file_in_use_keeps_the_previous_version_and_says_so() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let first =
        committed(backup_folder(&cat, &mut repo, &incremental(&src, None, &none), APP).unwrap());
    let base = manifest(&repo, &first.snapshot_id);

    let f = src.join("docs").join("a.txt");
    std::fs::write(&f, b"alfa nova, mas travada").unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&f)
        .unwrap();
    std::fs::write(src.join("outro.txt"), b"outro").unwrap();
    let r = backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap();
    assert!(r.retry_suggested());
    let second = committed(r);
    assert_eq!(second.kept_previous, 1);
    let s = &second.skipped[0];
    assert_eq!(s.reason, SkipReason::InUse);
    assert!(s.detail.as_deref().unwrap().starts_with(KEPT_PREVIOUS));

    // Na restauração: a versão anterior, avisada como tal.
    let dest = env.base().join("r");
    let rep = restore_snapshot(
        &cat,
        &repo,
        &RestoreRequest {
            snapshot_id: &second.snapshot_id,
            destination: &dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dest.join("docs").join("a.txt")).unwrap(),
        b"alfa"
    );
    assert_eq!(rep.previous_version.len(), 1);
    assert!(rep.not_in_backup.is_empty());

    // Ainda travado e nada mais mudou: nada novo é gravado.
    let base2 = manifest(&repo, &second.snapshot_id);
    let r = backup_folder(
        &cat,
        &mut repo,
        &incremental(&src, Some(&base2), &none),
        APP,
    )
    .unwrap();
    assert!(matches!(
        r,
        FolderBackupResult::Unchanged {
            kept_previous: 1,
            ..
        }
    ));
    assert!(r.retry_suggested());

    // Destravado: a versão nova entra.
    drop(lock);
    let third = committed(
        backup_folder(
            &cat,
            &mut repo,
            &incremental(&src, Some(&base2), &none),
            APP,
        )
        .unwrap(),
    );
    assert!(third.skipped.is_empty());
    let dest3 = env.base().join("r3");
    restore_to(&cat, &repo, &third.snapshot_id, &dest3);
    assert_eq!(contents(&dest3), contents(&src));
}

#[test]
fn folder_that_cannot_be_listed_keeps_its_previous_content() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let first =
        committed(backup_folder(&cat, &mut repo, &incremental(&src, None, &none), APP).unwrap());
    let base = manifest(&repo, &first.snapshot_id);

    // Pasta "docs" aberta sem compartilhamento: a listagem falha (em uso).
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(0x0200_0000)
        .open(src.join("docs"))
        .unwrap();
    std::fs::write(src.join("raiz.txt"), b"raiz 2").unwrap();
    let out = backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap();
    drop(lock);
    let out = committed(out);
    let dest = env.base().join("r");
    restore_to(&cat, &repo, &out.snapshot_id, &dest);
    assert_eq!(
        std::fs::read(dest.join("docs").join("a.txt")).unwrap(),
        b"alfa"
    );
    assert_eq!(
        std::fs::read(dest.join("docs").join("sub").join("grande.bin"))
            .unwrap()
            .len(),
        9_000_000
    );
    assert_eq!(std::fs::read(dest.join("raiz.txt")).unwrap(), b"raiz 2");
    assert!(
        out.skipped
            .iter()
            .any(|s| s.path == "docs"
                && s.detail.as_deref().unwrap_or("").starts_with(KEPT_PREVIOUS))
    );
}

#[test]
fn replaced_folder_or_stop_request_publishes_nothing() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let req = incremental(&src, None, &none);
    let expected = req.expected_root;

    // Pasta trocada por outra com o mesmo nome.
    std::fs::rename(&src, env.base().join("original")).unwrap();
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("impostor.txt"), b"x").unwrap();
    let req = FolderBackup {
        expected_root: expected,
        ..incremental(&src, None, &none)
    };
    let err = backup_folder(&cat, &mut repo, &req, APP).unwrap_err();
    assert_eq!(err.code(), "engine.source_replaced");

    // Parada pedida: o snapshot em andamento é abandonado.
    let stop = AtomicBool::new(true);
    let req = FolderBackup {
        stop: Some(&stop),
        ..incremental(&src, None, &none)
    };
    let err = backup_folder(&cat, &mut repo, &req, APP).unwrap_err();
    assert_eq!(err.code(), "engine.cancelled");

    assert!(list_snapshots(&cat, &repo).unwrap().is_empty());
    assert!(repo.snapshots(VerifyLevel::Quick).unwrap().is_empty());
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn deleting_a_file_alone_creates_a_snapshot_without_it() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let first =
        committed(backup_folder(&cat, &mut repo, &incremental(&src, None, &none), APP).unwrap());
    let base = manifest(&repo, &first.snapshot_id);
    // Só uma exclusão, na raiz (a raiz não tem entrada própria com data).
    std::fs::remove_file(src.join("vai-sumir.txt")).unwrap();
    let second = committed(
        backup_folder(&cat, &mut repo, &incremental(&src, Some(&base), &none), APP).unwrap(),
    );
    let dest = env.base().join("r");
    restore_to(&cat, &repo, &second.snapshot_id, &dest);
    assert_eq!(contents(&dest), contents(&src));
    assert!(!dest.join("vai-sumir.txt").exists());
}
