//! Ciclo pelo USN Journal (Fase "USN + R24", parte B, ADR-033): relista só
//! as pastas que mudaram e chega ao mesmo snapshot que a conferência
//! completa; na dúvida, conferência completa.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::journal::{self, FullReason, JournalCursor, Plan, Scope};
use panda_engine::*;
use panda_fs_windows::identity::identity_of;
use panda_fs_windows::usn::{self, Journal};
use panda_repository::format::Manifest;
use panda_repository::{Repository, VerifyLevel};
use panda_restore::RestoreRequest;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

fn has_journal(p: &Path) -> bool {
    matches!(usn::query(p), Ok(Journal::Active(_)))
}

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

fn request<'a>(
    folder: &'a Path,
    base: Option<&'a Manifest>,
    dirty: &'a HashSet<Vec<Vec<u16>>>,
    scope: Option<&'a Scope>,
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
        scope,
    }
}

fn committed(r: FolderBackupResult) -> FolderSnapshotOutcome {
    match r {
        FolderBackupResult::Committed(o) => *o,
        other => panic!("esperava snapshot gravado: {other:?}"),
    }
}

fn plan_for(src: &Path, base: Option<&Manifest>, cursor: Option<JournalCursor>) -> Plan {
    let root_id = identity_of(src).unwrap().file_id;
    journal::plan(src, root_id, base, cursor, journal::DEFAULT_MAX_RECORDS)
}

