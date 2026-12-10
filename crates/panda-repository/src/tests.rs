#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::fault::{FaultAction, FaultPlan};
use crate::format::SEGMENT_SIZE;
use std::collections::HashSet;

const APP: &str = "0.1.0-test";

fn new_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    Repository::init(&root, APP).unwrap();
    (dir, root)
}

/// Repositório no formato 1 (pedaços fixos), para os testes que dependem
/// do tamanho fixo e para compatibilidade.
pub(crate) fn new_repo_v1() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    Repository::init_with(&root, APP, NewRepoFormat::V1).unwrap();
    (dir, root)
}

fn sid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn name(s: &str) -> Vec<Name> {
    vec![Name::Text(s.into())]
}

/// Cria um snapshot com os arquivos dados e devolve o id.
fn snapshot(repo: &mut Repository, files: &[(&str, &[u8])]) -> String {
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for (n, data) in files {
        w.add_file(name(n), &mut &data[..]).unwrap();
    }
    w.commit().unwrap();
    id
}

fn committed_ids(repo: &Repository) -> HashSet<String> {
    repo.snapshots(VerifyLevel::Full)
        .unwrap()
        .into_iter()
        .filter(|s| s.state == SnapshotState::Committed)
        .map(|s| s.snapshot_id)
        .collect()
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn single_object_file(repo: &Repository, snapshot_id: &str) -> PathBuf {
    let (_, m) = repo.read_snapshot(snapshot_id).unwrap();
    let id = Id::parse(&m.entries[0].segments[0].object_id).unwrap();
    repo.paths().object(id)
}

// ---------------------------------------------------------------- criação

#[test]
fn init_creates_structure_header_and_restricted_acl() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let out = Repository::init(&root, APP).unwrap();
    assert!(out.acl_not_applied.is_none(), "{:?}", out.acl_not_applied);
    for d in DATA_DIRS {
        assert!(root.join(d).is_dir(), "{d}");
    }
    let sddl = panda_fs_windows::acl::dacl_sddl(&root).unwrap();
    assert!(sddl.starts_with("D:P"), "{sddl}");
    assert_eq!(out.header.stability, format::STABILITY_EXPERIMENTAL);
    assert_eq!(out.header.algorithms.crypto, "none");

    let (repo, rec) = Repository::open(&root).unwrap();
    assert!(rec.is_empty());
    assert_eq!(repo.header(), &out.header);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert!(v.snapshots.is_empty());
}

#[test]
fn init_refuses_non_empty_or_existing_repository_and_missing_parent() {
    let dir = tempfile::tempdir().unwrap();
    let busy = dir.path().join("ocupada");
    std::fs::create_dir(&busy).unwrap();
    std::fs::write(busy.join("arquivo.txt"), b"meu").unwrap();
    assert!(matches!(
        Repository::init(&busy, APP),
        Err(RepoError::NotEmpty)
    ));
    assert_eq!(std::fs::read(busy.join("arquivo.txt")).unwrap(), b"meu");
    assert_eq!(std::fs::read_dir(&busy).unwrap().count(), 1);

    let (_d, root) = new_repo();
    let header = std::fs::read(root.join(HEADER_FILE)).unwrap();
    assert!(matches!(
        Repository::init(&root, APP),
        Err(RepoError::NotEmpty)
    ));
    assert_eq!(std::fs::read(root.join(HEADER_FILE)).unwrap(), header);

    assert!(matches!(
        Repository::init(&dir.path().join("nao").join("existe"), APP),
        Err(RepoError::ParentMissing)
    ));
}

#[test]
fn init_resumes_after_interrupted_init() {
    // Queda antes do cabeçalho: só pastas vazias e o lock.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join(OBJECTS_DIR)).unwrap();
    std::fs::write(root.join(LOCK_FILE), b"").unwrap();
    assert!(matches!(
        Repository::open(&root),
        Err(RepoError::NotARepository)
    ));
    Repository::init(&root, APP).unwrap();
    Repository::open(&root).unwrap();
}

