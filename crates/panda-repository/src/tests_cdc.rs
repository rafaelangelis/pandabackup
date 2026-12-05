//! Formato 2 (Fase 6): divisão por conteúdo, identificador HMAC, chave do
//! repositório e coleta de lixo simulada.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::tests::new_repo_v1;
use std::collections::HashSet;

const APP: &str = "0.1.0-test";
/// Tamanhos pequenos para exercitar vários pedaços com poucos dados.
const P: ChunkParams = ChunkParams {
    min: 4096,
    avg: 16384,
    max: 65536,
};

fn new_repo_v2() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    Repository::init_with(&root, APP, NewRepoFormat::V2(P)).unwrap();
    (dir, root)
}

fn noise(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed)
        .finalize_xof()
        .fill(&mut out);
    out
}

fn name(s: &str) -> Vec<Name> {
    vec![Name::Text(s.into())]
}

fn sid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn backup(repo: &mut Repository, files: &[(&str, &[u8])]) -> (String, CommitOutcome) {
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for (n, data) in files {
        w.add_file(name(n), &mut &data[..]).unwrap();
    }
    (id, w.commit().unwrap())
}

fn segments(repo: &Repository, snap: &str, file: &str) -> Vec<format::Segment> {
    let (_, m) = repo.read_snapshot(snap).unwrap();
    m.entries
        .iter()
        .find(|e| e.display_path() == file)
        .unwrap()
        .segments
        .clone()
}

/// Lê o arquivo do snapshot de volta, pedaço a pedaço (como a restauração).
fn read_back(repo: &Repository, snap: &str, file: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for s in segments(repo, snap, file) {
        out.extend(
            repo.read_object(Id::parse(&s.object_id).unwrap(), s.len)
                .unwrap(),
        );
    }
    out
}

fn listing(root: &Path) -> Vec<(String, u64)> {
    let mut v = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if p.is_dir() {
                stack.push(p.clone());
            }
            let rel = p.strip_prefix(root).unwrap().display().to_string();
            let len = if p.is_file() {
                blake3::hash(&std::fs::read(&p).unwrap_or_default()).as_bytes()[0] as u64
                    | (p.metadata().unwrap().len() << 8)
            } else {
                0
            };
            v.push((rel, len));
        }
    }
    v.sort();
    v
}

// ------------------------------------------------------------ cabeçalho/chave

#[test]
fn new_repositories_are_format_2_with_a_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let out = Repository::init(&root, APP).unwrap();
    assert_eq!(out.header.format_version, format::REPO_FORMAT_V2);
    let a = &out.header.algorithms;
    assert_eq!(a.object_id, "hmac-sha256-of-chunk");
    assert_eq!(a.segmentation, "fastcdc-2020");
    let c = a.chunking.as_ref().unwrap();
    assert_eq!(
        (c.min_size, c.avg_size, c.max_size),
        (256 * 1024, 1024 * 1024, 4 * 1024 * 1024)
    );
    assert_eq!(a.index_key.as_ref().unwrap().protection, "none");
    let key_bytes = std::fs::read(root.join(KEY_FILE)).unwrap();
    assert_eq!(key_bytes.len(), 32 + 48);
    assert_eq!(&key_bytes[..4], b"PBIK");

    let (repo, _) = Repository::open(&root).unwrap();
    assert_eq!(repo.format_version(), 2);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    // O cabeçalho não contém a chave, só o valor de conferência.
    let header = std::fs::read(root.join(HEADER_FILE)).unwrap();
    let key_hex: String = key_bytes[16..48]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(!String::from_utf8_lossy(&header).contains(&key_hex));
}

