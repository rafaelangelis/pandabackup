//! Fase 11 de ponta a ponta no monitor: ataque real (laboratório) →
//! alerta com evidências, snapshot gravado e marcado, pasta pausada (a fila
//! continua), exclusões congeladas e o snapshot anterior restaurável igual
//! ao original. Também: queda logo depois do alerta, a isca do repositório
//! (arquivo alterado ou commit apagado) e a coleta legítima sem alarme.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "../../panda-engine/tests/common/lab.rs"]
mod lab;

use common::*;
use lab::Attack;
use panda_catalog::{AlertKind, AlertStatus, PauseReason, Signal};
use panda_monitor::{CRASH_EXIT_CODE, CrashPoint, Notice};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const LONG: Duration = Duration::from_secs(90);

fn activity_alert(n: &Notice) -> bool {
    matches!(
        n,
        Notice::Alert {
            folder: Some(_),
            kind: AlertKind::Activity,
            ..
        }
    )
}

fn repo_alert(n: &Notice) -> bool {
    matches!(
        n,
        Notice::Alert {
            folder: None,
            kind: AlertKind::Repository,
            ..
        }
    )
}

fn committed_count(run: &Running) -> usize {
    run.count(|n| matches!(n, Notice::Committed { .. }))
}

/// Pasta do laboratório com o primeiro backup feito. Devolve o snapshot e
/// o conteúdo original.
fn lab_env() -> (
    Env,
    String,
    std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
) {
    let env = Env::new();
    lab::user_folder(&env.src(), 7);
    let before = contents(&env.src());
    let id = env.add(&env.src());
    (env, id, before)
}

