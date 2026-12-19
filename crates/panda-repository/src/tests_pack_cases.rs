// Casos dos formatos com pacotes (4 e 5), incluídos duas vezes por
// `tests_pack.rs` com `FORMAT` diferente. Gravação e leitura, reuso, queda
// em cada ponto, releitura que não confere, adulterações, índice perdido ou
// corrompido, coleta de lixo e conferência sem chave.

use crate::*;
use crate::pack::TEST_LIMITS;
use std::collections::BTreeMap;

const APP: &str = "0.1.0-test";
const PW: &str = "senha-de-teste-123";
const P: ChunkParams = ChunkParams {
    min: 4096,
    avg: 16384,
    max: 65536,
};

/// Pacotes pequenos (~200 KiB) e um arquivo de índice a cada 3 pacotes.
struct Small;
impl Small {
    fn on() -> Self {
        TEST_LIMITS.with(|c| c.set(Some((200 * 1024, 3))));
        Self
    }
}
impl Drop for Small {
    fn drop(&mut self) {
        TEST_LIMITS.with(|c| c.set(None));
    }
}

fn new_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    Repository::init_encrypted_format(&root, APP, P, PW.as_bytes(), KdfParams::FLOOR, FORMAT)
        .unwrap();
    (dir, root)
}

fn open(root: &Path) -> Repository {
    Repository::open_with(root, &Credentials::password(PW))
        .unwrap()
        .0
}

fn noise(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed)
        .finalize_xof()
        .fill(&mut out);
    out
}

/// Arquivos variados: pequenos (um pedaço cada) e alguns de vários pedaços.
fn sample(seed: &str) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    for i in 0..60 {
        let len = 10 + (i * 37) % 3000;
        v.push((
            format!("p{i}.txt"),
            noise(format!("{seed}{i}").as_bytes(), len),
        ));
    }
    for i in 0..4 {
        v.push((
            format!("g{i}.bin"),
            noise(format!("{seed}g{i}").as_bytes(), 300_000 + i * 1000),
        ));
    }
    v
}

fn backup(
    repo: &mut Repository,
    files: &[(String, Vec<u8>)],
) -> Result<(String, CommitOutcome), RepoError> {
    let id = uuid::Uuid::new_v4().to_string();
    let mut w = repo.begin_snapshot(&id, APP)?;
    for (n, data) in files {
        w.add_file(vec![Name::Text(n.clone())], &mut &data[..])?;
    }
    Ok((id, w.commit()?))
}

fn contents(repo: &Repository, snap: &str) -> BTreeMap<String, Vec<u8>> {
    let (_, m) = repo.read_snapshot(snap).unwrap();
    m.entries
        .iter()
        .filter(|e| !e.is_dir())
        .map(|e| {
            let mut out = Vec::new();
            for s in &e.segments {
                out.extend(
                    repo.read_object(Id::parse(&s.object_id).unwrap(), s.len)
                        .unwrap(),
                );
            }
            (e.display_path(), out)
        })
        .collect()
}

fn expected(files: &[(String, Vec<u8>)]) -> BTreeMap<String, Vec<u8>> {
    files.iter().cloned().collect()
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn backup_and_read_back_through_packs() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let header = Repository::probe(&root).unwrap();
    assert_eq!(header.format_version, FORMAT);
    assert!(header.is_encrypted() && header.is_packed());
    let files = sample("a");
    let mut repo = open(&root);
    let (snap, out) = backup(&mut repo, &files).unwrap();
    assert!(out.new_objects > 60);
    assert_eq!(contents(&repo, &snap), expected(&files));
    // Nada em objects\; vários pacotes e arquivos de índice.
    assert!(files_in(&repo.paths().objects).is_empty());
    let packs = files_in(&repo.paths().packs);
    assert!(packs.len() >= 4, "{}", packs.len());
    assert!(files_in(&repo.paths().index).len() >= 2);
    for level in [VerifyLevel::Quick, VerifyLevel::Full] {
        let v = repo.verify(level).unwrap();
        assert!(v.is_ok(), "{level:?}: {v:?}");
        assert_eq!(v.stored_packs, packs.len() as u64);
        assert_eq!((v.orphan_packs, v.orphan_objects), (0, 0));
    }
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.nonces_checked > out.new_objects, "{v:?}");
    drop(repo);
    let repo = open(&root);
    assert_eq!(contents(&repo, &snap), expected(&files));
    // Sem a chave: cada pacote confere pelo nome e pela estrutura.
    let inv = inventory::inventory(&root).unwrap();
    assert_eq!(inv.packs.len(), packs.len());
    assert!(
        !inv.index.is_empty() && inv.foreign.is_empty(),
        "{:?}",
        inv.foreign
    );
    for f in inv.packs.iter().chain(&inv.index) {
        let bytes = std::fs::read(&f.path).unwrap();
        inventory::check_file(&header, f, &bytes).unwrap();
    }
}

