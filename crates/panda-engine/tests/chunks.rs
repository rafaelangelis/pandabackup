//! Fase 6: índice de pedaços no catálogo, medidas de gravação e
//! compatibilidade com repositórios do formato 1. Arquivos reais, snapshots
//! reais, restaurações reais.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env, catalog_at};
use panda_catalog::{Catalog, ChunkRow};
use panda_engine::*;
use panda_repository::{Id, Repository, VerifyLevel};
use panda_restore::RestoreRequest;
use std::path::Path;

fn noise(seed: &str, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed.as_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn restore(cat: &Catalog, repo: &Repository, snap: &str, dest: &Path) {
    restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: snap,
            destination: dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
}

#[test]
fn chunk_index_is_rebuilt_identically_and_measures_are_recorded() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let src = env.base().join("origem");
    let big = noise("grande", 5 * 1024 * 1024);
    std::fs::write(src.join("grande.bin"), &big).unwrap();
    std::fs::write(src.join("pequeno.txt"), b"ola").unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    let mut edited = big.clone();
    edited.splice(2_500_000..2_500_000, *b"no meio");
    std::fs::write(src.join("grande.bin"), &edited).unwrap();
    let s2 = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    let outra = env.base().join("outra");
    std::fs::create_dir(&outra).unwrap();
    std::fs::write(outra.join("grande-copia.bin"), &big).unwrap();
    let s3 = create_snapshot_from_folder(&cat, &mut repo, &outra, APP).unwrap();

    // Medidas: as do momento da gravação, iguais às do commit.
    for s in [&s1, &s2, &s3] {
        let m = cat.snapshot_metrics(&s.snapshot_id).unwrap().unwrap();
        assert_eq!(m.bytes_read, s.commit.bytes_read);
        assert_eq!(m.new_object_bytes, s.commit.new_object_bytes);
        assert_eq!(m.reused_object_bytes, s.commit.reused_object_bytes);
        assert_eq!(m.new_objects, s.commit.new_objects);
    }
    assert_eq!(s1.commit.new_object_bytes, big.len() as u64 + 3);
    // A cópia idêntica em outra pasta não grava nada novo.
    assert_eq!(s3.commit.new_objects, 0);
    assert_eq!(s3.commit.reused_object_bytes, big.len() as u64);
    assert_eq!(s3.commit.bytes_read, big.len() as u64);

    // Índice: todos os pedaços dos manifests, cada um uma vez.
    let original = cat.chunk_rows(repo.id()).unwrap();
    let sum = cat.chunk_summary(repo.id()).unwrap();
    assert_eq!(sum.indexed_snapshots, 3);
    assert_eq!(sum.chunks, original.len() as u64);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(sum.chunks, v.referenced_objects);
    assert_eq!(sum.chunk_bytes, v.referenced_object_bytes);
    assert_eq!(
        sum.chunk_bytes,
        s1.commit.new_object_bytes + s2.commit.new_object_bytes + s3.commit.new_object_bytes
    );

    // Apagado e refeito: igual.
    cat.clear_chunk_index(repo.id()).unwrap();
    let r = index_chunks(&cat, &repo).unwrap();
    assert_eq!(r.indexed, 3);
    assert_eq!(cat.chunk_rows(repo.id()).unwrap(), original);
    assert_eq!(
        index_chunks(&cat, &repo).unwrap(),
        ChunkIndexReport::default()
    );

    // Catálogo novo, só com o repositório: mesmo índice; as medidas não
    // existem (não são inventadas).
    let repo_path = env.repo_path();
    let repo_id = repo.id().to_owned();
    drop(repo);
    let other = env.base().join("outro");
    std::fs::create_dir_all(other.join("catalog")).unwrap();
    let cat2 = catalog_at(&other);
    let opened = open_repository(&cat2, &repo_path).unwrap();
    assert_eq!(opened.chunks.indexed, 3);
    let rebuilt: Vec<ChunkRow> = cat2.chunk_rows(&repo_id).unwrap();
    assert_eq!(rebuilt, original);
    assert_eq!(cat2.snapshot_metrics(&s1.snapshot_id).unwrap(), None);
}