#[test]
fn open_refuses_future_format_without_touching_anything() {
    let (_d, root) = new_repo();
    let path = root.join(HEADER_FILE);
    let mut bytes = std::fs::read(&path).unwrap();
    // Versão 2 com hash recalculado (como um app futuro gravaria).
    bytes[4] = 2;
    let body = bytes.len() - 32;
    let h = blake3::hash(&bytes[..body]);
    bytes[body..].copy_from_slice(h.as_bytes());
    std::fs::write(&path, &bytes).unwrap();
    let before = std::fs::read(&path).unwrap();
    let err = Repository::open(&root).unwrap_err();
    assert_eq!(err.code(), "repo.unsupported_format", "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn open_refuses_tampered_header_and_missing_dirs() {
    let (_d, root) = new_repo();
    let path = root.join(HEADER_FILE);
    let orig = std::fs::read(&path).unwrap();
    let mut bad = orig.clone();
    bad[20] ^= 1;
    std::fs::write(&path, &bad).unwrap();
    assert_eq!(Repository::open(&root).unwrap_err().code(), "repo.corrupt");
    std::fs::write(&path, &orig).unwrap();

    std::fs::remove_dir(root.join(COMMITS_DIR)).unwrap();
    assert!(matches!(
        Repository::open(&root),
        Err(RepoError::MissingDir(COMMITS_DIR))
    ));
}

#[test]
fn second_open_is_busy_until_first_closes() {
    let (_d, root) = new_repo();
    let first = Repository::open(&root).unwrap();
    assert!(matches!(Repository::open(&root), Err(RepoError::Busy)));
    drop(first);
    Repository::open(&root).unwrap();
}

#[test]
fn junction_as_repository_root_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    Repository::init(&real, APP).unwrap();
    let link = dir.path().join("link");
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&real)
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert_eq!(
        Repository::open(&link).unwrap_err().code(),
        "repo.reparse_point"
    );
}

// ---------------------------------------------------------------- escrita

#[test]
fn roundtrip_empty_small_and_multi_segment_files() {
    let (_d, root) = new_repo_v1();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let seg = SEGMENT_SIZE as usize;
    let big = pattern(2 * seg + 123, 7);
    let exact = pattern(seg, 9);
    let id = snapshot(
        &mut repo,
        &[
            ("vazio.bin", b""),
            ("pequeno.txt", b"ola"),
            ("grande.bin", &big),
            ("exato.bin", &exact),
        ],
    );
    let (commit, manifest) = repo.read_snapshot(&id).unwrap();
    assert_eq!(commit.entry_count, 4);
    assert_eq!(commit.logical_bytes, (3 + big.len() + exact.len()) as u64);
    let by_name = |n: &str| {
        manifest
            .entries
            .iter()
            .find(|e| e.display_path() == n)
            .unwrap()
            .clone()
    };
    assert_eq!(by_name("vazio.bin").segments.len(), 0);
    assert_eq!(by_name("grande.bin").segments.len(), 3);
    assert_eq!(by_name("exato.bin").segments.len(), 1);
    assert_eq!(
        by_name("grande.bin").content_hash,
        Some(blake3::hash(&big).to_hex().to_string())
    );

    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(
        v.snapshots[0].content_bytes_verified,
        (3 + big.len() + exact.len()) as u64
    );
    assert_eq!(v.orphan_objects, 0);
    assert_eq!(v.temp_files, 0);
    assert_eq!(v.pending_journal_entries, 0);
}