#[test]
fn missing_or_wrong_key_is_refused_and_never_recreated() {
    let (_d, root) = new_repo_v2();
    let key_path = root.join(KEY_FILE);
    let original = std::fs::read(&key_path).unwrap();
    {
        let (mut repo, _) = Repository::open(&root).unwrap();
        backup(&mut repo, &[("a.bin", &noise(b"a", 100_000))]);
    }

    // Ausente.
    std::fs::rename(&key_path, root.join("guardada")).unwrap();
    let before = listing(&root);
    let e = Repository::open(&root).unwrap_err();
    assert_eq!(e.code(), "repo.key_missing");
    assert!(e.to_string().contains("nunca é recriada"), "{e}");
    assert!(!key_path.exists(), "a chave não pode ser recriada");
    assert_eq!(listing(&root), before, "nada muda no repositório");
    std::fs::rename(root.join("guardada"), &key_path).unwrap();

    // Corrompida (um bit).
    let mut bad = original.clone();
    bad[20] ^= 1;
    std::fs::write(&key_path, &bad).unwrap();
    assert_eq!(
        Repository::open(&root).unwrap_err().code(),
        "repo.key_invalid"
    );
    assert_eq!(std::fs::read(&key_path).unwrap(), bad, "nada sobrescrito");

    // Chave válida de outro repositório.
    let (_d2, other) = new_repo_v2();
    std::fs::copy(other.join(KEY_FILE), &key_path).unwrap();
    assert_eq!(
        Repository::open(&root).unwrap_err().code(),
        "repo.key_invalid"
    );

    // Truncada e vazia.
    std::fs::write(&key_path, &original[..40]).unwrap();
    assert_eq!(
        Repository::open(&root).unwrap_err().code(),
        "repo.key_invalid"
    );

    // A original volta a funcionar.
    std::fs::write(&key_path, &original).unwrap();
    let (repo, _) = Repository::open(&root).unwrap();
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn verify_reports_a_key_changed_after_opening() {
    let (_d, root) = new_repo_v2();
    let (repo, _) = Repository::open(&root).unwrap();
    let key_path = root.join(KEY_FILE);
    let mut k = std::fs::read(&key_path).unwrap();
    k[30] ^= 0x80;
    std::fs::write(&key_path, &k).unwrap();
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(!v.is_ok());
    assert!(v.problems.iter().any(|p| p.code == "key.invalid"), "{v:?}");
}

#[test]
fn interrupted_init_reuses_the_key_already_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    Repository::init_with(&root, APP, NewRepoFormat::V2(P)).unwrap();
    let key = std::fs::read(root.join(KEY_FILE)).unwrap();
    // Simula queda antes do cabeçalho: só a chave e as pastas vazias.
    std::fs::remove_file(root.join(HEADER_FILE)).unwrap();
    let out = Repository::init_with(&root, APP, NewRepoFormat::V2(P)).unwrap();
    assert_eq!(std::fs::read(root.join(KEY_FILE)).unwrap(), key);
    Repository::open(&root).unwrap();
    // Chave ilegível numa criação interrompida: recusa (não apaga).
    let dir2 = tempfile::tempdir().unwrap();
    let r2 = dir2.path().join("repo");
    std::fs::create_dir(&r2).unwrap();
    std::fs::write(r2.join(KEY_FILE), b"lixo").unwrap();
    assert_eq!(
        Repository::init_with(&r2, APP, NewRepoFormat::V2(P))
            .unwrap_err()
            .code(),
        "repo.not_empty"
    );
    assert_eq!(std::fs::read(r2.join(KEY_FILE)).unwrap(), b"lixo");
    // Formato 1 não aceita uma chave sobrando.
    assert_eq!(
        Repository::init_with(&r2, APP, NewRepoFormat::V1)
            .unwrap_err()
            .code(),
        "repo.not_empty"
    );
    let _ = out;
}

#[test]
fn chunk_parameters_out_of_bounds_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        ChunkParams { min: 63, ..P },
        ChunkParams {
            max: 16 * 1024 * 1024,
            ..P
        },
        ChunkParams {
            min: 65536,
            avg: 16384,
            max: 131072,
        },
    ] {
        let root = dir.path().join(format!("r{}", bad.min));
        assert_eq!(
            Repository::init_with(&root, APP, NewRepoFormat::V2(bad))
                .unwrap_err()
                .code(),
            "repo.invalid_chunk_params"
        );
        assert!(!root.exists());
    }
}

