//! Coleta de lixo real (Fase 10): nada que um snapshot restante usa é
//! apagado, nos três formatos, com falha em cada passo das exclusões.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::collections::{BTreeMap, HashSet};

const APP: &str = "0.1.0-test";
const PW: &str = "senha-de-teste-123";
const P: ChunkParams = ChunkParams {
    min: 4096,
    avg: 16384,
    max: 65536,
};

#[derive(Clone, Copy, Debug)]
enum Fmt {
    V1,
    V2,
    V3,
}
const FORMATS: [Fmt; 3] = [Fmt::V1, Fmt::V2, Fmt::V3];

fn new_repo(fmt: Fmt) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    match fmt {
        Fmt::V1 => {
            Repository::init_with(&root, APP, NewRepoFormat::V1).unwrap();
        }
        Fmt::V2 => {
            Repository::init_with(&root, APP, NewRepoFormat::V2(P)).unwrap();
        }
        Fmt::V3 => {
            Repository::init_encrypted(&root, APP, P, PW.as_bytes(), KdfParams::FLOOR).unwrap();
        }
    }
    (dir, root)
}

fn open(root: &Path, fmt: Fmt) -> Repository {
    let creds = match fmt {
        Fmt::V3 => Credentials::password(PW),
        _ => Credentials::None,
    };
    Repository::open_with(root, &creds).unwrap().0
}

fn noise(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed)
        .finalize_xof()
        .fill(&mut out);
    out
}

fn backup(repo: &mut Repository, files: &[(&str, &[u8])]) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for (n, data) in files {
        w.add_file(vec![Name::Text((*n).into())], &mut &data[..])
            .unwrap();
    }
    w.commit().unwrap();
    id
}

/// Conteúdo de cada arquivo do snapshot, relido pedaço a pedaço.
fn contents(repo: &Repository, snap: &str) -> BTreeMap<String, Vec<u8>> {
    let (_, m) = repo.read_snapshot(snap).unwrap();
    m.entries
        .iter()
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

fn objects_of(repo: &Repository, snap: &str) -> HashSet<String> {
    let (_, m) = repo.read_snapshot(snap).unwrap();
    m.entries
        .iter()
        .flat_map(|e| e.segments.iter().map(|s| s.object_id.clone()))
        .collect()
}

fn files_under(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p.strip_prefix(dir).unwrap().display().to_string());
            }
        }
    }
    out.sort();
    out
}

/// Três snapshots que dividem um arquivo grande; o do meio tem um arquivo
/// só dele.
struct Scene {
    _dir: tempfile::TempDir,
    root: PathBuf,
    fmt: Fmt,
    s1: String,
    s2: String,
    s3: String,
    shared: Vec<u8>,
    only2: Vec<u8>,
}

fn scene(fmt: Fmt) -> Scene {
    let (dir, root) = new_repo(fmt);
    let shared = noise(b"compartilhado", 300_000);
    let only2 = noise(b"so-do-segundo", 200_000);
    let (s1, s2, s3) = {
        let mut repo = open(&root, fmt);
        let s1 = backup(&mut repo, &[("comum", &shared), ("a", b"primeiro")]);
        let s2 = backup(&mut repo, &[("comum", &shared), ("so2", &only2)]);
        let s3 = backup(&mut repo, &[("comum", &shared), ("c", b"terceiro")]);
        (s1, s2, s3)
    };
    Scene {
        _dir: dir,
        root,
        fmt,
        s1,
        s2,
        s3,
        shared,
        only2,
    }
}