#[test]
fn reopening_lists_the_same_snapshots() {
    let (_d, root) = new_repo();
    let (a, b) = {
        let (mut repo, _) = Repository::open(&root).unwrap();
        (
            snapshot(&mut repo, &[("a", b"1")]),
            snapshot(&mut repo, &[("b", b"2")]),
        )
    };
    let (repo, rec) = Repository::open(&root).unwrap();
    assert!(rec.is_empty());
    let list = repo.snapshots(VerifyLevel::Quick).unwrap();
    let ids: Vec<_> = list.iter().map(|s| s.snapshot_id.clone()).collect();
    assert_eq!(ids, vec![a, b], "ordem de commit");
}

#[test]
fn identical_content_reuses_verified_objects() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    w.add_file(name("a.txt"), &mut &b"mesmo"[..]).unwrap();
    w.add_file(name("b.txt"), &mut &b"mesmo"[..]).unwrap();
    let out = w.commit().unwrap();
    assert_eq!(out.new_objects, 1);
    assert_eq!(out.commit.object_count, 1);
    let out2 = {
        let id2 = sid();
        let mut w = repo.begin_snapshot(&id2, APP).unwrap();
        w.add_file(name("c.txt"), &mut &b"mesmo"[..]).unwrap();
        w.commit().unwrap()
    };
    assert_eq!((out2.new_objects, out2.reused_objects), (0, 1));
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn unicode_and_lone_surrogate_names_roundtrip() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sid();
    let lone = Name::from_utf16(&[0x0061, 0xDC00, 0x0062]);
    let long = Name::Text(format!("{}ção.txt", "x".repeat(240)));
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    w.add_file(vec![lone.clone()], &mut &b"1"[..]).unwrap();
    w.add_file(vec![Name::Text("日本語 ✓.txt".into())], &mut &b"2"[..])
        .unwrap();
    w.add_file(vec![long.clone()], &mut &b"3"[..]).unwrap();
    w.commit().unwrap();
    let (_, m) = repo.read_snapshot(&id).unwrap();
    let names: Vec<_> = m.entries.iter().map(|e| e.path[0].clone()).collect();
    assert!(names.contains(&lone));
    assert!(names.contains(&long));
}

#[test]
fn invalid_and_duplicate_paths_are_rejected() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for bad in ["..", "a\\b", "c:d", ""] {
        assert_eq!(
            w.add_file(name(bad), &mut &b"x"[..]).unwrap_err().code(),
            "repo.invalid_entry_path",
            "{bad:?}"
        );
    }
    w.add_file(name("Relatório.TXT"), &mut &b"x"[..]).unwrap();
    assert!(matches!(
        w.add_file(name("relatório.txt"), &mut &b"y"[..]),
        Err(RepoError::DuplicatePath(_))
    ));
    w.commit().unwrap();
}

#[test]
fn snapshot_id_cannot_be_reused() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = snapshot(&mut repo, &[("a", b"1")]);
    assert!(matches!(
        repo.begin_snapshot(&id, APP),
        Err(RepoError::SnapshotExists(_))
    ));
    assert!(matches!(
        repo.begin_snapshot("nao-e-uuid", APP),
        Err(RepoError::InvalidSnapshotId)
    ));
}

#[test]
fn corrupt_existing_object_is_never_overwritten() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let first = snapshot(&mut repo, &[("a", b"conteudo")]);
    let obj = single_object_file(&repo, &first);
    let mut bytes = std::fs::read(&obj).unwrap();
    bytes[17] ^= 0xFF;
    std::fs::write(&obj, &bytes).unwrap();

    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    let err = w.add_file(name("b"), &mut &b"conteudo"[..]).unwrap_err();
    assert_eq!(err.code(), "repo.object_corrupt");
    w.abandon().unwrap();
    assert_eq!(std::fs::read(&obj).unwrap(), bytes, "objeto não pode mudar");
    assert!(!committed_ids(&repo).contains(&id));
}

// ---------------------------------------------------- falhas e recuperação