fn setup(base: &Path) -> PathBuf {
    let src = base.join("origem");
    for i in 0..30 {
        let d = src.join("intocada").join(format!("d{i:02}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("f.txt"), format!("conteúdo {i}")).unwrap();
    }
    std::fs::create_dir_all(src.join("docs").join("sub")).unwrap();
    std::fs::create_dir_all(src.join("a").join("b")).unwrap();
    std::fs::write(src.join("docs").join("sub").join("n.txt"), b"nota").unwrap();
    std::fs::write(src.join("a").join("b").join("mesmo.txt"), b"AAAA").unwrap();
    std::fs::write(src.join("raiz.txt"), b"raiz").unwrap();
    std::fs::write(src.join("vai-sumir.txt"), b"tchau").unwrap();
    src
}

fn open(env: &Env) -> (panda_catalog::Catalog, Repository) {
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    (cat, repo)
}

#[test]
fn a_journal_cycle_lists_only_what_changed_and_matches_the_folder() {
    let env = Env::new();
    let src = setup(env.base());
    if !has_journal(&src) {
        eprintln!("volume sem journal; teste não se aplica");
        return;
    }
    let (cat, mut repo) = open(&env);
    let none = HashSet::new();

    // Primeira vez: sem posição gravada → conferência completa; a posição
    // é lida antes de percorrer a pasta.
    let p0 = plan_for(&src, None, None);
    assert_eq!(p0.scope, Err(FullReason::NoCursor));
    let c0 = p0.next.expect("posição do journal");
    let first =
        committed(backup_folder(&cat, &mut repo, &request(&src, None, &none, None), APP).unwrap());
    let total_dirs = first.directories;
    assert!(total_dirs > 30);
    let m1 = repo.read_snapshot(&first.snapshot_id).unwrap().1;

    // Mudanças com o monitor "parado".
    let same = src.join("a").join("b").join("mesmo.txt");
    let mtime = std::fs::metadata(&same).unwrap().modified().unwrap();
    std::fs::write(&same, b"BBBB").unwrap();
    // Mesmo tamanho e mesma data: só o journal percebe.
    std::fs::File::options()
        .write(true)
        .open(&same)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    std::fs::create_dir_all(src.join("a").join("nova").join("funda")).unwrap();
    std::fs::write(
        src.join("a").join("nova").join("funda").join("f.txt"),
        b"novo",
    )
    .unwrap();
    std::fs::remove_file(src.join("vai-sumir.txt")).unwrap();
    std::fs::rename(src.join("docs").join("sub"), src.join("docs").join("sub2")).unwrap();

    let p1 = plan_for(&src, Some(&m1), Some(c0));
    let scope = p1.scope.clone().expect("ciclo pelo journal");
    assert!(p1.records > 0);
    let c1 = p1.next.unwrap();
    let second = committed(
        backup_folder(
            &cat,
            &mut repo,
            &request(&src, Some(&m1), &none, Some(&scope)),
            APP,
        )
        .unwrap(),
    );
    // Raiz, docs, docs\sub2, a, a\b, a\nova, a\nova\funda: as 30 pastas
    // intocadas (e a pasta delas) vêm do snapshot anterior.
    assert!(
        second.listed_directories <= 8,
        "listou {} de {total_dirs}",
        second.listed_directories
    );
    assert_eq!(second.directories, total_dirs + 2);

    // O snapshot do journal é igual à pasta: uma conferência completa com
    // ele como base não acha nada, e a restauração devolve a pasta.
    let m2 = repo.read_snapshot(&second.snapshot_id).unwrap().1;
    match backup_folder(&cat, &mut repo, &request(&src, Some(&m2), &none, None), APP).unwrap() {
        FolderBackupResult::Unchanged {
            listed_directories, ..
        } => assert_eq!(listed_directories, total_dirs + 3),
        other => panic!("conferência completa achou diferença: {other:?}"),
    }
    let dest = env.base().join("restaurado");
    restore_snapshot(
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
    assert_eq!(contents(&dest), contents(&src));
    assert_eq!(
        std::fs::read(dest.join("a").join("b").join("mesmo.txt")).unwrap(),
        b"BBBB"
    );

    // Nada mais mudou: o ciclo seguinte não lista pasta nenhuma.
    let p2 = plan_for(&src, Some(&m2), Some(c1));
    let scope = p2.scope.expect("ciclo pelo journal");
    match backup_folder(
        &cat,
        &mut repo,
        &request(&src, Some(&m2), &none, Some(&scope)),
        APP,
    )
    .unwrap()
    {
        FolderBackupResult::Unchanged {
            listed_directories,
            files,
            ..
        } => {
            assert_eq!(listed_directories, 0);
            assert_eq!(files, 34);
        }
        other => panic!("{other:?}"),
    }
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
}

#[test]
fn in_doubt_the_cycle_checks_everything() {
    let env = Env::new();
    let src = setup(env.base());
    if !has_journal(&src) {
        eprintln!("volume sem journal; teste não se aplica");
        return;
    }
    let (cat, mut repo) = open(&env);
    let none = HashSet::new();
    let c0 = plan_for(&src, None, None).next.unwrap();
    let first =
        committed(backup_folder(&cat, &mut repo, &request(&src, None, &none, None), APP).unwrap());
    let m1 = repo.read_snapshot(&first.snapshot_id).unwrap().1;

    // Journal recriado (outro ID) ou posição no futuro.
    let other = JournalCursor {
        journal_id: c0.journal_id ^ 1,
        ..c0
    };
    assert_eq!(
        plan_for(&src, Some(&m1), Some(other)).scope,
        Err(FullReason::JournalReplaced)
    );
    let ahead = JournalCursor {
        next_usn: i64::MAX,
        ..c0
    };
    assert_eq!(
        plan_for(&src, Some(&m1), Some(ahead)).scope,
        Err(FullReason::JournalReplaced)
    );
    // Registros já descartados pelo Windows.
    let old = JournalCursor { next_usn: 8, ..c0 };
    if let Ok(Journal::Active(i)) = usn::query(&src)
        && i.first_usn > 8
    {
        assert_eq!(
            plan_for(&src, Some(&m1), Some(old)).scope,
            Err(FullReason::RecordsLost)
        );
    }
    // Snapshot anterior sem IDs de pasta (manifest antigo).
    let mut no_ids = m1.clone();
    for e in &mut no_ids.entries {
        e.file_id = None;
    }
    assert_eq!(
        plan_for(&src, Some(&no_ids), Some(c0)).scope,
        Err(FullReason::BaseWithoutIds)
    );
    // Registros demais.
    std::fs::write(src.join("raiz.txt"), b"mudou").unwrap();
    let root_id = identity_of(&src).unwrap().file_id;
    let p = journal::plan(&src, root_id, Some(&m1), Some(c0), 0);
    assert_eq!(p.scope, Err(FullReason::TooManyRecords));
    // A posição nova continua valendo para depois da conferência.
    assert!(p.next.is_some_and(|n| n.next_usn > c0.next_usn));
    // Sem snapshot anterior, o escopo é ignorado: backup completo.
    let scope = Scope::default();
    let full = committed(
        backup_folder(
            &cat,
            &mut repo,
            &FolderBackup {
                only_if_changed: false,
                ..request(&src, None, &none, Some(&scope))
            },
            APP,
        )
        .unwrap(),
    );
    assert_eq!(full.directories, first.directories);
    assert!(full.listed_directories >= first.directories);
}

#[test]
fn a_retry_relists_the_folder_of_items_not_copied_before() {
    let env = Env::new();
    let src = setup(env.base());
    if !has_journal(&src) {
        eprintln!("volume sem journal; teste não se aplica");
        return;
    }
    let (cat, mut repo) = open(&env);
    let none = HashSet::new();
    // Um arquivo em uso (aberto sem compartilhar) fica de fora.
    let busy = src.join("intocada").join("d07").join("ocupado.txt");
    std::fs::write(&busy, b"ocupado").unwrap();
    let c0 = plan_for(&src, None, None).next.unwrap();
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&busy)
            .unwrap()
    };
    let first =
        committed(backup_folder(&cat, &mut repo, &request(&src, None, &none, None), APP).unwrap());
    assert_eq!(first.skipped.len(), 1);
    let m1 = repo.read_snapshot(&first.snapshot_id).unwrap().1;
    drop(lock);
    // Nada mudou no journal (fechar o arquivo não grava), mas a pasta do
    // item não copiado é relistada e o item entra.
    let scope = plan_for(&src, Some(&m1), Some(c0)).scope.unwrap();
    let second = committed(
        backup_folder(
            &cat,
            &mut repo,
            &request(&src, Some(&m1), &none, Some(&scope)),
            APP,
        )
        .unwrap(),
    );
    assert!(second.skipped.is_empty(), "{:?}", second.skipped);
    assert!(second.listed_directories <= 3);
}