#[test]
fn unchanged_content_is_reused_without_new_packs() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let files = sample("b");
    backup(&mut repo, &files).unwrap();
    let before = files_in(&repo.paths().packs);
    let (snap, out) = backup(&mut repo, &files).unwrap();
    assert_eq!(out.new_objects, 0);
    assert!(out.reused_objects > 60);
    assert_eq!(files_in(&repo.paths().packs), before);
    assert_eq!(contents(&repo, &snap), expected(&files));
    // Um arquivo novo: só um pacote a mais. Menor que o pedaço mínimo
    // (P.min), para ser sempre um pedaço só: com 5000 bytes o corte, que
    // depende da chave sorteada do repositório, às vezes dava dois.
    let mut more = files.clone();
    more.push(("novo.txt".into(), noise(b"novo", 3000)));
    let (snap, out) = backup(&mut repo, &more).unwrap();
    assert_eq!(out.new_objects, 1);
    assert_eq!(files_in(&repo.paths().packs).len(), before.len() + 1);
    assert_eq!(contents(&repo, &snap), expected(&more));
    // O incremental (sem reler a origem) aceita os pedaços dos pacotes.
    let (_, m) = repo.read_snapshot(&snap).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for e in &m.entries {
        w.push_existing(e, EntryMeta::default()).unwrap();
    }
    let out = w.commit().unwrap();
    assert_eq!(
        (out.new_objects, out.carried_entries),
        (0, m.entries.len() as u64)
    );
    assert_eq!(contents(&repo, &id), expected(&more));
}

#[test]
fn a_failure_at_every_point_never_leaves_a_false_snapshot() {
    let _s = Small::on();
    let files = sample("c");
    for point in FaultPoint::ALL_PACKED {
        let (_d, root) = new_repo();
        let mut repo = open(&root);
        let (first, _) = backup(&mut repo, &sample("base")).unwrap();
        repo.set_fault_plan(Some(FaultPlan {
            point,
            skip: 0,
            action: FaultAction::Error,
        }));
        let err = backup(&mut repo, &files).expect_err(point.name());
        assert_eq!(err.code(), "repo.fault_injected", "{point:?}");
        drop(repo);
        let mut repo = open(&root);
        let (names, _) = repo.commit_names().unwrap();
        let expected_count = if point.is_after_commit() { 2 } else { 1 };
        assert_eq!(names.len(), expected_count, "{point:?}");
        assert_eq!(contents(&repo, &first), expected(&sample("base")));
        let v = repo.verify(VerifyLevel::Full).unwrap();
        assert!(v.is_ok(), "{point:?}: {v:?}");
        // De novo, sem falha: conclui e lê igual; a coleta limpa as sobras.
        let (snap, _) = backup(&mut repo, &files).unwrap();
        assert_eq!(contents(&repo, &snap), expected(&files), "{point:?}");
        repo.collect_garbage(&[]).unwrap();
        let v = repo.verify(VerifyLevel::Full).unwrap();
        assert!(
            v.is_ok() && v.orphan_packs == 0 && v.orphan_objects == 0,
            "{point:?}: {v:?}"
        );
        assert!(files_in(&repo.paths().tmp).is_empty());
    }
}