/// Fase 13e: a releitura do objeto acontece antes de publicar. Se o que
/// ficou no temporário não confere, o objeto não ganha nome definitivo, o
/// temporário some e o snapshot não é concluído.
#[test]
fn object_that_does_not_read_back_is_never_published() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let before = snapshot(&mut repo, &[("base", b"base")]);
    let objects_before = object_files(&repo);
    repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::ObjectTempWritten,
        skip: 1,
        action: FaultAction::CorruptReadBack,
    }));
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    // 1º objeto passa (skip 1); o 2º é corrompido na releitura.
    w.add_file(name("um"), &mut &b"primeiro"[..]).unwrap();
    let err = w.add_file(name("dois"), &mut &b"segundo"[..]).unwrap_err();
    assert_eq!(err.code(), "repo.verify_after_write_failed", "{err}");
    w.abandon().unwrap();
    let after = object_files(&repo);
    assert_eq!(after.len(), objects_before.len() + 1, "só o 1º publicado");
    assert!(
        read_dir(&repo.paths().tmp).unwrap().is_empty(),
        "temporário removido"
    );
    assert!(!committed_ids(&repo).contains(&id));
    assert!(committed_ids(&repo).contains(&before));
    drop(repo);
    let (repo, _) = Repository::open(&root).unwrap();
    assert_eq!(repo.verify(VerifyLevel::Full).unwrap().problems.len(), 0);
}

fn object_files(repo: &Repository) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in std::fs::read_dir(&repo.paths().objects).unwrap() {
        let d = d.unwrap().path();
        if !d.is_dir() {
            continue;
        }
        for f in std::fs::read_dir(d).unwrap() {
            out.push(f.unwrap().path());
        }
    }
    out
}

#[test]
fn injected_error_at_each_point_never_publishes_a_false_snapshot() {
    for point in FaultPoint::ALL {
        let (_d, root) = new_repo();
        let baseline = {
            let (mut repo, _) = Repository::open(&root).unwrap();
            snapshot(&mut repo, &[("base", b"base")])
        };
        let id = sid();
        {
            let (mut repo, _) = Repository::open(&root).unwrap();
            repo.set_fault_plan(Some(FaultPlan {
                point,
                // No 2º objeto, para haver um objeto já publicado antes.
                skip: u32::from(matches!(
                    point,
                    FaultPoint::ObjectTempWritten
                        | FaultPoint::ObjectBeforePublish
                        | FaultPoint::ObjectPublished
                )),
                action: FaultAction::Error,
            }));
            let result = (|| -> Result<CommitOutcome, RepoError> {
                let mut w = repo.begin_snapshot(&id, APP)?;
                w.add_file(name("um"), &mut &b"primeiro"[..])?;
                w.add_file(name("dois"), &mut &b"segundo"[..])?;
                w.commit()
            })();
            let err = result.unwrap_err();
            assert_eq!(err.code(), "repo.fault_injected", "{point:?}: {err}");
        }
        let (repo, rec) = Repository::open(&root).unwrap();
        let committed = committed_ids(&repo);
        assert!(committed.contains(&baseline), "{point:?}");
        if point.is_after_commit() {
            assert!(committed.contains(&id), "{point:?}: commit já era durável");
        } else {
            assert!(!committed.contains(&id), "{point:?}: snapshot falso");
            assert!(!repo.paths().commit(&id).exists(), "{point:?}");
            assert_eq!(rec.abandoned, vec![id.clone()], "{point:?}");
        }
        if point == FaultPoint::CommitPublished {
            assert_eq!(rec.completed, vec![id.clone()]);
        }
        let v = repo.verify(VerifyLevel::Full).unwrap();
        assert!(v.is_ok(), "{point:?}: {v:?}");
        assert_eq!(v.temp_files, 0, "{point:?}");
        assert_eq!(v.pending_journal_entries, 0, "{point:?}");
    }
}