#[test]
fn forgetting_a_snapshot_removes_only_what_no_other_snapshot_uses() {
    for fmt in FORMATS {
        let sc = scene(fmt);
        let mut repo = open(&sc.root, sc.fmt);
        let before1 = contents(&repo, &sc.s1);
        let before3 = contents(&repo, &sc.s3);
        let used_by_others: HashSet<String> = objects_of(&repo, &sc.s1)
            .union(&objects_of(&repo, &sc.s3))
            .cloned()
            .collect();
        let only_s2: HashSet<String> = objects_of(&repo, &sc.s2)
            .difference(&used_by_others)
            .cloned()
            .collect();
        assert!(!only_s2.is_empty(), "{fmt:?}");

        let run = repo.collect_garbage(std::slice::from_ref(&sc.s2)).unwrap();
        assert_eq!(run.removed_snapshots, vec![sc.s2.clone()], "{fmt:?}");
        assert_eq!(run.remaining_snapshots, 2);
        assert_eq!(run.deleted_objects, only_s2.len() as u64, "{fmt:?}");
        assert_eq!(run.deleted_manifests, 1);
        assert!(run.deleted_object_bytes >= sc.only2.len() as u64 - 4096);
        assert!(run.unexpected_files.is_empty());
        for id in &only_s2 {
            assert!(!repo.paths().object(Id::parse(id).unwrap()).exists());
        }
        for id in &used_by_others {
            assert!(repo.paths().object(Id::parse(id).unwrap()).exists());
        }
        assert_eq!(
            repo.read_commit(&sc.s2).unwrap_err().code(),
            "repo.snapshot_not_found"
        );
        // Os que ficam continuam inteiros, relidos byte a byte.
        let v = repo.verify(VerifyLevel::Full).unwrap();
        assert!(v.is_ok(), "{fmt:?}: {v:?}");
        assert_eq!(v.orphan_objects, 0);
        assert_eq!(contents(&repo, &sc.s1), before1);
        assert_eq!(contents(&repo, &sc.s3), before3);
        assert_eq!(contents(&repo, &sc.s3)["comum"], sc.shared);
        drop(repo);
        // E um repositório reaberto também.
        let repo = open(&sc.root, sc.fmt);
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());

        // Nada mais a coletar: a segunda rodada não apaga nada.
        let mut repo = repo;
        let again = repo.collect_garbage(&[]).unwrap();
        assert_eq!((again.deleted_objects, again.deleted_manifests), (0, 0));
    }
}

#[test]
fn forgetting_every_snapshot_empties_the_data_but_keeps_the_repository() {
    for fmt in FORMATS {
        let sc = scene(fmt);
        let mut repo = open(&sc.root, sc.fmt);
        let all = vec![sc.s1.clone(), sc.s2.clone(), sc.s3.clone()];
        let run = repo.collect_garbage(&all).unwrap();
        assert_eq!(run.removed_snapshots.len(), 3);
        assert_eq!(run.remaining_snapshots, 0);
        assert!(files_under(&repo.paths().objects).is_empty(), "{fmt:?}");
        assert!(files_under(&repo.paths().manifests).is_empty());
        assert!(files_under(&repo.paths().commits).is_empty());
        drop(repo);
        // Cabeçalho e chaves ficam: o repositório abre e aceita backup novo.
        let mut repo = open(&sc.root, sc.fmt);
        let s4 = backup(&mut repo, &[("comum", &sc.shared)]);
        assert_eq!(contents(&repo, &s4)["comum"], sc.shared);
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    }
}