#[test]
fn a_pack_that_does_not_read_back_is_never_published() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::PackTempWritten,
        skip: 0,
        action: FaultAction::CorruptReadBack,
    }));
    let err = backup(&mut repo, &sample("d")).unwrap_err();
    assert!(
        matches!(err, RepoError::VerifyAfterWrite("pacote")),
        "{err:?}"
    );
    assert!(files_in(&repo.paths().packs).is_empty());
    assert!(files_in(&repo.paths().tmp).is_empty());
    assert!(repo.commit_names().unwrap().0.is_empty());
}

#[test]
fn chunks_indexed_before_a_crash_are_reused_by_the_next_backup() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let files = sample("e");
    let mut repo = open(&root);
    repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::ManifestTempWritten,
        skip: 0,
        action: FaultAction::Error,
    }));
    backup(&mut repo, &files).unwrap_err();
    drop(repo);
    let mut repo = open(&root);
    let (snap, out) = backup(&mut repo, &files).unwrap();
    assert_eq!(out.new_objects, 0, "{out:?}");
    assert_eq!(contents(&repo, &snap), expected(&files));
}

#[test]
fn a_changed_pack_is_caught_by_the_full_check_and_by_the_file_check() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let (snap, _) = backup(&mut repo, &sample("f")).unwrap();
    let pack = files_in(&repo.paths().packs)[0].clone();
    let id = Id::parse(pack.file_name().unwrap().to_str().unwrap()).unwrap();
    let mut bytes = std::fs::read(&pack).unwrap();
    bytes[100] ^= 1;
    std::fs::write(&pack, &bytes).unwrap();
    assert!(repo.verify(VerifyLevel::Quick).unwrap().is_ok());
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.problems.iter().any(|p| p.code == "pack.corrupt"), "{v:?}");
    let s = v.snapshots.iter().find(|s| s.snapshot_id == snap).unwrap();
    assert!(
        s.problems.iter().any(|p| p.code == "object.corrupt"),
        "{s:?}"
    );
    assert!(matches!(
        repo.check_pack_file(id),
        Err(RepoError::PackCorrupt(_))
    ));
    // Sem a chave também: o nome é o BLAKE3 do conteúdo.
    let rel = format!("packs/{}/{}", &id.to_hex()[..2], id.to_hex());
    let f = inventory::RepoFile {
        class: inventory::FileClass::Pack,
        rel,
        path: pack.clone(),
        size: bytes.len() as u64,
    };
    assert!(inventory::check_file(repo.header(), &f, &bytes).is_err());
    // Sumiu: ausente na rápida.
    std::fs::remove_file(&pack).unwrap();
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(v.problems.iter().any(|p| p.code == "pack.missing"), "{v:?}");
    assert!(matches!(
        repo.check_pack_file(id),
        Err(RepoError::ObjectMissing(_))
    ));
}

#[test]
fn a_lost_index_never_makes_the_collection_delete_data_in_use_and_can_be_rebuilt() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let files = sample("g");
    let mut repo = open(&root);
    let (snap, _) = backup(&mut repo, &files).unwrap();
    let packs = files_in(&repo.paths().packs);
    for f in files_in(&repo.paths().index) {
        std::fs::remove_file(f).unwrap();
    }
    drop(repo);
    let mut repo = open(&root);
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(!v.is_ok());
    // A coleta lê o índice de cada pacote fora do índice: nada em uso sai.
    let run = repo.collect_garbage(&[]).unwrap();
    assert_eq!(run.deleted_objects, 0, "{run:?}");
    assert_eq!(files_in(&repo.paths().packs), packs);
    let r = repo.rebuild_index().unwrap();
    assert_eq!(r.packs, packs.len() as u64);
    assert!(r.bad_packs.is_empty());
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    assert_eq!(contents(&repo, &snap), expected(&files));
    drop(repo);
    assert_eq!(contents(&open(&root), &snap), expected(&files));
}