#[test]
fn leftovers_from_a_crash_are_recovered_on_open() {
    let (_d, root) = new_repo();
    let paths = RepoPaths::new(&root);
    // Simula o que uma queda deixa: journal sem commit e temporário.
    let id = sid();
    let journal = format::JournalRecord {
        format_version: 1,
        repository_id: {
            let (r, _) = Repository::open(&root).unwrap();
            r.id().to_owned()
        },
        snapshot_id: id.clone(),
        started_at: now_utc(),
        app_version: APP.into(),
    };
    let (bytes, _) = envelope::seal(Kind::Journal, &serde_json::to_vec(&journal).unwrap());
    std::fs::write(paths.journal_entry(&id), bytes).unwrap();
    std::fs::write(paths.tmp.join("x.tmp"), b"meio objeto").unwrap();

    let (repo, rec) = Repository::open(&root).unwrap();
    assert_eq!(rec.abandoned, vec![id]);
    assert_eq!(rec.temp_files_removed, 1);
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(v.is_ok(), "{v:?}");
}

#[test]
fn writer_dropped_without_commit_is_resolved_before_next_snapshot() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let dropped = sid();
    {
        let mut w = repo.begin_snapshot(&dropped, APP).unwrap();
        w.add_file(name("x"), &mut &b"orfao"[..]).unwrap();
    }
    let ok = snapshot(&mut repo, &[("y", b"bom")]);
    let committed = committed_ids(&repo);
    assert!(committed.contains(&ok));
    assert!(!committed.contains(&dropped));
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.orphan_objects, 1, "objeto do snapshot abandonado fica");
}

// ---------------------------------------------------------- corrupção

#[test]
fn corruption_degrades_only_the_affected_snapshot() {
    type Corrupt = fn(&Repository, &str);
    let cases: [(&str, Corrupt, VerifyLevel, &str); 6] = [
        (
            "bit no objeto",
            |r, s| {
                let p = single_object_file(r, s);
                let mut b = std::fs::read(&p).unwrap();
                b[17] ^= 1;
                std::fs::write(&p, b).unwrap();
            },
            VerifyLevel::Full,
            "object.corrupt",
        ),
        (
            "objeto truncado",
            |r, s| {
                let p = single_object_file(r, s);
                let b = std::fs::read(&p).unwrap();
                std::fs::write(&p, &b[..b.len() - 1]).unwrap();
            },
            VerifyLevel::Quick,
            "object.size_mismatch",
        ),
        (
            "objeto removido",
            |r, s| std::fs::remove_file(single_object_file(r, s)).unwrap(),
            VerifyLevel::Quick,
            "object.missing",
        ),
        (
            "manifest alterado",
            |r, s| {
                let c = r.read_commit(s).unwrap();
                let p = r.paths().manifest(Id::parse(&c.manifest_id).unwrap());
                let mut b = std::fs::read(&p).unwrap();
                b[30] ^= 1;
                std::fs::write(&p, b).unwrap();
            },
            VerifyLevel::Quick,
            "manifest.corrupt",
        ),
        (
            "manifest removido",
            |r, s| {
                let c = r.read_commit(s).unwrap();
                std::fs::remove_file(r.paths().manifest(Id::parse(&c.manifest_id).unwrap()))
                    .unwrap();
            },
            VerifyLevel::Quick,
            "manifest.missing",
        ),
        (
            "commit alterado",
            |r, s| {
                let p = r.paths().commit(s);
                let mut b = std::fs::read(&p).unwrap();
                b[25] ^= 1;
                std::fs::write(&p, b).unwrap();
            },
            VerifyLevel::Quick,
            "commit.unreadable",
        ),
    ];
    for (label, corrupt, level, code) in cases {
        let (_d, root) = new_repo();
        let (mut repo, _) = Repository::open(&root).unwrap();
        let good = snapshot(&mut repo, &[("bom", b"intacto")]);
        let bad = snapshot(&mut repo, &[("ruim", b"vai estragar")]);
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
        corrupt(&repo, &bad);
        let v = repo.verify(level).unwrap();
        assert!(!v.is_ok(), "{label}");
        let s_bad = v.snapshots.iter().find(|s| s.snapshot_id == bad).unwrap();
        let s_good = v.snapshots.iter().find(|s| s.snapshot_id == good).unwrap();
        assert_eq!(s_bad.state, SnapshotState::Degraded, "{label}");
        assert!(
            s_bad.problems.iter().any(|p| p.code == code),
            "{label}: {:?}",
            s_bad.problems
        );
        assert_eq!(s_good.state, SnapshotState::Committed, "{label}");
        // Reabrir não "conserta" nem apaga nada em silêncio.
        drop(repo);
        let (repo, rec) = Repository::open(&root).unwrap();
        assert!(rec.is_empty(), "{label}");
        assert!(!repo.verify(level).unwrap().is_ok(), "{label}");
    }
}