#[test]
fn every_lab_attack_alerts_pauses_freezes_and_keeps_the_previous_snapshot_whole() {
    for kind in Attack::ALL {
        let (env, id, before) = lab_env();
        let src = env.src();
        let run = Running::start(env.base(), fast_options());
        run.wait_cycle("primeiro backup");
        let first = last_committed(&run.notices).unwrap();

        lab::attack(&src, kind);
        run.wait_up_to("alerta de atividade", LONG, |n| {
            n.iter().any(activity_alert)
        });
        run.wait("pausa pelo alerta", |n| {
            n.iter().any(|x| {
                matches!(
                    x,
                    Notice::Paused {
                        reason: PauseReason::Alert,
                        ..
                    }
                )
            })
        });
        // Pausada: mudanças novas vão para a fila, sem backup.
        let commits = committed_count(&run);
        std::fs::write(src.join("depois do ataque.txt"), b"fila").unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(
            committed_count(&run),
            commits,
            "{kind:?}: pasta pausada gravou"
        );
        run.stop();

        let cat = catalog(env.base());
        let folder = cat.monitored_folder(&id).unwrap().unwrap();
        assert!(
            folder.pending_events > 0,
            "{kind:?}: a fila deveria continuar"
        );
        let alerts = cat.security_alerts(None, true).unwrap();
        assert_eq!(alerts.len(), 1, "{kind:?}: {alerts:#?}");
        let a = &alerts[0];
        assert_eq!(a.kind, AlertKind::Activity);
        assert_eq!(a.status, AlertStatus::Open);
        assert_eq!(a.folder_id.as_deref(), Some(id.as_str()));
        let suspect = a.snapshot_id.clone().unwrap();
        assert_ne!(suspect, first);
        assert_eq!(folder.last_snapshot_id.as_deref(), Some(suspect.as_str()));
        let evidence = cat.alert_evidence(&a.id).unwrap();
        assert!(!evidence.is_empty(), "{kind:?}");
        // Evidência com caminho relativo da pasta, sem o caminho completo.
        assert!(
            evidence.iter().all(|e| !e.item.contains(':')),
            "{evidence:#?}"
        );
        let pause = cat.folder_pause(&id).unwrap().unwrap();
        assert_eq!(pause.reason, PauseReason::Alert);
        assert_eq!(pause.alert_id.as_deref(), Some(a.id.as_str()));
        let repo_id = folder.repository_id.clone();
        assert!(cat.freeze_state(&repo_id).unwrap().is_frozen());
        assert!(cat.suspect_snapshots(&repo_id).unwrap().contains(&suspect));
        let e = panda_engine::security::refuse_if_frozen(&cat, &repo_id).unwrap_err();
        assert_eq!(e.code(), "security.frozen");

        // O snapshot de antes do ataque restaura igual ao original.
        let dest = env.base().join(format!("restaurado-{kind:?}"));
        assert_eq!(restored(env.base(), &first, &dest), before, "{kind:?}");

        let opened = panda_engine::open_repository(&cat, &env.repo()).unwrap();
        if kind == Attack::InPlace {
            // Falso positivo: a pasta retoma e a fila vira backup.
            let resumed =
                panda_engine::security::resolve_alert(&cat, &opened, &a.id, false).unwrap();
            assert_eq!(resumed, vec![id.clone()]);
            assert!(cat.folder_pause(&id).unwrap().is_none());
            assert!(!cat.freeze_state(&repo_id).unwrap().is_frozen());
            assert!(!cat.suspect_snapshots(&repo_id).unwrap().contains(&suspect));
            drop(opened);
            let run = Running::start(env.base(), fast_options());
            run.wait_up_to("backup da fila", LONG, |n| {
                n.iter().any(|x| matches!(x, Notice::Committed { .. }))
            });
            assert_eq!(run.count(activity_alert), 0);
            run.stop();
        } else {
            // Ataque confirmado: o snapshot segue marcado e a pasta pausada;
            // retomar exige o repositório aberto.
            let resumed =
                panda_engine::security::resolve_alert(&cat, &opened, &a.id, true).unwrap();
            assert!(resumed.is_empty());
            assert!(cat.suspect_snapshots(&repo_id).unwrap().contains(&suspect));
            assert!(!cat.freeze_state(&repo_id).unwrap().is_frozen());
            let e = panda_engine::security::resume_folder(&cat, &id, None).unwrap_err();
            assert_eq!(e.code(), "security.repository_required");
            assert!(panda_engine::security::resume_folder(&cat, &id, Some(&opened.repo)).unwrap());
            // Retenção "manter só o último": o snapshot atacado fica sem
            // contar, e o de antes do ataque é o que fica como mais recente.
            let policy = panda_catalog::RetentionPolicy {
                keep_last: Some(1),
                ..panda_catalog::RetentionPolicy::default()
            };
            let p = panda_engine::retention::preview_with(
                &cat,
                &opened.repo,
                &policy,
                time::OffsetDateTime::now_utc(),
            )
            .unwrap();
            let rules = |s: &str| {
                p.decisions
                    .iter()
                    .find(|d| d.snapshot_id == s)
                    .map(|d| (d.keep, d.rules.clone()))
                    .unwrap()
            };
            let (keep, r) = rules(&suspect);
            assert!(
                keep && r.contains(&panda_engine::retention::KeepRule::Suspect),
                "{r:?}"
            );
            let (keep, r) = rules(&first);
            assert!(
                keep && r.contains(&panda_engine::retention::KeepRule::Newest),
                "{r:?}"
            );
            assert!(!p.to_mark.contains(&first) && !p.to_mark.contains(&suspect));
        }
    }
}

const ENV_BASE: &str = "PANDA_TEST_ALERT_CRASH_BASE";
const ENV_POINT: &str = "PANDA_TEST_ALERT_CRASH_POINT";

/// Roda o filho que cai em `point` e confere que caiu.
fn crash_child_at(base: &Path, point: CrashPoint) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "alert_crash_child",
            "--exact",
            "--ignored",
            "--test-threads=1",
        ])
        .env(ENV_BASE, base)
        .env(ENV_POINT, point.name())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(CRASH_EXIT_CODE),
        "{point:?}: o filho não caiu no ponto\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "executado como processo filho por a_crash_right_after_the_alert_keeps_it_consistent"]