#[test]
fn a_corrupted_index_file_blocks_the_collection_until_rebuilt() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let files = sample("h");
    let mut repo = open(&root);
    let (snap, _) = backup(&mut repo, &files).unwrap();
    let idx = files_in(&repo.paths().index)[0].clone();
    let mut bytes = std::fs::read(&idx).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 1;
    std::fs::write(&idx, &bytes).unwrap();
    drop(repo);
    let mut repo = open(&root);
    assert_eq!(repo.index_status().unwrap().problems.len(), 1);
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(
        v.problems.iter().any(|p| p.code == "index.corrupt"),
        "{v:?}"
    );
    assert!(matches!(
        repo.collect_garbage(&[]),
        Err(RepoError::GcBlocked(_))
    ));
    assert!(!repo.gc_simulate().unwrap().blocked.is_empty());
    let r = repo.rebuild_index().unwrap();
    assert!(r.bad_packs.is_empty());
    assert!(r.index_files_removed >= 1, "{r:?}");
    assert!(repo.index_status().unwrap().problems.is_empty());
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    assert_eq!(contents(&repo, &snap), expected(&files));
}

#[test]
fn the_collection_removes_packs_no_snapshot_uses_and_keeps_the_rest_whole() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let (s1, _) = backup(&mut repo, &sample("i1")).unwrap();
    let (s2, _) = backup(&mut repo, &sample("i2")).unwrap();
    let (s3, _) = backup(&mut repo, &sample("i3")).unwrap();
    let before = files_in(&repo.paths().packs).len();
    let plan = repo
        .gc_simulate_forgetting(std::slice::from_ref(&s2))
        .unwrap();
    let run = repo.collect_garbage(std::slice::from_ref(&s2)).unwrap();
    assert!(run.deleted_objects > 0);
    // Pacotes reempacotados também saem, mas não estavam na prévia (o
    // conteúdo em uso deles foi para pacotes novos).
    assert_eq!(
        run.deleted_objects - run.repacked_packs,
        plan.orphan_objects.len() as u64
    );
    assert_eq!(
        run.deleted_object_bytes,
        plan.orphan_objects.iter().map(|o| o.bytes).sum::<u64>()
    );
    let new_packs = run
        .repacked_packs
        .min(1)
        .max(u64::from(run.repacked_chunks > 0));
    assert!(
        files_in(&repo.paths().packs).len() as u64
            <= before as u64 - run.deleted_objects + run.repacked_packs.max(new_packs)
    );
    assert_eq!(contents(&repo, &s1), expected(&sample("i1")));
    assert_eq!(contents(&repo, &s3), expected(&sample("i3")));
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok() && v.orphan_packs == 0, "{v:?}");
    drop(repo);
    let mut repo = open(&root);
    assert_eq!(contents(&repo, &s1), expected(&sample("i1")));
    let run = repo.collect_garbage(&[s1, s3]).unwrap();
    assert!(run.deleted_objects > 0);
    assert!(files_in(&repo.paths().packs).is_empty());
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn a_failure_at_any_collection_step_leaves_the_remaining_snapshots_whole() {
    let _s = Small::on();
    for point in FaultPoint::GC_PACKED {
        let (_d, root) = new_repo();
        let mut repo = open(&root);
        let (s1, _) = backup(&mut repo, &sample("j1")).unwrap();
        let (s2, _) = backup(&mut repo, &sample("j2")).unwrap();
        repo.set_fault_plan(Some(FaultPlan {
            point,
            skip: 0,
            action: FaultAction::Error,
        }));
        repo.collect_garbage(std::slice::from_ref(&s2))
            .expect_err(point.name());
        drop(repo);
        let mut repo = open(&root);
        assert_eq!(contents(&repo, &s1), expected(&sample("j1")), "{point:?}");
        assert!(
            repo.verify(VerifyLevel::Full)
                .unwrap()
                .snapshots
                .iter()
                .all(|s| s.snapshot_id == s2 || s.state == SnapshotState::Committed)
        );
        repo.collect_garbage(std::slice::from_ref(&s2)).unwrap();
        let v = repo.verify(VerifyLevel::Full).unwrap();
        assert!(
            v.is_ok() && v.orphan_packs == 0 && v.orphan_objects == 0,
            "{point:?}: {v:?}"
        );
        assert_eq!(contents(&repo, &s1), expected(&sample("j1")));
    }
}

