//! Repositório + catálogo juntos.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_catalog::{CatalogPaths, SnapshotStatus};
use panda_engine::*;
use panda_repository::{FaultAction, FaultPlan, FaultPoint, VerifyLevel};

#[test]
fn snapshot_from_files_is_committed_in_repo_and_catalog() {
    let env = Env::new();
    let cat = env.catalog();
    let init = init_repository(&cat, &env.repo_path(), APP).unwrap();
    let a = env.source("relatório.txt", b"conteudo a");
    let b = env.source("vazio.bin", b"");
    let mut opened = open_repository(&cat, &env.repo_path()).unwrap();
    assert!(opened.recovery.is_empty());
    let out = create_snapshot_from_files(&cat, &mut opened.repo, &[a, b], APP).unwrap();
    assert_eq!(out.entries.len(), 2);
    assert!(out.warnings.is_empty());

    let list = list_snapshots(&cat, &opened.repo).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, out.snapshot_id);
    assert_eq!(list[0].status, SnapshotStatus::Committed);
    assert_eq!(list[0].entry_count, Some(2));
    assert_eq!(list[0].logical_bytes, Some(10));
    assert_eq!(cat.repositories().unwrap()[0].id, init.header.repository_id);

    let v = opened.repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    let (_, m) = opened.repo.read_snapshot(&out.snapshot_id).unwrap();
    let hash = m
        .entries
        .iter()
        .find(|e| e.display_path() == "relatório.txt")
        .unwrap()
        .content_hash
        .clone();
    assert_eq!(hash, blake3::hash(b"conteudo a").to_hex().to_string());

    let kinds: Vec<String> = cat
        .recent_audit_events(20)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert!(kinds.contains(&"repository.created".into()));
    assert!(kinds.contains(&"snapshot.committed".into()));
}

#[test]
fn catalog_can_be_rebuilt_from_the_repository() {
    let env = Env::new();
    let ids = {
        let cat = env.catalog();
        init_repository(&cat, &env.repo_path(), APP).unwrap();
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        let f1 = env.source("um.txt", b"1");
        let f2 = env.source("dois.txt", b"22");
        let s1 = create_snapshot_from_files(&cat, &mut o.repo, &[f1], APP).unwrap();
        let s2 = create_snapshot_from_files(&cat, &mut o.repo, &[f2], APP).unwrap();
        vec![s1.snapshot_id, s2.snapshot_id]
    };
    // Catálogo perdido (ex.: perfil do Windows recriado): começa do zero.
    let fresh_dir = env.base().join("catalogo-novo");
    std::fs::create_dir(&fresh_dir).unwrap();
    let (cat, _) =
        panda_catalog::Catalog::open_or_create(&CatalogPaths::in_dir(&fresh_dir), APP).unwrap();
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(o.sync.discovered, 2);
    let list = list_snapshots(&cat, &o.repo).unwrap();
    let mut got: Vec<String> = list.iter().map(|s| s.id.clone()).collect();
    got.sort();
    let mut want = ids;
    want.sort();
    assert_eq!(got, want);
    assert!(list.iter().all(|s| s.status == SnapshotStatus::Committed));
    // Sincronizar de novo não muda nada.
    assert_eq!(sync_catalog(&cat, &o.repo).unwrap(), SyncReport::default());
}

#[test]
fn injected_error_at_each_point_leaves_catalog_consistent() {
    for point in FaultPoint::ALL {
        let env = Env::new();
        let cat = env.catalog();
        init_repository(&cat, &env.repo_path(), APP).unwrap();
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        let a = env.source("a.txt", b"primeiro");
        let b = env.source("b.txt", b"segundo");
        o.repo.set_fault_plan(Some(FaultPlan {
            point,
            skip: 0,
            action: FaultAction::Error,
        }));
        let err = create_snapshot_from_files(&cat, &mut o.repo, &[a.clone(), b.clone()], APP)
            .unwrap_err();
        assert_eq!(err.code(), "repo.fault_injected", "{point:?}");
        let list = list_snapshots(&cat, &o.repo).unwrap();
        assert_eq!(list.len(), 1, "{point:?}");
        let expected = if point.is_after_commit() {
            SnapshotStatus::Committed
        } else {
            SnapshotStatus::Failed
        };
        assert_eq!(list[0].status, expected, "{point:?}");

        // O mesmo processo continua funcionando depois da falha.
        let ok = create_snapshot_from_files(&cat, &mut o.repo, &[a, b], APP).unwrap();
        assert_eq!(
            cat.snapshot(&ok.snapshot_id).unwrap().unwrap().status,
            SnapshotStatus::Committed
        );
        let v = o.repo.verify(VerifyLevel::Full).unwrap();
        assert!(v.is_ok(), "{point:?}: {v:?}");
    }
}