#[test]
fn header_with_tampered_algorithms_is_refused() {
    let (_d, root) = new_repo_v2();
    let (repo, _) = Repository::open(&root).unwrap();
    let good = repo.header().clone();
    drop(repo);
    let mut cases = Vec::new();
    let mut h = good.clone();
    h.algorithms.chunking.as_mut().unwrap().avg_size = 100;
    cases.push(h);
    let mut h = good.clone();
    h.algorithms.object_id = "blake3-256-of-envelope".into();
    cases.push(h);
    let mut h = good.clone();
    h.algorithms.index_key = None;
    cases.push(h);
    let mut h = good.clone();
    h.algorithms.segment_size = 8 * 1024 * 1024;
    cases.push(h);
    let mut h = good.clone();
    h.format_version = 1;
    cases.push(h);
    let mut h = good.clone();
    h.format_version = 3;
    cases.push(h);
    let mut h = good.clone();
    h.algorithms.index_key.as_mut().unwrap().check = "AB".repeat(32);
    cases.push(h);
    for h in cases {
        assert!(h.validate().is_err(), "{h:?}");
    }
    good.validate().unwrap();
}

// ------------------------------------------------------------ pedaços

#[test]
fn localized_edit_reuses_every_chunk_except_the_neighbors() {
    let (_d, root) = new_repo_v2();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let data = noise(b"base", 2_000_000);
    let (s1, c1) = backup(&mut repo, &[("arquivo.bin", &data)]);
    assert_eq!(c1.bytes_read, data.len() as u64);
    assert_eq!(c1.new_object_bytes, data.len() as u64);
    assert_eq!(c1.reused_objects, 0);
    let first = segments(&repo, &s1, "arquivo.bin");
    assert!(first.len() > 50, "{}", first.len());

    // Inserção de 100 bytes no meio.
    let mut edited = data.clone();
    edited.splice(1_000_000..1_000_000, noise(b"ins", 100));
    let (s2, c2) = backup(&mut repo, &[("arquivo.bin", &edited)]);
    assert_eq!(c2.bytes_read, edited.len() as u64);
    // No máximo o pedaço tocado e o vizinho seguinte mudam (cada um ≤ máx).
    assert!(c2.new_objects <= 2, "{c2:?}");
    assert!(c2.new_object_bytes <= 2 * u64::from(P.max), "{c2:?}");
    assert_eq!(
        c2.new_object_bytes + c2.reused_object_bytes,
        edited.len() as u64
    );
    assert_eq!(read_back(&repo, &s2, "arquivo.bin"), edited);

    // Acréscimo no fim: só o último pedaço muda.
    let mut appended = edited.clone();
    appended.extend(noise(b"fim", 5000));
    let (s3, c3) = backup(&mut repo, &[("arquivo.bin", &appended)]);
    assert!(c3.new_objects <= 2, "{c3:?}");
    assert_eq!(read_back(&repo, &s3, "arquivo.bin"), appended);

    // Sobrescrita de 1 byte no início.
    let mut head = appended.clone();
    head[10] ^= 0xff;
    let (s4, c4) = backup(&mut repo, &[("arquivo.bin", &head)]);
    assert!(c4.new_objects <= 2, "{c4:?}");
    assert_eq!(read_back(&repo, &s4, "arquivo.bin"), head);

    // Verificação completa recalcula o HMAC de cada pedaço e o hash de cada
    // arquivo.
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.format_version, 2);
    let total: u64 = [&data, &edited, &appended, &head]
        .iter()
        .map(|d| d.len() as u64)
        .sum();
    assert_eq!(v.logical_bytes, total);
    assert_eq!(
        v.snapshots
            .iter()
            .map(|s| s.content_bytes_verified)
            .sum::<u64>(),
        total
    );
    assert_eq!(
        v.referenced_object_bytes,
        c1.new_object_bytes + c2.new_object_bytes + c3.new_object_bytes + c4.new_object_bytes
    );
    assert_eq!(v.orphan_objects, 0);
}

#[test]
fn boundaries_do_not_depend_on_how_the_source_is_read() {
    struct Trickle<'a>(&'a [u8]);
    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = b.len().min(self.0.len()).min(1000);
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let (_d, root) = new_repo_v2();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let data = noise(b"t", 700_000);
    let (s1, _) = backup(&mut repo, &[("a", &data)]);
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    w.add_file(name("a"), &mut Trickle(&data)).unwrap();
    let c = w.commit().unwrap();
    assert_eq!(c.new_objects, 0, "mesmos pedaços: {c:?}");
    assert_eq!(segments(&repo, &s1, "a"), segments(&repo, &id, "a"));
}

