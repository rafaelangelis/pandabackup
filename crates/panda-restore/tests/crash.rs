//! Quedas reais durante a restauração: um processo filho é encerrado na hora
//! em cada ponto; o destino só pode existir se a restauração terminou, e o
//! repositório continua íntegro.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_repository::{Repository, VerifyLevel};
use panda_restore::*;
use std::path::PathBuf;
use std::process::Command;

const ENV_POINT: &str = "PANDA_TEST_RESTORE_CRASH_POINT";
const ENV_BASE: &str = "PANDA_TEST_RESTORE_CRASH_BASE";
const ENV_SNAPSHOT: &str = "PANDA_TEST_RESTORE_CRASH_SNAPSHOT";
const NO_CRASH_EXIT: i32 = 3;

#[test]
#[ignore = "executado como processo filho por restore_crash_at_every_point"]
fn restore_crash_child() {
    let (Ok(point), Ok(base), Ok(snapshot)) = (
        std::env::var(ENV_POINT),
        std::env::var(ENV_BASE),
        std::env::var(ENV_SNAPSHOT),
    ) else {
        return;
    };
    let point = RestorePoint::from_name(&point).unwrap();
    let base = PathBuf::from(base);
    let (repo, _) = Repository::open(&base.join("repo")).unwrap();
    let dest = base.join("restaurado");
    let _ = restore_with_fault(
        &repo,
        &RestoreRequest {
            snapshot_id: &snapshot,
            destination: &dest,
            selection: None,
            permissions: false,
        },
        RestoreFault {
            point,
            skip: u32::from(point == RestorePoint::FileWritten),
            action: FaultAction::Crash,
        },
    );
    std::process::exit(NO_CRASH_EXIT);
}

#[test]
fn restore_crash_at_every_point() {
    let exe = std::env::current_exe().unwrap();
    for point in RestorePoint::ALL {
        let dir = tempfile::tempdir().unwrap();
        let root = new_repo(dir.path());
        let id = {
            let (mut repo, _) = Repository::open(&root).unwrap();
            sample_snapshot(&mut repo)
        };
        let out = Command::new(&exe)
            .args([
                "restore_crash_child",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env(ENV_POINT, point.name())
            .env(ENV_BASE, dir.path())
            .env(ENV_SNAPSHOT, &id)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(CRASH_EXIT_CODE),
            "{point:?}: filho não caiu no ponto esperado\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let dest = dir.path().join("restaurado");
        let partials = partial_folders_near(&dest);
        if point == RestorePoint::Published {
            assert!(dest.is_dir(), "{point:?}");
            assert!(partials.is_empty(), "{point:?}");
        } else {
            assert!(!dest.exists(), "{point:?}: destino incompleto publicado");
            assert_eq!(
                partials.len(),
                1,
                "{point:?}: parcial deve ficar para o usuário"
            );
        }

        // "Reinício": o repositório está íntegro e a restauração funciona
        // (o mesmo destino, se a anterior não chegou a publicar).
        let (repo, _) = Repository::open(&root).unwrap();
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok(), "{point:?}");
        let again = if point == RestorePoint::Published {
            dir.path().join("de-novo")
        } else {
            dest.clone()
        };
        let r = restore(
            &repo,
            &RestoreRequest {
                snapshot_id: &id,
                destination: &again,
                selection: None,
                permissions: false,
            },
        )
        .unwrap();
        assert_eq!(r.files, 3, "{point:?}");
        clear_readonly(dir.path());
    }
}
