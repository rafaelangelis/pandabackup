//! Fase 7 no motor: backup de pasta, incremental, linha do tempo e índice
//! de pedaços num repositório cifrado; repositório rebaixado recusado.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::*;
use panda_repository::{Credentials, KdfParams, VerifyLevel};

const PW: &str = "senha-do-motor-123";

fn encrypted_env() -> Env {
    let env = Env::new();
    let cat = env.catalog();
    init_repository_encrypted(&cat, &env.repo_path(), APP, PW.as_bytes(), KdfParams::FLOOR)
        .unwrap();
    env
}

#[test]
fn folder_backups_history_and_chunks_work_encrypted() {
    let env = encrypted_env();
    let cat = env.catalog();
    let e = open_repository(&cat, &env.repo_path()).unwrap_err();
    assert_eq!(e.code(), "repo.locked");
    let creds = Credentials::password(PW);
    let src = env.base().join("origem");
    std::fs::write(src.join("a.txt"), b"versao 1").unwrap();
    std::fs::write(src.join("b.txt"), vec![3u8; 300_000]).unwrap();
    let mut o = open_repository_with(&cat, &env.repo_path(), &creds).unwrap();
    let first = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    std::fs::write(src.join("a.txt"), b"versao 2, maior").unwrap();
    let second = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    assert_ne!(first.snapshot_id, second.snapshot_id);
    let v = o.repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    drop(o);

    // Catálogo novo: índice de versões e de pedaços refeitos a partir do
    // repositório cifrado.
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir(other.path().join("catalog")).unwrap();
    let cat2 = common::catalog_at(other.path());
    let o = open_repository_with(&cat2, &env.repo_path(), &creds).unwrap();
    assert_eq!(o.sync.discovered, 2);
    assert_eq!(o.history.indexed, 2);
    assert_eq!(o.chunks.indexed, 2);
    let sum = cat2.chunk_summary(o.repo.id()).unwrap();
    assert_eq!(sum.chunk_bytes, v.referenced_object_bytes);
}

#[test]
fn a_repository_known_as_encrypted_that_shows_up_unencrypted_is_refused() {
    let env = encrypted_env();
    let cat = env.catalog();
    let creds = Credentials::password(PW);
    let id = open_repository_with(&cat, &env.repo_path(), &creds)
        .unwrap()
        .repo
        .id()
        .to_owned();
    // Alguém troca o cabeçalho por um "formato 2" com o mesmo id.
    let mut h = panda_repository::Repository::probe(&env.repo_path()).unwrap();
    h.format_version = 2;
    h.stability = panda_repository::format::STABILITY_EXPERIMENTAL.into();
    h.algorithms =
        panda_repository::format::Algorithms::v2(262_144, 1_048_576, 4_194_304, "ab".repeat(32));
    let (bytes, _) = panda_repository::envelope::seal(
        panda_repository::envelope::Kind::RepoHeader,
        &serde_json::to_vec(&h).unwrap(),
    );
    let header = env.repo_path().join(panda_repository::HEADER_FILE);
    let original = std::fs::read(&header).unwrap();
    std::fs::write(&header, bytes).unwrap();
    let e = open_repository(&cat, &env.repo_path()).unwrap_err();
    assert_eq!(e.code(), "engine.repository_downgraded", "{e}");
    assert!(e.to_string().contains("formato 3"));
    let rec = cat
        .repositories()
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    assert_eq!(rec.format_version, 3, "o catálogo continua sabendo");
    std::fs::write(&header, original).unwrap();
    assert!(open_repository_with(&cat, &env.repo_path(), &creds).is_ok());
}

#[test]
fn a_forged_header_with_another_id_at_a_known_location_is_refused() {
    let env = encrypted_env();
    let cat = env.catalog();
    let creds = Credentials::password(PW);
    drop(open_repository_with(&cat, &env.repo_path(), &creds).unwrap());
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir(other.path().join("catalog")).unwrap();
    let ocat = common::catalog_at(other.path());
    let oroot = other.path().join("r2");
    init_repository(&ocat, &oroot, APP).unwrap();
    let header = env.repo_path().join(panda_repository::HEADER_FILE);
    let original = std::fs::read(&header).unwrap();
    std::fs::copy(oroot.join(panda_repository::HEADER_FILE), &header).unwrap();
    std::fs::copy(
        oroot.join(panda_repository::KEY_FILE),
        env.repo_path().join(panda_repository::KEY_FILE),
    )
    .unwrap();
    let e = open_repository(&cat, &env.repo_path()).unwrap_err();
    assert_eq!(e.code(), "engine.repository_downgraded", "{e}");
    // Num catálogo que nunca viu o repositório, a própria pasta denuncia.
    let fresh = tempfile::tempdir().unwrap();
    std::fs::create_dir(fresh.path().join("catalog")).unwrap();
    let e = open_repository(&common::catalog_at(fresh.path()), &env.repo_path()).unwrap_err();
    assert_eq!(e.code(), "repo.downgraded", "{e}");
    std::fs::write(&header, original).unwrap();
    std::fs::remove_file(env.repo_path().join(panda_repository::KEY_FILE)).unwrap();
    assert!(open_repository_with(&cat, &env.repo_path(), &creds).is_ok());
}