#[test]
fn quick_verify_misses_same_size_bit_flip_but_full_catches_it() {
    // Documenta o limite da verificação rápida.
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let s = snapshot(&mut repo, &[("a", b"dados")]);
    let p = single_object_file(&repo, &s);
    let mut b = std::fs::read(&p).unwrap();
    b[16] ^= 1;
    std::fs::write(&p, b).unwrap();
    assert!(repo.verify(VerifyLevel::Quick).unwrap().is_ok());
    assert!(!repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn unexpected_files_are_reported_not_ignored() {
    let (_d, root) = new_repo();
    std::fs::write(root.join(OBJECTS_DIR).join("desktop.ini"), b"x").unwrap();
    std::fs::write(root.join(COMMITS_DIR).join("lixo"), b"x").unwrap();
    let (repo, _) = Repository::open(&root).unwrap();
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert_eq!(v.unexpected_files.len(), 2, "{:?}", v.unexpected_files);
}

// ------------------------------------------------------- manifest versão 2

fn names(parts: &[&str]) -> Vec<Name> {
    parts.iter().map(|p| Name::Text((*p).into())).collect()
}

#[test]
fn directories_metadata_and_skipped_items_roundtrip() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    w.set_source_label(Some(Name::Text("Documentos".into())))
        .unwrap();
    let t = Times {
        created: 133_000_000_000_000_000,
        modified: 133_000_000_000_000_123,
        changed: None,
    };
    w.add_directory(
        names(&["vazia"]),
        EntryMeta::basic(Some(t), Some(0x2), None),
    )
    .unwrap();
    w.add_directory(names(&["sub"]), EntryMeta::basic(Some(t), Some(0), None))
        .unwrap();
    w.add_directory(names(&["sub", "mais"]), EntryMeta::basic(None, None, None))
        .unwrap();
    let c = w
        .capture_file(names(&["sub", "mais", "a.txt"]), &mut &b"abc"[..])
        .unwrap()
        .unwrap();
    // Bits fora do conjunto suportado são descartados (só 0x1|0x2|0x4).
    w.push_file(c, EntryMeta::basic(Some(t), Some(0x1 | 0x20), Some(0xABCD)))
        .unwrap();
    assert!(w.set_source_identity(Some("x".into())).is_err());
    w.set_source_identity(Some(format!("{:016x}:{:032x}", 0x1234u64, 0x99u128)))
        .unwrap();
    w.add_skipped(
        names(&["sub", "link"]),
        SkipReason::Link,
        Some("x".repeat(1000)),
    );
    let out = w.commit().unwrap();
    assert_eq!(out.commit.entry_count, 4);
    assert_eq!(out.commit.logical_bytes, 3);
    assert_eq!(out.commit.object_count, 1);

    let (_, m) = repo.read_snapshot(&id).unwrap();
    assert_eq!(m.format_version, format::MANIFEST_V4);
    assert_eq!(m.preservation, format::PRESERVATION_V4);
    assert_eq!(m.source_label, Some(Name::Text("Documentos".into())));
    assert_eq!(m.file_count(), 1);
    let file = m.entries.iter().find(|e| !e.is_dir()).unwrap();
    assert_eq!(file.times, Some(t));
    assert_eq!(file.attributes, Some(0x1));
    assert_eq!(
        file.file_id.as_deref(),
        Some(&*format!("{:032x}", 0xABCDu128))
    );
    assert_eq!(
        m.source_identity.as_deref(),
        Some(&*format!("{:016x}:{:032x}", 0x1234u64, 0x99u128))
    );
    assert_eq!(m.skipped.len(), 1);
    assert_eq!(m.skipped[0].reason, SkipReason::Link);
    assert_eq!(
        m.skipped[0].detail.as_ref().unwrap().chars().count(),
        format::MAX_SKIP_DETAIL_CHARS
    );
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.snapshots[0].skipped_count, Some(1));
    assert_eq!(v.snapshots[0].manifest_version, Some(4));
}