#[test]
fn the_header_rules_of_the_packed_formats() {
    let (_d, root) = new_repo();
    let h = Repository::probe(&root).unwrap();
    assert!(h.validate().is_ok());
    let mut no_packing = h.clone();
    no_packing.algorithms.packing = None;
    assert!(no_packing.validate().is_err());
    let mut v3_with_packing = h.clone();
    v3_with_packing.format_version = format::REPO_FORMAT_V3;
    assert!(v3_with_packing.validate().is_err());
    let mut other_target = h.clone();
    if let Some(p) = &mut other_target.algorithms.packing {
        p.target_size = 1024;
    }
    assert!(other_target.validate().is_err());
    let mut future = h;
    future.format_version = 6;
    assert!(future.validate().is_err());
    // Formato 3 continua sem pacotes.
    let d3 = tempfile::tempdir().unwrap();
    let r3 = d3.path().join("repo");
    Repository::init_encrypted(&r3, APP, P, PW.as_bytes(), KdfParams::FLOOR).unwrap();
    let h3 = Repository::probe(&r3).unwrap();
    assert!(h3.is_encrypted() && !h3.is_packed() && h3.algorithms.packing.is_none());
    assert!(!r3.join("packs").exists() && !r3.join("index").exists());
}

#[test]
fn an_index_from_another_repository_is_refused() {
    let _s = Small::on();
    let (_d1, r1) = new_repo();
    let (_d2, r2) = new_repo();
    let mut a = open(&r1);
    backup(&mut a, &sample("k")).unwrap();
    drop(a);
    for f in files_in(&r1.join("index")) {
        std::fs::copy(&f, r2.join("index").join(f.file_name().unwrap())).unwrap();
    }
    let b = open(&r2);
    let st = b.index_status().unwrap();
    assert!(!st.problems.is_empty() && st.packs == 0, "{st:?}");
}

/// Metade dos arquivos de `a` e metade de `b`: os pacotes de `a` ficam com
/// pedaços em uso e pedaços sem uso quando `a` sai.
fn half(a: &str, b: &str) -> Vec<(String, Vec<u8>)> {
    let (x, y) = (sample(a), sample(b));
    x.into_iter()
        .zip(y)
        .enumerate()
        .map(|(i, (x, y))| if i % 2 == 0 { x } else { y })
        .collect()
}

fn pack_bytes(repo: &Repository) -> u64 {
    files_in(&repo.paths().packs)
        .iter()
        .map(|p| std::fs::metadata(p).unwrap().len())
        .sum()
}

fn assert_whole(repo: &Repository, what: &str) {
    // No formato 4, `orphan_objects` são pedaços sem uso dentro de pacotes
    // que ficam (até 1/4 de cada um): esperado.
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok() && v.orphan_packs == 0, "{what}: {v:?}");
    let a = repo.nonce_audit().unwrap();
    assert!(
        a.duplicates.is_empty() && a.unreadable.is_empty(),
        "{what}: {a:?}"
    );
}