fn alert_crash_child() {
    let Ok(base) = std::env::var(ENV_BASE) else {
        return;
    };
    let base = PathBuf::from(base);
    let mut opts = fast_options();
    let point = std::env::var(ENV_POINT).unwrap();
    opts.crash_at = Some(CrashPoint::from_name(&point).unwrap());
    let cat = catalog(&base);
    let stop = AtomicBool::new(false);
    // Prazo: se o ponto nunca chega (ex.: nada foi medido), o filho para e
    // sai com outro código, e o pai falha em vez de esperar para sempre.
    std::thread::scope(|s| {
        s.spawn(|| {
            let end = std::time::Instant::now() + LONG;
            while std::time::Instant::now() < end && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
            }
            stop.store(true, Ordering::SeqCst);
        });
        let _ = panda_monitor::run(&cat, &opts, &stop, &mut |_| {});
        stop.store(true, Ordering::SeqCst);
    });
    std::process::exit(3);
}

#[test]
fn a_crash_right_after_the_alert_keeps_it_consistent() {
    let (env, id, before) = lab_env();
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();
    run.stop();
    lab::attack(&env.src(), Attack::InPlace);

    crash_child_at(env.base(), CrashPoint::AlertRecorded);

    // Alerta, pausa e fechamento do ciclo foram juntos.
    let cat = catalog(env.base());
    let alerts = cat.security_alerts(None, true).unwrap();
    assert_eq!(alerts.len(), 1);
    let suspect = alerts[0].snapshot_id.clone().unwrap();
    let folder = cat.monitored_folder(&id).unwrap().unwrap();
    assert_eq!(folder.last_snapshot_id.as_deref(), Some(suspect.as_str()));
    assert_eq!(
        cat.folder_pause(&id).unwrap().unwrap().reason,
        PauseReason::Alert
    );
    drop(cat);

    // Reiniciado: continua pausado, sem novo backup nem novo alerta.
    let run = Running::start(env.base(), fast_options());
    run.wait("aviso de pausa", |n| {
        n.iter().any(|x| matches!(x, Notice::Paused { .. }))
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(committed_count(&run), 0);
    assert_eq!(run.count(activity_alert), 0);
    run.stop();
    assert_eq!(restored(env.base(), &first, &env.base().join("r")), before);
}

fn object_files(repo: &Path) -> Vec<PathBuf> {
    lab::files(&repo.join("objects"))
}

#[test]
fn a_changed_repository_file_or_a_deleted_commit_raises_the_repository_alarm() {
    let env = Env::new();
    std::fs::write(env.src().join("a.txt"), b"conteudo").unwrap();
    let _id = env.add(&env.src());
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    // Espera a conferência dos arquivos que o próprio backup gravou.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(run.count(repo_alert), 0, "o próprio backup não é alarme");

    // Um objeto alterado (um byte).
    let obj = object_files(&env.repo()).into_iter().next().unwrap();
    let mut data = std::fs::read(&obj).unwrap();
    let last = data.len() - 1;
    data[last] ^= 0x55;
    std::fs::write(&obj, &data).unwrap();
    run.wait_up_to("alarme do repositório", LONG, |n| n.iter().any(repo_alert));

    // Um commit apagado: o snapshot passa a ter problema (mesmo alerta).
    let commit = lab::files(&env.repo().join("commits"))
        .into_iter()
        .next()
        .unwrap();
    std::fs::remove_file(&commit).unwrap();
    run.wait_up_to("segundo aviso", LONG, |n| {
        n.iter().filter(|x| repo_alert(x)).count() >= 2
    });
    run.stop();

    let cat = catalog(env.base());
    let alerts = cat.security_alerts(None, true).unwrap();
    assert_eq!(alerts.len(), 1, "evidências novas vão para o alerta aberto");
    assert_eq!(alerts[0].kind, AlertKind::Repository);
    let ev = cat.alert_evidence(&alerts[0].id).unwrap();
    assert!(
        ev.iter().any(|e| e.signal == Signal::RepositoryFile),
        "{ev:#?}"
    );
    assert!(
        ev.iter().any(|e| e.signal == Signal::RepositoryDamage),
        "{ev:#?}"
    );
    let repo_id = &alerts[0].repository_id;
    assert!(cat.freeze_state(repo_id).unwrap().is_frozen());
}

#[test]
fn a_legitimate_collection_does_not_raise_the_alarm() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("a.txt"), b"primeira versao").unwrap();
    let _id = env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();
    std::fs::write(src.join("a.txt"), b"segunda versao, outra coisa").unwrap();
    std::fs::write(src.join("b.txt"), b"novo").unwrap();
    run.wait_cycle("segundo backup");
    std::thread::sleep(Duration::from_secs(3));

    // Coleta com o monitor rodando: apaga commit, manifest e objetos do
    // primeiro snapshot.
    let cat = catalog(env.base());
    let before = object_files(&env.repo()).len();
    let mut o = loop {
        match panda_engine::open_repository(&cat, &env.repo()) {
            Ok(o) => break o,
            Err(e) if e.code() == "repo.busy" => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => panic!("{e}"),
        }
    };
    let now = time::OffsetDateTime::now_utc();
    panda_engine::retention::forget(&cat, &o.repo, &first, false, now).unwrap();
    let r = panda_engine::retention::collect_garbage(&cat, &mut o, now + time::Duration::days(8))
        .unwrap();
    assert!(!r.run.removed_snapshots.is_empty(), "{r:#?}");
    drop(o);
    assert!(
        object_files(&env.repo()).len() < before,
        "a coleta apagou objetos"
    );

    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(run.count(repo_alert), 0, "coleta legítima não é alarme");
    run.stop();
    assert!(
        catalog(env.base())
            .security_alerts(None, false)
            .unwrap()
            .is_empty()
    );
}