#[test]
fn entries_need_their_folder_first_and_unique_names() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let mut w = repo.begin_snapshot(&sid(), APP).unwrap();
    assert_eq!(
        w.add_directory(names(&["a", "b"]), EntryMeta::basic(None, None, None))
            .unwrap_err()
            .code(),
        "repo.invalid_entry_path"
    );
    assert_eq!(
        w.add_file(names(&["a", "f"]), &mut &b"x"[..])
            .unwrap_err()
            .code(),
        "repo.invalid_entry_path"
    );
    w.add_file(names(&["a"]), &mut &b"x"[..]).unwrap();
    // "a" é arquivo: não serve de pasta, e o nome não pode repetir.
    assert!(
        w.add_directory(names(&["a", "b"]), EntryMeta::basic(None, None, None))
            .is_err()
    );
    assert_eq!(
        w.add_directory(names(&["A"]), EntryMeta::basic(None, None, None))
            .unwrap_err()
            .code(),
        "repo.duplicate_path"
    );
    w.commit().unwrap();
}

#[test]
fn discarded_capture_is_not_in_the_manifest_and_leaves_an_orphan() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    let discarded = w
        .capture_file(names(&["mudou.txt"]), &mut &b"versao lida"[..])
        .unwrap()
        .unwrap();
    drop(discarded);
    w.add_skipped(names(&["mudou.txt"]), SkipReason::ChangedDuringRead, None);
    w.add_file(names(&["ok.txt"]), &mut &b"ok"[..]).unwrap();
    w.commit().unwrap();
    let (_, m) = repo.read_snapshot(&id).unwrap();
    assert_eq!(m.entries.len(), 1);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.orphan_objects, 1);
}

#[test]
fn source_read_error_is_returned_separately_from_repository_errors() {
    struct Failing;
    impl std::io::Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from_raw_os_error(33))
        }
    }
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let mut w = repo.begin_snapshot(&sid(), APP).unwrap();
    let inner = w.capture_file(names(&["x"]), &mut Failing).unwrap();
    assert_eq!(inner.unwrap_err().raw_os_error(), Some(33));
    // O mesmo caminho continua livre para ser registrado.
    w.add_file(names(&["x"]), &mut &b"1"[..]).unwrap();
    w.commit().unwrap();
}

#[test]
fn read_object_checks_identity_and_length() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = snapshot(&mut repo, &[("a", b"conteudo")]);
    let (_, m) = repo.read_snapshot(&id).unwrap();
    let seg = &m.entries[0].segments[0];
    let oid = Id::parse(&seg.object_id).unwrap();
    assert_eq!(repo.read_object(oid, seg.len).unwrap(), b"conteudo");
    assert!(repo.read_object(oid, seg.len + 1).is_err());
    let p = repo.paths().object(oid);
    let mut b = std::fs::read(&p).unwrap();
    b[16] ^= 1;
    std::fs::write(&p, b).unwrap();
    assert_eq!(
        repo.read_object(oid, seg.len).unwrap_err().code(),
        "repo.object_corrupt"
    );
}