#[test]
fn repacking_keeps_the_snapshots_whole_and_frees_the_unused_part() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let (s1, _) = backup(&mut repo, &sample("k1")).unwrap();
    let (s2, _) = backup(&mut repo, &half("k1", "k2")).unwrap();
    let before = pack_bytes(&repo);
    let run = repo.collect_garbage(std::slice::from_ref(&s1)).unwrap();
    assert!(run.repacked_packs > 0 && run.repacked_chunks > 0, "{run:?}");
    assert!(run.repacked_bytes > 0);
    assert!(pack_bytes(&repo) < before);
    assert_eq!(contents(&repo, &s2), expected(&half("k1", "k2")));
    assert_whole(&repo, "depois de reempacotar");
    // Cada pacote que ficou tem menos de 1/4 sem uso.
    let refs: std::collections::HashSet<Id> = repo
        .read_snapshot(&s2)
        .unwrap()
        .1
        .entries
        .iter()
        .flat_map(|e| e.segments.iter().map(|s| Id::parse(&s.object_id).unwrap()))
        .collect();
    for meta in &repo.packs().unwrap().index.packs {
        let total: u64 = meta.entries.iter().map(|e| u64::from(e.len)).sum();
        let live: u64 = meta
            .entries
            .iter()
            .filter(|e| refs.contains(&e.id))
            .map(|e| u64::from(e.len))
            .sum();
        assert!((total - live) * 4 < total, "{}: {live} de {total}", meta.id);
    }
    // Nada mudou: a coleta seguinte não reempacota de novo.
    let again = repo.collect_garbage(&[]).unwrap();
    assert_eq!(again.repacked_packs, 0, "{again:?}");
    assert_eq!(again.deleted_objects, 0, "{again:?}");
    drop(repo);
    let repo = open(&root);
    assert_eq!(contents(&repo, &s2), expected(&half("k1", "k2")));
    assert_whole(&repo, "reaberto");
}

#[test]
fn small_packs_are_joined_once_they_add_up() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let mut snaps = Vec::new();
    for i in 0..12 {
        let files = vec![(format!("f{i}.txt"), noise(format!("m{i}").as_bytes(), 8000))];
        snaps.push((backup(&mut repo, &files).unwrap().0, files));
    }
    let before = files_in(&repo.paths().packs).len();
    assert!(before >= 12);
    let run = repo.collect_garbage(&[]).unwrap();
    assert_eq!(run.repacked_packs, before as u64, "{run:?}");
    assert!(run.repacked_chunks >= 12);
    assert!(files_in(&repo.paths().packs).len() < before);
    for (snap, files) in &snaps {
        assert_eq!(contents(&repo, snap), expected(files));
    }
    assert_whole(&repo, "pequenos juntados");
    assert_eq!(repo.collect_garbage(&[]).unwrap().repacked_packs, 0);
    // Poucos pequenos (somando menos que o limite) ficam como estão.
    let files = vec![("so.txt".to_owned(), noise(b"so", 8000))];
    backup(&mut repo, &files).unwrap();
    assert_eq!(repo.collect_garbage(&[]).unwrap().repacked_packs, 0);
}

#[test]
fn a_failure_at_any_repacking_step_never_loses_data_in_use() {
    let _s = Small::on();
    let points = [
        FaultPoint::PackTempWritten,
        FaultPoint::PackBeforePublish,
        FaultPoint::PackPublished,
        FaultPoint::IndexTempWritten,
        FaultPoint::IndexPublished,
        FaultPoint::GcIndexWritten,
        FaultPoint::GcObjectRemoved,
        FaultPoint::GcManifestRemoved,
    ];
    for point in points {
        for action in [FaultAction::Error, FaultAction::CorruptReadBack] {
            if action == FaultAction::CorruptReadBack && point != FaultPoint::PackTempWritten {
                continue;
            }
            let (_d, root) = new_repo();
            let mut repo = open(&root);
            let (s1, _) = backup(&mut repo, &sample("q1")).unwrap();
            let (s2, _) = backup(&mut repo, &half("q1", "q2")).unwrap();
            repo.set_fault_plan(Some(FaultPlan {
                point,
                skip: 0,
                action,
            }));
            let r = repo.collect_garbage(std::slice::from_ref(&s1));
            assert!(r.is_err(), "{point:?} {action:?}: {r:?}");
            drop(repo);
            let mut repo = open(&root);
            assert_eq!(
                contents(&repo, &s2),
                expected(&half("q1", "q2")),
                "{point:?} {action:?}"
            );
            repo.collect_garbage(std::slice::from_ref(&s1)).unwrap();
            repo.collect_garbage(&[]).unwrap();
            assert_eq!(contents(&repo, &s2), expected(&half("q1", "q2")));
            assert_whole(&repo, &format!("{point:?} {action:?}"));
        }
    }
}