#[test]
fn chunk_ids_are_keyed_per_repository() {
    let (_d1, r1) = new_repo_v2();
    let (_d2, r2) = new_repo_v2();
    let data = noise(b"mesmo", 30_000);
    let (mut a, _) = Repository::open(&r1).unwrap();
    let (mut b, _) = Repository::open(&r2).unwrap();
    // Mesmo conteúdo duas vezes no mesmo snapshot: um objeto só.
    let (sa, ca) = backup(&mut a, &[("x", &data), ("y", &data)]);
    assert_eq!(ca.new_objects, segments(&a, &sa, "x").len() as u64);
    assert_eq!(segments(&a, &sa, "x"), segments(&a, &sa, "y"));
    let (sb, _) = backup(&mut b, &[("x", &data)]);
    let ia = segments(&a, &sa, "x");
    let ib = segments(&b, &sb, "x");
    // Outra chave: outras fronteiras (semente) e outros ids.
    let ids_a: HashSet<_> = ia.iter().map(|s| s.object_id.clone()).collect();
    assert!(ib.iter().all(|s| !ids_a.contains(&s.object_id)));
    // Mesmo pedaço com chaves diferentes: ids diferentes.
    let k1 = IndexKey::from_bytes(&[1u8; 32]).unwrap();
    let k2 = IndexKey::from_bytes(&[2u8; 32]).unwrap();
    assert_ne!(k1.chunk_id(&data), k2.chunk_id(&data));
    // O id não é o hash público do conteúdo nem do envelope.
    let chunk = &data[..ia[0].len as usize];
    assert_ne!(ia[0].object_id, blake3::hash(chunk).to_hex().to_string());
    let (_, env_id) = envelope::seal(envelope::Kind::Object, chunk);
    assert_ne!(ia[0].object_id, env_id.to_hex());
}

#[test]
fn object_with_the_right_name_but_other_content_is_never_reused() {
    let (_d, root) = new_repo_v2();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let data = noise(b"orig", 3000);
    let (s1, _) = backup(&mut repo, &[("a", &data)]);
    let seg = &segments(&repo, &s1, "a")[0];
    let path = repo.paths().object(Id::parse(&seg.object_id).unwrap());
    // Envelope válido (hash do envelope confere) com outro conteúdo do
    // mesmo tamanho: só o HMAC denuncia.
    let (forged, _) = envelope::seal(envelope::Kind::Object, &noise(b"outro", 3000));
    std::fs::write(&path, &forged).unwrap();

    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(!v.is_ok());
    assert!(
        v.snapshots[0]
            .problems
            .iter()
            .any(|p| p.code == "object.corrupt"),
        "{v:?}"
    );
    assert_eq!(
        repo.read_object(Id::parse(&seg.object_id).unwrap(), seg.len)
            .unwrap_err()
            .code(),
        "repo.object_corrupt"
    );
    // Novo backup do mesmo conteúdo: recusa, não sobrescreve.
    let id = sid();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    let e = w.add_file(name("a"), &mut &data[..]).unwrap_err();
    assert_eq!(e.code(), "repo.object_corrupt");
    w.abandon().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), forged);
}