#[test]
fn manifest_from_a_future_version_is_reported_as_unsupported_not_corrupt() {
    let (_d, root) = new_repo();
    let (repo, _) = Repository::open(&root).unwrap();
    let snap = sid();
    let json = format!(
        r#"{{"formatVersion":5,"repositoryId":"{}","snapshotId":"{snap}","createdAt":"t","preservation":"x","entries":[],"campoNovo":1}}"#,
        repo.id()
    );
    let (bytes, mid) = envelope::seal(Kind::Manifest, json.as_bytes());
    std::fs::write(repo.paths().manifest(mid), bytes).unwrap();
    let commit = CommitRecord {
        format_version: 1,
        repository_id: repo.id().into(),
        snapshot_id: snap.clone(),
        manifest_id: mid.to_hex(),
        started_at: "a".into(),
        committed_at: "b".into(),
        entry_count: 0,
        logical_bytes: 0,
        object_count: 0,
    };
    let (bytes, _) = envelope::seal(Kind::Commit, &serde_json::to_vec(&commit).unwrap());
    std::fs::write(repo.paths().commit(&snap), bytes).unwrap();
    assert_eq!(
        repo.read_snapshot(&snap).unwrap_err().code(),
        "repo.unsupported_format"
    );
    let check = repo
        .check_snapshot(
            &snap,
            VerifyLevel::Quick,
            &mut HashSet::new(),
            &mut HashSet::new(),
        )
        .problems;
    assert_eq!(check[0].code, "manifest.unsupported_version");
}

#[test]
fn carried_entries_need_their_objects_and_keep_current_metadata() {
    let (_d, root) = new_repo();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let big = pattern(SEGMENT_SIZE as usize + 7, 1);
    let first = snapshot(&mut repo, &[("a.bin", &big), ("b.txt", b"beta")]);
    let (_, m1) = repo.read_snapshot(&first).unwrap();
    let t = Times {
        created: 1,
        modified: 2,
        changed: None,
    };

    let second = sid();
    let mut w = repo.begin_snapshot(&second, APP).unwrap();
    for e in &m1.entries {
        w.push_existing(e, EntryMeta::basic(Some(t), Some(0x2), None))
            .unwrap();
    }
    // Pasta não pode ser "reaproveitada" (vai por add_directory).
    let mut dir = m1.entries[0].clone();
    dir.path = name("pasta");
    dir.kind = EntryKind::Directory;
    assert!(matches!(
        w.push_existing(&dir, EntryMeta::basic(None, None, None)),
        Err(RepoError::InvalidEntryPath(_))
    ));
    // Caminho repetido continua recusado.
    assert!(matches!(
        w.push_existing(&m1.entries[1], EntryMeta::basic(None, None, None)),
        Err(RepoError::DuplicatePath(_))
    ));
    let out = w.commit().unwrap();
    assert_eq!(out.carried_entries, 2);
    assert_eq!(out.new_objects, 0);
    assert_eq!(out.reused_objects, 3);
    assert_eq!(out.commit.object_count, 3);
    let (_, m2) = repo.read_snapshot(&second).unwrap();
    assert_eq!(m2.entries[0].segments, m1.entries[0].segments);
    assert_eq!(m2.entries[0].times, Some(t));
    assert_eq!(m2.entries[0].attributes, Some(0x2));
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());

    // Objeto ausente: a entrada é recusada, nada é publicado com buraco.
    let b_obj = {
        let id = Id::parse(&m1.entries[1].segments[0].object_id).unwrap();
        repo.paths().object(id)
    };
    std::fs::remove_file(&b_obj).unwrap();
    let third = sid();
    let mut w = repo.begin_snapshot(&third, APP).unwrap();
    let err = w
        .push_existing(&m1.entries[1], EntryMeta::basic(None, None, None))
        .unwrap_err();
    assert_eq!(err.code(), "repo.object_missing");
    w.abandon().unwrap();
    assert!(!committed_ids(&repo).contains(&third));
}
