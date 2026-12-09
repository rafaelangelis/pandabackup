//! Fase 7: monitor contínuo num repositório cifrado (formato 3). Sem a
//! credencial, nada é gravado e o erro aparece; com a chave em memória,
//! cada alteração vira snapshot cifrado e restaurável.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Running, catalog, contents, fast_options, fast_settings};
use panda_monitor::Notice;
use panda_repository::{Credentials, KdfParams};

const PW: &str = "senha-do-monitor-123";

#[test]
fn monitor_backs_up_into_an_encrypted_repository_only_with_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    std::fs::create_dir(base.join("catalog")).unwrap();
    let src = base.join("origem");
    std::fs::create_dir(&src).unwrap();
    let repo = base.join("repo");
    let cat = catalog(base);
    panda_engine::init_repository_encrypted(&cat, &repo, APP, PW.as_bytes(), KdfParams::FLOOR)
        .unwrap();
    // Cadastrar exige abrir o repositório: sem senha, recusado.
    let e = panda_monitor::add_folder(&cat, &repo, &src, fast_settings(), None).unwrap_err();
    assert!(e.to_string().contains("senha"), "{e}");
    let creds = Credentials::password(PW);
    panda_monitor::add_folder_with(&cat, &repo, &src, fast_settings(), None, &creds).unwrap();
    drop(cat);

    // Sem credencial no monitor: erro na pasta, nenhum snapshot.
    std::fs::write(src.join("a.txt"), b"primeira versao").unwrap();
    let run = Running::start(base, fast_options());
    run.wait("erro por falta de senha", |n| {
        n.iter().any(|x| matches!(x, Notice::Error { .. }))
    });
    run.stop();
    let cat = catalog(base);
    let opened = panda_engine::open_repository_with(&cat, &repo, &creds).unwrap();
    assert!(
        opened
            .repo
            .snapshots(panda_repository::VerifyLevel::Quick)
            .unwrap()
            .is_empty()
    );
    let master = opened.repo.master_key().unwrap().clone();
    drop(opened);
    drop(cat);

    // Com a chave mestra em memória (como a CLI faz): grava e restaura.
    let mut opts = fast_options();
    opts.credentials
        .insert(repo.clone(), Credentials::Master(master));
    let run = Running::start(base, opts);
    let n = run.wait_cycle("primeiro snapshot cifrado");
    let Notice::Committed { snapshot_id, .. } = n else {
        panic!("{n:?}");
    };
    run.stop();
    let cat = catalog(base);
    let opened = panda_engine::open_repository_with(&cat, &repo, &creds).unwrap();
    let v = opened
        .repo
        .verify(panda_repository::VerifyLevel::Full)
        .unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.format_version, 3);
    let dest = base.join("restaurado");
    panda_engine::restore_snapshot(
        &cat,
        &opened.repo,
        &panda_restore::RestoreRequest {
            snapshot_id: &snapshot_id,
            destination: &dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert_eq!(contents(&dest), contents(&src));
}

/// Outro repositório colocado no lugar do cadastrado (mesmo caminho, outro
/// id): o monitor acusa e não grava nada nele.
#[test]
fn monitor_refuses_a_replaced_repository() {
    let env = common::Env::new();
    std::fs::write(env.src().join("a.txt"), b"x").unwrap();
    env.add(&env.src());
    // Troca: o original vai para outro lugar e um novo nasce no caminho.
    let moved = env.base().join("repo-original");
    std::fs::rename(env.repo(), &moved).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir(other.path().join("catalog")).unwrap();
    panda_engine::init_repository(&catalog(other.path()), &env.repo(), APP).unwrap();
    let run = Running::start(env.base(), fast_options());
    run.wait("erro de repositório trocado", |n| {
        n.iter().any(
            |x| matches!(x, Notice::Error { code, .. } if *code == "monitor.repository_replaced"),
        )
    });
    run.stop();
    let cat = catalog(env.base());
    let fresh = tempfile::tempdir().unwrap();
    std::fs::create_dir(fresh.path().join("catalog")).unwrap();
    let o = panda_engine::open_repository(&catalog(fresh.path()), &env.repo()).unwrap();
    assert!(
        o.repo
            .snapshots(panda_repository::VerifyLevel::Quick)
            .unwrap()
            .is_empty(),
        "gravou no repositório trocado"
    );
    drop(cat);
}