#[test]
fn version_1_repositories_keep_fixed_segments_and_blake3_ids() {
    let (_d, root) = new_repo_v1();
    assert!(!root.join(KEY_FILE).exists());
    let (mut repo, _) = Repository::open(&root).unwrap();
    assert_eq!(repo.format_version(), 1);
    let data = noise(b"v1", 100_000);
    let (s, c) = backup(&mut repo, &[("a", &data)]);
    let segs = segments(&repo, &s, "a");
    assert_eq!(segs.len(), 1, "pedaço fixo de 8 MiB");
    let (_, env_id) = envelope::seal(envelope::Kind::Object, &data);
    assert_eq!(segs[0].object_id, env_id.to_hex());
    assert_eq!(c.bytes_read, 100_000);
    let (_, c2) = backup(&mut repo, &[("a", &data)]);
    assert_eq!((c2.new_objects, c2.reused_objects), (0, 1));
    assert_eq!(c2.reused_object_bytes, 100_000);
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

// ------------------------------------------------------------ coleta simulada

#[test]
fn gc_simulation_lists_only_unreferenced_objects_and_deletes_nothing() {
    let (_d, root) = new_repo_v2();
    let kept = noise(b"kept", 200_000);
    let lost = noise(b"lost", 150_000);
    let (s1, referenced) = {
        let (mut repo, _) = Repository::open(&root).unwrap();
        let (s1, _) = backup(&mut repo, &[("a", &kept)]);
        // Snapshot interrompido: objetos gravados, sem commit.
        let mut w = repo.begin_snapshot(&sid(), APP).unwrap();
        w.add_file(name("b"), &mut &lost[..]).unwrap();
        w.add_file(name("a"), &mut &kept[..]).unwrap();
        drop(w);
        let refs: HashSet<String> = segments(&repo, &s1, "a")
            .into_iter()
            .map(|s| s.object_id)
            .collect();
        (s1, refs)
    };
    let (repo, rec) = Repository::open(&root).unwrap();
    assert_eq!(rec.abandoned.len(), 1);
    let before = listing(&root);
    let plan = repo.gc_simulate().unwrap();
    assert!(plan.blocked.is_empty(), "{plan:?}");
    assert_eq!(plan.snapshots, 1);
    assert_eq!(plan.referenced_objects, referenced.len() as u64);
    let orphans: HashSet<String> = plan.orphan_objects.iter().map(|o| o.id.clone()).collect();
    assert!(orphans.is_disjoint(&referenced), "nunca lista um usado");
    let lost_bytes: u64 = plan.orphan_objects.iter().map(|o| o.bytes).sum();
    assert_eq!(
        lost_bytes,
        lost.len() as u64 + plan.orphan_objects.len() as u64 * envelope::OVERHEAD
    );
    assert_eq!(plan.orphan_object_bytes, lost_bytes);
    assert!(plan.orphan_manifests.is_empty());
    assert_eq!(listing(&root), before, "simulação não apaga nada");
    // A verificação conta o mesmo.
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert_eq!(v.orphan_objects, plan.orphan_objects.len() as u64);
    let _ = s1;
}

#[test]
fn gc_simulation_refuses_to_list_when_a_snapshot_cannot_be_read() {
    let (_d, root) = new_repo_v2();
    let (mut repo, _) = Repository::open(&root).unwrap();
    let (s1, _) = backup(&mut repo, &[("a", &noise(b"a", 50_000))]);
    backup(&mut repo, &[("b", &noise(b"b", 50_000))]);
    // Objeto ausente: o snapshot fica degradado, mas o manifest é lido e o
    // que ele usa é conhecido — a simulação continua.
    let seg = &segments(&repo, &s1, "a")[0];
    let obj = repo.paths().object(Id::parse(&seg.object_id).unwrap());
    std::fs::rename(&obj, root.join("obj-guardado")).unwrap();
    let plan = repo.gc_simulate().unwrap();
    assert!(plan.blocked.is_empty(), "{plan:?}");
    assert!(plan.orphan_objects.is_empty());
    std::fs::rename(root.join("obj-guardado"), &obj).unwrap();

    // Manifest ilegível: não se sabe o que o snapshot usa → nada listado.
    let (c, _) = repo.read_snapshot(&s1).unwrap();
    let mpath = repo.paths().manifest(Id::parse(&c.manifest_id).unwrap());
    let mut m = std::fs::read(&mpath).unwrap();
    m[40] ^= 1;
    std::fs::write(&mpath, &m).unwrap();
    let plan = repo.gc_simulate().unwrap();
    assert_eq!(plan.blocked.len(), 1, "{plan:?}");
    assert!(plan.orphan_objects.is_empty() && plan.referenced_objects == 0);

    // Journal sem resolução também bloqueia.
    m[40] ^= 1;
    std::fs::write(&mpath, &m).unwrap();
    std::fs::write(root.join(JOURNAL_DIR).join(sid()), b"x").unwrap();
    let plan = repo.gc_simulate().unwrap();
    assert_eq!(plan.blocked.len(), 1, "{plan:?}");
}