/// Queda entre o commit do snapshot atacado e o alerta: o próximo ciclo
/// mede de novo e abre o alerta; o snapshot gravado antes da queda (o mesmo
/// estado atacado, sem marca) também fica suspeito.
#[test]
fn a_crash_between_the_commit_and_the_alert_marks_both_snapshots() {
    let (env, id, before) = lab_env();
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();
    run.stop();
    lab::attack(&env.src(), Attack::NewExtension);
    crash_child_at(env.base(), CrashPoint::SnapshotCommitted);

    let cat = catalog(env.base());
    assert!(cat.security_alerts(None, false).unwrap().is_empty());
    let folder = cat.monitored_folder(&id).unwrap().unwrap();
    let repo_id = folder.repository_id.clone();
    let orphan: Vec<String> = cat
        .snapshots(&repo_id)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .filter(|s| *s != first)
        .collect();
    assert_eq!(orphan.len(), 1, "snapshot gravado antes da queda");
    drop(cat);

    let run = Running::start(env.base(), fast_options());
    run.wait_up_to("alerta depois da queda", LONG, |n| {
        n.iter().any(activity_alert)
    });
    run.stop();
    let cat = catalog(env.base());
    let alert = &cat.security_alerts(None, true).unwrap()[0];
    let alerted = alert.snapshot_id.clone().unwrap();
    assert_ne!(alerted, orphan[0]);
    let suspect = cat.suspect_snapshots(&repo_id).unwrap();
    assert!(suspect.contains(&alerted), "{suspect:?}");
    assert!(suspect.contains(&orphan[0]), "{suspect:?}");
    assert!(!suspect.contains(&first), "{suspect:?}");
    assert_eq!(restored(env.base(), &first, &env.base().join("r")), before);
}

/// O repositório deixa de abrir (cabeçalho apagado) com o monitor rodando:
/// depois de algumas tentativas, alerta de repositório.
#[test]
fn a_repository_that_stops_opening_raises_the_alarm() {
    let env = Env::new();
    std::fs::write(env.src().join("a.txt"), b"conteudo").unwrap();
    let _id = env.add(&env.src());
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    std::thread::sleep(Duration::from_secs(3));
    std::fs::remove_file(env.repo().join(panda_repository::HEADER_FILE)).unwrap();
    run.wait_up_to("alarme do repositório", LONG, |n| n.iter().any(repo_alert));
    run.stop();
    let cat = catalog(env.base());
    let alerts = cat.security_alerts(None, true).unwrap();
    assert_eq!(alerts.len(), 1);
    let ev = cat.alert_evidence(&alerts[0].id).unwrap();
    assert!(
        ev.iter()
            .any(|e| e.detail.as_deref().is_some_and(|d| d.contains("não abre"))),
        "{ev:#?}"
    );
}