#[test]
fn a_stale_index_never_makes_a_missing_object_count_as_present() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let src = env.base().join("origem");
    // 10 MiB com pedaço máximo de 4 MiB: sempre pelo menos 3 pedaços (com
    // 3 MiB, alguma semente podia não achar corte e dar um pedaço só).
    let data = noise("dados", 10 * 1024 * 1024);
    std::fs::write(src.join("a.bin"), &data).unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    let (_, m) = repo.read_snapshot(&s1.snapshot_id).unwrap();
    let segs = m.entries[0].segments.clone();
    assert!(segs.len() >= 2, "{segs:?}");
    // Um objeto some do disco; o índice do catálogo ainda o lista.
    let lost = repo.paths().object(Id::parse(&segs[0].object_id).unwrap());
    std::fs::remove_file(&lost).unwrap();
    assert!(
        cat.chunk_rows(repo.id())
            .unwrap()
            .iter()
            .any(|r| r.object_id == segs[0].object_id)
    );

    // Backup completo do mesmo conteúdo: quem grava confere o repositório,
    // não o índice — o objeto que falta é gravado de novo.
    let s2 = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    assert_eq!(s2.commit.new_objects, 1, "{:?}", s2.commit);
    assert_eq!(s2.commit.new_object_bytes, u64::from(segs[0].len));
    assert!(lost.is_file());
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(
        v.is_ok(),
        "o primeiro snapshot volta a estar completo: {v:?}"
    );
    let dest = env.base().join("restaurado");
    restore(&cat, &repo, &s2.snapshot_id, &dest);
    assert_eq!(std::fs::read(dest.join("a.bin")).unwrap(), data);
}

#[test]
fn repositories_of_earlier_phases_keep_working_in_format_1() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("panda-restore")
        .join("tests")
        .join("fixtures")
        .join("repo-v2-fase3");
    let env = Env::new();
    let dest = env.base().join("repo-fase3");
    copy_dir(&fixture, &dest);
    std::fs::create_dir_all(dest.join("journal")).unwrap();
    std::fs::create_dir_all(dest.join("tmp")).unwrap();
    let header_before = std::fs::read(dest.join("PANDA-REPOSITORY")).unwrap();
    let cat = env.catalog();
    let mut repo = open_repository(&cat, &dest).unwrap().repo;
    assert_eq!(repo.format_version(), 1);

    // Backup novo num repositório antigo: pedaços fixos de 8 MiB, ids BLAKE3.
    let src = env.base().join("origem");
    let data = noise("nove", 9 * 1024 * 1024);
    std::fs::write(src.join("nove.bin"), &data).unwrap();
    let s = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    let (_, m) = repo.read_snapshot(&s.snapshot_id).unwrap();
    let lens: Vec<u32> = m.entries[0].segments.iter().map(|g| g.len).collect();
    assert_eq!(lens, [8 * 1024 * 1024, 1024 * 1024]);
    assert!(cat.snapshot_metrics(&s.snapshot_id).unwrap().is_some());
    assert_eq!(cat.chunk_summary(repo.id()).unwrap().indexed_snapshots, 3);

    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.format_version, 1);
    // Snapshots antigos e o novo restauram.
    for snap in [
        "ba9564e7-cf16-4689-ae73-53eba4d72e69",
        "d852b9b8-1574-4647-a04d-2487bdb0ee8b",
    ] {
        let to = env.base().join(format!("r-{snap}"));
        restore(&cat, &repo, snap, &to);
        assert!(to.is_dir());
    }
    let out = env.base().join("novo");
    restore(&cat, &repo, &s.snapshot_id, &out);
    assert_eq!(std::fs::read(out.join("nove.bin")).unwrap(), data);
    // Nada de chave nem mudança de formato num repositório antigo.
    assert!(!dest.join("index.key").exists());
    assert_eq!(
        std::fs::read(dest.join("PANDA-REPOSITORY")).unwrap(),
        header_before
    );
}

#[test]
fn a_snapshot_older_than_the_chunk_index_triggers_a_full_rebuild() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let src = env.base().join("origem");
    let data = noise("x", 600_000);
    std::fs::write(src.join("a.bin"), &data).unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    std::fs::write(src.join("b.bin"), b"novo").unwrap();
    create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    let original = cat.chunk_rows(repo.id()).unwrap();
    assert!(
        original
            .iter()
            .filter(|r| r.first_snapshot_id == s1.snapshot_id)
            .count()
            >= 1
    );
    let repo_id = repo.id().to_owned();
    let repo_path = env.repo_path();
    drop(repo);

    // Catálogo novo que primeiro só enxerga o 2º snapshot: os pedaços de
    // a.bin aparecem como "primeiro" no 2º.
    let paths = panda_repository::RepoPaths::new(repo_path.clone());
    let parked = env.base().join("commit-1");
    std::fs::rename(paths.commit(&s1.snapshot_id), &parked).unwrap();
    let other = env.base().join("outro");
    std::fs::create_dir_all(other.join("catalog")).unwrap();
    let cat2 = catalog_at(&other);
    let o = open_repository(&cat2, &repo_path).unwrap();
    assert_eq!((o.chunks.indexed, o.chunks.rebuilt), (1, false));
    assert_ne!(cat2.chunk_rows(&repo_id).unwrap(), original);
    drop(o);

    // O 1º reaparece: mais antigo que o já indexado → índice refeito na
    // ordem certa, igual ao original.
    std::fs::rename(&parked, paths.commit(&s1.snapshot_id)).unwrap();
    let o = open_repository(&cat2, &repo_path).unwrap();
    assert!(o.chunks.rebuilt);
    assert_eq!(o.chunks.indexed, 2);
    assert_eq!(cat2.chunk_rows(&repo_id).unwrap(), original);
}
