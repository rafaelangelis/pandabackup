//! Queda real do processo do monitor em cada ponto do ciclo. Depois de
//! reiniciar: nada se perde (o snapshot final tem todas as alterações), a
//! fila esvazia, o repositório está íntegro e a lacuna aparece como
//! "interrompido".
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_catalog::GapReason;
use panda_monitor::{CRASH_EXIT_CODE, CrashPoint, Notice};
use panda_repository::{Repository, VerifyLevel};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

const ENV_POINT: &str = "PANDA_TEST_MONITOR_CRASH_POINT";
const ENV_BASE: &str = "PANDA_TEST_MONITOR_CRASH_BASE";
const NO_CRASH_EXIT: i32 = 3;

#[test]
#[ignore = "executado como processo filho por monitor_crash_at_every_point"]
fn monitor_crash_child() {
    let (Ok(point), Ok(base)) = (std::env::var(ENV_POINT), std::env::var(ENV_BASE)) else {
        return;
    };
    let base = PathBuf::from(base);
    let mut opts = fast_options();
    opts.crash_at = Some(CrashPoint::from_name(&point).unwrap());
    let (tx, rx) = mpsc::channel();
    let b = base.clone();
    std::thread::spawn(move || {
        let cat = catalog(&b);
        let stop = AtomicBool::new(false);
        let _ = panda_monitor::run(&cat, &opts, &stop, &mut |n| {
            let _ = tx.send(n);
        });
    });
    // Depois do primeiro ciclo, uma alteração nova (gera aviso na fila).
    while let Ok(n) = rx.recv() {
        if is_cycle(&n) {
            std::fs::write(base.join("origem").join("depois.txt"), b"depois").unwrap();
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(10));
    std::process::exit(NO_CRASH_EXIT);
}

#[test]
fn monitor_crash_at_every_point() {
    let exe = std::env::current_exe().unwrap();
    // A queda depois do alerta tem teste próprio (precisa de um ataque).
    for point in CrashPoint::ALL
        .into_iter()
        .filter(|p| *p != CrashPoint::AlertRecorded)
    {
        let env = Env::new();
        let src = env.src();
        std::fs::write(src.join("a.txt"), b"a").unwrap();
        let id = env.add(&src);
        let run = Running::start(env.base(), fast_options());
        run.wait_cycle("primeiro backup");
        run.stop();
        // Alteração antes da queda: o ciclo do filho a encontra.
        std::fs::write(src.join("a.txt"), b"a alterado").unwrap();

        let out = Command::new(&exe)
            .args([
                "monitor_crash_child",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env(ENV_POINT, point.name())
            .env(ENV_BASE, env.base())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(CRASH_EXIT_CODE),
            "{point:?}: o filho não caiu no ponto\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        // Reinício.
        {
            let (repo, _) = Repository::open(&env.repo()).unwrap();
            assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok(), "{point:?}");
        }
        // Garante que "depois.txt" existe também nos pontos em que o filho
        // caiu antes de criá-lo.
        if !src.join("depois.txt").exists() {
            std::fs::write(src.join("depois.txt"), b"depois").unwrap();
        }
        let run = Running::start(env.base(), fast_options());
        run.wait("ciclo que inclui tudo", |n| {
            n.iter()
                .any(|x| matches!(x, Notice::Committed { files: 2, .. }))
                || (n.iter().any(is_cycle)
                    && n.iter().any(|x| matches!(x, Notice::Unchanged { .. })))
        });
        // Espera a fila esvaziar (avisos que chegaram durante o ciclo).
        let t = std::time::Instant::now();
        while catalog(env.base())
            .monitored_folder(&id)
            .unwrap()
            .unwrap()
            .pending_events
            > 0
        {
            assert!(t.elapsed().as_secs() < 30, "{point:?}: fila não esvaziou");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(
            run.count(|n| matches!(
                n,
                Notice::Gap {
                    reason: GapReason::Interrupted,
                    ..
                }
            )),
            1,
            "{point:?}"
        );
        run.stop();
        let cat = catalog(env.base());
        let last = cat
            .monitored_folder(&id)
            .unwrap()
            .unwrap()
            .last_snapshot_id
            .unwrap();
        assert_eq!(
            restored(env.base(), &last, &env.base().join("r")),
            contents(&src),
            "{point:?}"
        );
        let opened = panda_engine::open_repository(&cat, &env.repo()).unwrap();
        assert!(
            panda_engine::list_snapshots(&cat, &opened.repo)
                .unwrap()
                .iter()
                .all(|s| s.status == panda_catalog::SnapshotStatus::Committed),
            "{point:?}"
        );
    }
}