#[test]
fn invalid_sources_are_rejected_before_anything_is_written() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();
    let ok = env.source("x.txt", b"x");
    let sub = env.base().join("origem").join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("X.TXT"), b"y").unwrap();
    let cases = [
        vec![],
        vec![env.base().join("origem").join("nao-existe.txt")],
        vec![env.base().join("origem")],
        vec![ok.clone(), sub.join("X.TXT")],
    ];
    for files in cases {
        let err = create_snapshot_from_files(&cat, &mut o.repo, &files, APP).unwrap_err();
        assert!(
            matches!(err, EngineError::NoFiles | EngineError::Source { .. }),
            "{err:?}"
        );
    }
    assert!(list_snapshots(&cat, &o.repo).unwrap().is_empty());
    let v = o.repo.verify(VerifyLevel::Quick).unwrap();
    assert_eq!(v.stored_objects, 0);
}

#[test]
fn lone_surrogate_file_name_is_stored_losslessly() {
    use std::os::windows::ffi::OsStringExt;
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();
    let units = [0x0061u16, 0xD800, 0x002E, 0x0074, 0x0078, 0x0074];
    let name = std::ffi::OsString::from_wide(&units);
    let path = env.base().join("origem").join(&name);
    std::fs::write(&path, b"nome estranho").unwrap();
    let out = create_snapshot_from_files(&cat, &mut o.repo, &[path], APP).unwrap();
    let (_, m) = o.repo.read_snapshot(&out.snapshot_id).unwrap();
    assert_eq!(m.entries[0].path[0].units(), units);
    assert_eq!(m.entries[0].path[0].to_os(), name);
}

#[test]
fn commit_removed_from_repository_marks_snapshot_degraded() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let id = {
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        let f = env.source("a.txt", b"a");
        create_snapshot_from_files(&cat, &mut o.repo, &[f], APP)
            .unwrap()
            .snapshot_id
    };
    std::fs::remove_file(env.repo_path().join("commits").join(&id)).unwrap();
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(o.sync.marked_missing, 1);
    let rec = cat.snapshot(&id).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Degraded);
    assert!(rec.status_detail.unwrap().contains("ausente"));
}

#[test]
fn corrupted_object_is_reflected_as_degraded_after_sync() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let id = {
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        let f = env.source("a.txt", b"a");
        create_snapshot_from_files(&cat, &mut o.repo, &[f], APP)
            .unwrap()
            .snapshot_id
    };
    let objects = env.repo_path().join("objects");
    let sub = std::fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let obj = std::fs::read_dir(sub.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    std::fs::remove_file(obj.path()).unwrap();
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(o.sync.updated, 1);
    let rec = cat.snapshot(&id).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Degraded);
    assert!(rec.status_detail.unwrap().contains("object.missing"));
}

#[test]
fn degraded_found_by_full_verify_is_not_undone_by_quick_sync() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let f = env.source("a.txt", b"conteudo");
    let id = {
        let mut o = open_repository(&cat, &env.repo_path()).unwrap();
        create_snapshot_from_files(&cat, &mut o.repo, &[f], APP)
            .unwrap()
            .snapshot_id
    };
    let objects = env.repo_path().join("objects");
    let sub = std::fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let obj = std::fs::read_dir(sub.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let original = std::fs::read(obj.path()).unwrap();
    let mut bad = original.clone();
    bad[16] ^= 1; // mesmo tamanho: só a verificação completa percebe
    std::fs::write(obj.path(), &bad).unwrap();

    let o = open_repository(&cat, &env.repo_path()).unwrap();
    let full = o.repo.verify(VerifyLevel::Full).unwrap();
    sync_catalog_with(&cat, &o.repo, &full.snapshots, VerifyLevel::Full).unwrap();
    assert_eq!(
        cat.snapshot(&id).unwrap().unwrap().status,
        SnapshotStatus::Degraded
    );
    drop(o);

    // Abrir de novo (sincronização rápida) não "conserta" o estado.
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(
        cat.snapshot(&id).unwrap().unwrap().status,
        SnapshotStatus::Degraded
    );

    // Objeto reparado + verificação completa limpa → concluído de novo.
    std::fs::write(obj.path(), &original).unwrap();
    let full = o.repo.verify(VerifyLevel::Full).unwrap();
    assert!(full.is_ok());
    sync_catalog_with(&cat, &o.repo, &full.snapshots, VerifyLevel::Full).unwrap();
    let rec = cat.snapshot(&id).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Committed);
    assert_eq!(rec.status_detail, None);
}
