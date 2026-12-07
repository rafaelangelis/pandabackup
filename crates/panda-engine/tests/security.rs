//! Decisões sobre alertas (Fase 11): só com o repositório certo aberto,
//! uma vez só; congelamento manual e alertas juntos.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::*;

#[test]
fn alerts_are_resolved_only_once_and_only_with_their_own_repository_open() {
    let env = Env::new();
    let cat = env.catalog();
    let a_path = env.repo_path();
    let b_path = env.base().join("outro");
    init_repository(&cat, &a_path, APP).unwrap();
    init_repository(&cat, &b_path, APP).unwrap();
    let a = open_repository(&cat, &a_path).unwrap();
    let b = open_repository(&cat, &b_path).unwrap();

    let damaged = [("x".repeat(36), "commit sumiu".to_owned())];
    let opened = security::record_repository_alert(&cat, a.repo.id(), &damaged, &[])
        .unwrap()
        .unwrap();
    assert!(opened.new);
    // Nada a registrar: nenhum alerta.
    assert!(
        security::record_repository_alert(&cat, a.repo.id(), &[], &[])
            .unwrap()
            .is_none()
    );
    assert!(cat.freeze_state(a.repo.id()).unwrap().is_frozen());
    assert!(!cat.freeze_state(b.repo.id()).unwrap().is_frozen());
    let e = security::refuse_if_frozen(&cat, a.repo.id()).unwrap_err();
    assert_eq!(e.code(), "security.frozen");
    security::refuse_if_frozen(&cat, b.repo.id()).unwrap();

    let e = security::resolve_alert(&cat, &b, &opened.id, false).unwrap_err();
    assert_eq!(e.code(), "security.wrong_repository");
    let e = security::resolve_alert(&cat, &a, &"0".repeat(36), false).unwrap_err();
    assert_eq!(e.code(), "security.alert_unknown");
    security::resolve_alert(&cat, &a, &opened.id, true).unwrap();
    let e = security::resolve_alert(&cat, &a, &opened.id, false).unwrap_err();
    assert_eq!(e.code(), "security.alert_not_open");
    assert!(!cat.freeze_state(a.repo.id()).unwrap().is_frozen());

    // Congelamento manual soma com alerta: descongelar não libera enquanto
    // houver alerta aberto.
    assert!(cat.set_manual_freeze(a.repo.id(), true).unwrap());
    let second = security::record_repository_alert(&cat, a.repo.id(), &[], &damaged)
        .unwrap()
        .unwrap();
    assert!(security::unfreeze(&cat, &a.repo).unwrap());
    let f = cat.freeze_state(a.repo.id()).unwrap();
    assert!(f.is_frozen());
    assert_eq!(f.open_alerts, vec![second.id.clone()]);
    security::resolve_alert(&cat, &a, &second.id, false).unwrap();
    security::refuse_if_frozen(&cat, a.repo.id()).unwrap();
}

/// Dano achado na mesma abertura usada para decidir: recusado (o usuário
/// ainda não viu). Na abertura seguinte, decide normalmente.
#[test]
fn new_damage_found_while_opening_blocks_the_decision() {
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem");
    std::fs::write(src.join("a.txt"), b"um").unwrap();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    std::fs::write(src.join("a.txt"), b"dois").unwrap();
    let s2 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    drop(o);

    std::fs::remove_file(env.repo_path().join("commits").join(&s1.snapshot_id)).unwrap();
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(o.sync.newly_damaged, vec![s1.snapshot_id.clone()]);
    let alert = o.sync.alert_id.clone().unwrap();
    drop(o);

    // Mais dano; a abertura que vai decidir o encontra e junta ao alerta.
    std::fs::remove_file(env.repo_path().join("commits").join(&s2.snapshot_id)).unwrap();
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert_eq!(o.sync.alert_id.as_deref(), Some(alert.as_str()));
    let e = security::resolve_alert(&cat, &o, &alert, false).unwrap_err();
    assert_eq!(e.code(), "security.alert_changed");
    let a = cat.security_alert(&alert).unwrap().unwrap();
    // O resumo conta tudo o que o alerta juntou.
    let v: serde_json::Value = serde_json::from_str(&a.summary).unwrap();
    assert_eq!(v["damagedSnapshots"], 2, "{v}");
    drop(o);
    let o = open_repository(&cat, &env.repo_path()).unwrap();
    assert!(o.sync.newly_damaged.is_empty());
    security::resolve_alert(&cat, &o, &alert, true).unwrap();
}

/// Objeto preso por outro programa durante a verificação completa (erro
/// de leitura, não de conteúdo): o snapshot não é rebaixado nem vira alerta.
#[test]
fn a_file_locked_by_another_program_is_not_damage() {
    use std::os::windows::fs::OpenOptionsExt;
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem");
    std::fs::write(src.join("a.txt"), b"um").unwrap();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut o = open_repository(&cat, &env.repo_path()).unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    let obj = common::lab::files(&env.repo_path().join("objects"))
        .into_iter()
        .next()
        .unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&obj)
        .unwrap();
    let v = o.repo.verify(panda_repository::VerifyLevel::Full).unwrap();
    let sync = sync_catalog_with(
        &cat,
        &o.repo,
        &v.snapshots,
        panda_repository::VerifyLevel::Full,
    )
    .unwrap();
    assert_eq!(sync.unreadable_now, 1, "{sync:?}");
    assert!(sync.newly_damaged.is_empty());
    assert!(sync.alert_id.is_none());
    assert_eq!(
        cat.snapshot(&s1.snapshot_id).unwrap().unwrap().status,
        panda_catalog::SnapshotStatus::Committed
    );
    drop(held);
    let v = o.repo.verify(panda_repository::VerifyLevel::Full).unwrap();
    assert!(v.is_ok());
    assert!(cat.security_alerts(None, false).unwrap().is_empty());
}