#[test]
fn objects_left_by_an_interrupted_backup_are_collected() {
    let (_d, root) = new_repo(Fmt::V2);
    let kept = noise(b"fica", 100_000);
    let lost = noise(b"interrompido", 150_000);
    let s1 = {
        let mut repo = open(&root, Fmt::V2);
        let s1 = backup(&mut repo, &[("a", &kept)]);
        let mut w = repo
            .begin_snapshot(&uuid::Uuid::new_v4().to_string(), APP)
            .unwrap();
        w.add_file(vec![Name::Text("b".into())], &mut &lost[..])
            .unwrap();
        drop(w);
        s1
    };
    let mut repo = open(&root, Fmt::V2);
    let simulated = repo.gc_simulate().unwrap();
    assert!(!simulated.orphan_objects.is_empty());
    let run = repo.collect_garbage(&[]).unwrap();
    assert!(run.removed_snapshots.is_empty());
    assert_eq!(run.deleted_objects, simulated.orphan_objects.len() as u64);
    assert_eq!(run.deleted_object_bytes, simulated.orphan_object_bytes);
    assert_eq!(contents(&repo, &s1)["a"], kept);
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn nothing_is_deleted_when_a_remaining_snapshot_cannot_be_read() {
    let sc = scene(Fmt::V2);
    let mut repo = open(&sc.root, sc.fmt);
    let (c, _) = repo.read_snapshot(&sc.s1).unwrap();
    let mpath = repo.paths().manifest(Id::parse(&c.manifest_id).unwrap());
    let mut m = std::fs::read(&mpath).unwrap();
    m[40] ^= 1;
    std::fs::write(&mpath, &m).unwrap();
    let before = files_under(&sc.root);
    let e = repo
        .collect_garbage(std::slice::from_ref(&sc.s2))
        .unwrap_err();
    assert_eq!(e.code(), "repo.gc_blocked");
    assert!(e.to_string().contains(&sc.s1), "{e}");
    assert_eq!(
        files_under(&sc.root),
        before,
        "nada apagado, nem o commit pedido"
    );

    // O snapshot pedido pode estar ilegível: ele sai de qualquer jeito, e o
    // que ele usava só é apagado se ninguém mais usar.
    m[40] ^= 1;
    std::fs::write(&mpath, &m).unwrap();
    let (c2, _) = repo.read_snapshot(&sc.s2).unwrap();
    let m2 = repo.paths().manifest(Id::parse(&c2.manifest_id).unwrap());
    std::fs::write(&m2, b"lixo").unwrap();
    let run = repo.collect_garbage(std::slice::from_ref(&sc.s2)).unwrap();
    assert_eq!(run.removed_snapshots, vec![sc.s2.clone()]);
    assert_eq!(contents(&repo, &sc.s1)["comum"], sc.shared);
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn an_unresolved_operation_or_a_strange_commit_blocks_everything() {
    let sc = scene(Fmt::V1);
    let mut repo = open(&sc.root, sc.fmt);
    let journal = repo.paths().journal.join(uuid::Uuid::new_v4().to_string());
    std::fs::write(&journal, b"x").unwrap();
    let before = files_under(&sc.root);
    let e = repo
        .collect_garbage(std::slice::from_ref(&sc.s2))
        .unwrap_err();
    assert_eq!(e.code(), "repo.gc_blocked");
    assert_eq!(files_under(&sc.root), before);
    std::fs::remove_file(&journal).unwrap();

    let strange = repo.paths().commits.join("copia-de-um-commit");
    std::fs::write(&strange, b"x").unwrap();
    let e = repo
        .collect_garbage(std::slice::from_ref(&sc.s2))
        .unwrap_err();
    assert_eq!(e.code(), "repo.gc_blocked");
    // O journal saiu e o nome estranho entrou: nada mais mudou.
    let mut expected: Vec<String> = before
        .into_iter()
        .filter(|f| !f.starts_with("journal"))
        .collect();
    expected.push("commits\\copia-de-um-commit".to_owned());
    expected.sort();
    assert_eq!(files_under(&sc.root), expected);
}

#[test]
fn files_outside_the_repository_pattern_are_never_deleted() {
    let sc = scene(Fmt::V2);
    let mut repo = open(&sc.root, sc.fmt);
    let odd_obj = repo.paths().objects.join("ab").join("anotacao.txt");
    std::fs::create_dir_all(odd_obj.parent().unwrap()).unwrap();
    std::fs::write(&odd_obj, b"do usuario").unwrap();
    let odd_dir = repo.paths().objects.join("XY");
    std::fs::create_dir_all(&odd_dir).unwrap();
    std::fs::write(odd_dir.join("f"), b"do usuario").unwrap();
    let odd_manifest = repo.paths().manifests.join("leia-me");
    std::fs::write(&odd_manifest, b"do usuario").unwrap();
    let run = repo.collect_garbage(std::slice::from_ref(&sc.s2)).unwrap();
    assert_eq!(run.unexpected_files.len(), 3, "{run:?}");
    assert!(odd_obj.exists() && odd_dir.join("f").exists() && odd_manifest.exists());
}

#[test]
fn an_invalid_snapshot_name_is_refused_before_anything_happens() {
    let sc = scene(Fmt::V1);
    let mut repo = open(&sc.root, sc.fmt);
    let before = files_under(&sc.root);
    let e = repo
        .collect_garbage(&[sc.s2.clone(), "..\\..\\x".into()])
        .unwrap_err();
    assert_eq!(e.code(), "repo.invalid_snapshot_id");
    assert_eq!(files_under(&sc.root), before);
    // Um que não existe (ex.: já apagado por uma coleta que caiu) não é erro.
    let ghost = uuid::Uuid::new_v4().to_string();
    let run = repo.collect_garbage(std::slice::from_ref(&ghost)).unwrap();
    assert_eq!(run.already_absent, vec![ghost]);
}

/// Falha em cada exclusão (cada ponto, cada passagem): o que fica nunca
/// perde nada, e a coleta seguinte termina o serviço.
#[test]
fn a_failure_at_any_deletion_leaves_the_remaining_snapshots_whole() {
    for fmt in FORMATS {
        for point in FaultPoint::GC {
            for skip in 0..4 {
                let sc = scene(fmt);
                let mut repo = open(&sc.root, sc.fmt);
                let keep1 = contents(&repo, &sc.s1);
                let keep3 = contents(&repo, &sc.s3);
                let forget = vec![sc.s2.clone(), sc.s1.clone()];
                repo.set_fault_plan(Some(FaultPlan {
                    point,
                    skip,
                    action: FaultAction::Error,
                }));
                let first = repo.collect_garbage(&forget);
                let failed = first.is_err();
                if let Err(e) = &first {
                    // A falha vem depois de algo apagado: "interrompida",
                    // nunca "nada foi apagado"; a causa vai junto.
                    match e {
                        RepoError::GcInterrupted { cause, .. } => {
                            assert_eq!(*cause, "repo.fault_injected");
                        }
                        other => panic!("{fmt:?}/{point:?}: {other}"),
                    }
                }
                drop(repo);
                let mut repo = open(&sc.root, sc.fmt);
                // Commit apagado = snapshot fora; o que fica está inteiro.
                let v = repo.verify(VerifyLevel::Full).unwrap();
                assert!(v.is_ok(), "{fmt:?} {point:?} {skip}: {v:?}");
                assert_eq!(contents(&repo, &sc.s3), keep3);
                if repo.read_commit(&sc.s1).is_ok() {
                    assert_eq!(contents(&repo, &sc.s1), keep1);
                }
                let run = repo.collect_garbage(&forget).unwrap();
                assert_eq!(
                    run.removed_snapshots.len() + run.already_absent.len(),
                    2,
                    "{run:?}"
                );
                let v = repo.verify(VerifyLevel::Full).unwrap();
                assert!(v.is_ok() && v.orphan_objects == 0, "{v:?}");
                assert_eq!(contents(&repo, &sc.s3), keep3);
                let simulated = repo.gc_simulate().unwrap();
                assert!(
                    simulated.orphan_objects.is_empty() && simulated.orphan_manifests.is_empty()
                );
                if !failed {
                    // A passagem pedida não existe (poucos arquivos): a
                    // primeira coleta já tinha terminado.
                    assert_eq!(run.removed_snapshots.len(), 0);
                }
            }
        }
    }
}

#[test]
fn the_preview_predicts_exactly_what_the_collection_deletes() {
    for fmt in FORMATS {
        let sc = scene(fmt);
        let mut repo = open(&sc.root, sc.fmt);
        // Sobra de um backup interrompido, além do snapshot esquecido.
        let mut w = repo
            .begin_snapshot(&uuid::Uuid::new_v4().to_string(), APP)
            .unwrap();
        w.add_file(
            vec![Name::Text("x".into())],
            &mut &noise(b"sobra", 90_000)[..],
        )
        .unwrap();
        drop(w);
        drop(repo);
        // Reabrir resolve a operação interrompida (como depois de uma queda).
        let mut repo = open(&sc.root, sc.fmt);
        let forget = [sc.s1.clone(), sc.s2.clone()];
        let plan = repo.gc_simulate_forgetting(&forget).unwrap();
        assert!(plan.blocked.is_empty(), "{fmt:?}: {plan:?}");
        assert_eq!((plan.snapshots, plan.forgotten_snapshots), (1, 2));
        let mut predicted: Vec<String> = plan
            .orphan_objects
            .iter()
            .map(|o| {
                repo.paths()
                    .object(Id::parse(&o.id).unwrap())
                    .strip_prefix(&sc.root)
                    .unwrap()
                    .display()
                    .to_string()
            })
            .collect();
        predicted.sort();
        let before: HashSet<String> = files_under(&sc.root).into_iter().collect();

        let run = repo.collect_garbage(&forget).unwrap();
        assert_eq!(
            run.deleted_objects,
            plan.orphan_objects.len() as u64,
            "{fmt:?}"
        );
        assert_eq!(
            run.deleted_object_bytes, plan.orphan_object_bytes,
            "{fmt:?}"
        );
        assert_eq!(run.deleted_manifests, plan.orphan_manifests.len() as u64);
        assert_eq!(
            run.deleted_manifest_bytes,
            plan.orphan_manifests.iter().map(|m| m.bytes).sum::<u64>()
        );
        // Os arquivos de objeto que sumiram são exatamente os previstos.
        let after: HashSet<String> = files_under(&sc.root).into_iter().collect();
        let mut gone: Vec<String> = before
            .difference(&after)
            .filter(|f| f.starts_with("objects"))
            .cloned()
            .collect();
        gone.sort();
        assert_eq!(gone, predicted, "{fmt:?}");
        assert_eq!(contents(&repo, &sc.s3)["comum"], sc.shared);
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    }
}

static PUBLISHED_DURING_GC: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

fn publish_during_gc(root: &Path) {
    let bytes = PUBLISHED_DURING_GC.lock().unwrap().clone();
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::write(root.join(crate::COMMITS_DIR).join(id), bytes).unwrap();
}

#[test]
fn a_commit_that_appears_during_the_collection_stops_it_before_any_data_is_deleted() {
    let sc = scene(Fmt::V2);
    let mut repo = open(&sc.root, sc.fmt);
    let s2_objects = objects_of(&repo, &sc.s2);
    // Alguém "publica" (apesar do lock) um commit que usa os dados do s2,
    // depois que o commit do s2 foi apagado.
    *PUBLISHED_DURING_GC.lock().unwrap() = std::fs::read(repo.paths().commit(&sc.s2)).unwrap();
    crate::gc::AFTER_COMMITS_REMOVED.with(|h| h.set(Some(publish_during_gc)));
    let e = repo
        .collect_garbage(std::slice::from_ref(&sc.s2))
        .unwrap_err();
    crate::gc::AFTER_COMMITS_REMOVED.with(|h| h.set(None));
    // O commit do s2 já tinha saído: a mensagem diz isso (não "nada foi
    // apagado") e devolve o que saiu.
    match &e {
        RepoError::GcInterrupted { removed, cause, .. } => {
            assert_eq!(removed, &vec![sc.s2.clone()]);
            assert_eq!(*cause, "repo.gc_blocked");
        }
        other => panic!("{other}"),
    }
    assert!(!e.to_string().contains("nada foi apagado"), "{e}");
    for id in &s2_objects {
        assert!(repo.paths().object(Id::parse(id).unwrap()).exists());
    }
    assert!(repo.paths().manifests.read_dir().unwrap().count() >= 3);
}

#[test]
fn folders_with_object_names_and_strange_manifest_names_are_listed_never_deleted() {
    let sc = scene(Fmt::V2);
    let mut repo = open(&sc.root, sc.fmt);
    let fake_id = "ab".to_owned() + &"0".repeat(62);
    let fake_object = repo.paths().objects.join("ab").join(&fake_id);
    std::fs::create_dir_all(&fake_object).unwrap();
    std::fs::write(fake_object.join("dentro.txt"), b"x").unwrap();
    let strange = repo.paths().manifests.join("nao-e-manifest.txt");
    std::fs::write(&strange, b"y").unwrap();
    let fake_manifest_dir = repo
        .paths()
        .manifests
        .join("cd".to_owned() + &"1".repeat(62));
    std::fs::create_dir(&fake_manifest_dir).unwrap();

    let plan = repo
        .gc_simulate_forgetting(std::slice::from_ref(&sc.s2))
        .unwrap();
    let run = repo.collect_garbage(std::slice::from_ref(&sc.s2)).unwrap();
    // A prévia e a coleta listam os mesmos nomes inesperados.
    let mut a = plan.unexpected_files.clone();
    let mut b = run.unexpected_files.clone();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert_eq!(b.len(), 3, "{b:?}");
    assert!(fake_object.join("dentro.txt").exists());
    assert!(strange.exists() && fake_manifest_dir.exists());
    assert_eq!(run.removed_snapshots, vec![sc.s2.clone()]);
    assert_eq!(contents(&repo, &sc.s3)["comum"], sc.shared);
}

/// Conferência de um objeto tocado (alarme do repositório, Fase 11): o
/// íntegro passa; sumido, alterado ou trocado por outro objeto válido não.
#[test]
fn check_object_file_tells_missing_changed_and_swapped_objects() {
    for fmt in FORMATS {
        let (_dir, root) = new_repo(fmt);
        let mut repo = open(&root, fmt);
        let a = noise(b"a", 20_000);
        let b = noise(b"b", 20_000);
        let snap = backup(&mut repo, &[("a.bin", &a), ("b.bin", &b)]);
        let mut ids: Vec<String> = objects_of(&repo, &snap).into_iter().collect();
        ids.sort();
        assert!(ids.len() >= 2, "{fmt:?}");
        let id = |s: &str| Id::parse(s).unwrap();
        for i in &ids {
            repo.check_object_file(id(i)).unwrap();
        }
        let (x, y) = (&ids[0], &ids[1]);
        let px = repo.paths().object(id(x));
        let py = repo.paths().object(id(y));
        let original = std::fs::read(&px).unwrap();

        // Trocado por outro objeto válido do mesmo repositório.
        std::fs::copy(&py, &px).unwrap();
        assert!(
            matches!(
                repo.check_object_file(id(x)),
                Err(RepoError::ObjectCorrupt(_))
            ),
            "{fmt:?}: objeto trocado"
        );
        // Um byte alterado.
        let mut bad = original.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        std::fs::write(&px, &bad).unwrap();
        assert!(
            matches!(
                repo.check_object_file(id(x)),
                Err(RepoError::ObjectCorrupt(_))
            ),
            "{fmt:?}: byte alterado"
        );
        // Sumido.
        std::fs::remove_file(&px).unwrap();
        assert!(
            matches!(
                repo.check_object_file(id(x)),
                Err(RepoError::ObjectMissing(_))
            ),
            "{fmt:?}: sumido"
        );
        std::fs::write(&px, &original).unwrap();
        repo.check_object_file(id(x)).unwrap();
    }
}