#[test]
fn a_pack_that_does_not_match_its_key_is_left_alone_by_repacking() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let (s1, _) = backup(&mut repo, &sample("w1")).unwrap();
    let (s2, _) = backup(&mut repo, &half("w1", "w2")).unwrap();
    // Um byte trocado num pedaço de um pacote que seria reempacotado.
    let refs: std::collections::HashSet<Id> = repo
        .read_snapshot(&s2)
        .unwrap()
        .1
        .entries
        .iter()
        .flat_map(|e| e.segments.iter().map(|s| Id::parse(&s.object_id).unwrap()))
        .collect();
    let plan = repo.pack_plan(&refs).unwrap();
    let cands = repo.repack_candidates(&plan.keep, &refs, &plan.on_disk);
    let first = plan.keep.iter().find(|m| m.id == cands[0]).unwrap().clone();
    let path = repo
        .paths()
        .packs
        .join(&first.id.to_hex()[..2])
        .join(first.id.to_hex());
    let mut bytes = std::fs::read(&path).unwrap();
    let at = (first.entries[0].offset + 40) as usize;
    bytes[at] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    let run = repo.collect_garbage(std::slice::from_ref(&s1)).unwrap();
    assert!(
        run.unexpected_files
            .iter()
            .any(|u| u.contains(&first.id.to_hex())),
        "{run:?}"
    );
    // O pacote alterado continua lá, como estava (a verificação acusa).
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// Revisão interna do R45: a coleta só apaga um pacote fora do índice se a
/// outra cópia de cada pedaço em uso **confere com a chave**. Antes bastava
/// o arquivo do outro pacote existir: com essa cópia estragada, o único
/// pedaço bom ia embora.
#[test]
fn a_damaged_copy_never_counts_as_the_safe_copy_when_deleting() {
    let _s = Small::on();
    let (_d, root) = new_repo();
    let mut repo = open(&root);
    let (s1, _) = backup(&mut repo, &sample("d1")).unwrap();
    let (s2, _) = backup(&mut repo, &half("d1", "d2")).unwrap();
    // Reempacotamento cai antes do índice novo: pacotes novos fora do
    // índice, com cópias dos pedaços em uso que ainda estão nos antigos.
    repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::IndexTempWritten,
        skip: 0,
        action: FaultAction::Error,
    }));
    assert!(repo.collect_garbage(std::slice::from_ref(&s1)).is_err());
    drop(repo);
    let mut repo = open(&root);
    let refs: std::collections::HashSet<Id> = repo
        .read_snapshot(&s2)
        .unwrap()
        .1
        .entries
        .iter()
        .flat_map(|e| e.segments.iter().map(|s| Id::parse(&s.object_id).unwrap()))
        .collect();
    let store = repo.packs().unwrap();
    let mut target = None;
    for path in files_in(&repo.paths().packs) {
        let id = Id::parse(path.file_name().unwrap().to_str().unwrap()).unwrap();
        if store.index.contains_pack(id) {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let entries = repo.open_pack(id, &bytes).unwrap();
        if let Some(e) = entries.iter().find(|e| refs.contains(&e.id)) {
            target = Some((path, e.id));
            break;
        }
    }
    let (orphan, chunk) = target.expect("um pacote novo fora do índice com pedaço em uso");
    // Estraga a cópia que o índice aponta (a do pacote antigo).
    let (meta, e) = store.index.locate(chunk).unwrap();
    let old = repo
        .paths()
        .packs
        .join(&meta.id.to_hex()[..2])
        .join(meta.id.to_hex());
    let mut bytes = std::fs::read(&old).unwrap();
    bytes[(e.offset + 40) as usize] ^= 1;
    std::fs::write(&old, &bytes).unwrap();
    let _ = repo.collect_garbage(&[]);
    assert!(
        orphan.exists(),
        "o pacote com a única cópia boa do pedaço foi apagado"
    );
    let good = std::fs::read(&orphan).unwrap();
    let id = Id::parse(orphan.file_name().unwrap().to_str().unwrap()).unwrap();
    assert!(
        repo.open_pack(id, &good)
            .unwrap()
            .iter()
            .any(|x| x.id == chunk)
    );
}
