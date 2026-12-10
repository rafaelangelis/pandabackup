//! Retomada pelo USN Journal (Fase "USN + R24", parte B, ADR-033): o que
//! mudou com o monitor parado entra no backup sem percorrer a pasta
//! inteira; a conferência completa periódica continua.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_fs_windows::usn::{self, Journal};
use panda_monitor::{FolderSettings, Notice};
use std::time::Duration;

fn has_journal(p: &std::path::Path) -> bool {
    matches!(usn::query(p), Ok(Journal::Active(_)))
}

fn last_scan(run: &Running) -> Notice {
    run.notices
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|n| matches!(n, Notice::Scan { .. }))
        .cloned()
        .expect("aviso de como a pasta foi olhada")
}

fn populate(src: &std::path::Path) {
    for i in 0..40 {
        let d = src.join("fotos").join(format!("album{i:02}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("foto.jpg"), format!("foto {i}")).unwrap();
    }
    std::fs::create_dir_all(src.join("docs")).unwrap();
    std::fs::write(src.join("docs").join("contrato.txt"), b"versao 1").unwrap();
    std::fs::write(src.join("leia.txt"), b"leia").unwrap();
}

#[test]
fn changes_made_while_stopped_are_picked_up_without_listing_everything() {
    let env = Env::new();
    let src = env.src();
    populate(&src);
    if !has_journal(&src) {
        eprintln!("volume sem journal; teste não se aplica");
        return;
    }
    let id = env.add(&src);
    let run = Running::start(env.base(), fast_options());
    let first = run.wait_cycle("primeiro backup");
    assert!(matches!(first, Notice::Committed { .. }), "{first:?}");
    match last_scan(&run) {
        Notice::Scan {
            by_journal: false,
            listed_dirs,
            ..
        } => assert!(listed_dirs > 40),
        other => panic!("{other:?}"),
    }
    run.stop();
    let j = catalog(env.base()).monitor_journal(&id).unwrap().unwrap();
    assert!(j.position.is_some());
    assert!(!j.last_by_journal);

    // Monitor parado: nenhum aviso do vigia. Uma edição com o mesmo
    // tamanho e a mesma data só aparece no journal.
    let doc = src.join("docs").join("contrato.txt");
    let mtime = std::fs::metadata(&doc).unwrap().modified().unwrap();
    std::fs::write(&doc, b"versao 2").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&doc)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    std::fs::create_dir(src.join("fotos").join("album07").join("novas")).unwrap();
    std::fs::write(
        src.join("fotos")
            .join("album07")
            .join("novas")
            .join("n.jpg"),
        b"nova",
    )
    .unwrap();
    std::fs::remove_file(src.join("leia.txt")).unwrap();

    let run = Running::start(env.base(), fast_options());
    let n = run.wait_cycle("retomada pelo journal");
    assert!(matches!(n, Notice::Committed { .. }), "{n:?}");
    let snap = last_committed(&run.notices).unwrap();
    match last_scan(&run) {
        Notice::Scan {
            by_journal: true,
            listed_dirs,
            records,
            ..
        } => {
            // Raiz, docs, fotos\album07 e a pasta nova (e "fotos", se
            // avisos atrasados das pastas recém-criadas ficaram na fila),
            // de mais de 40.
            assert!(listed_dirs <= 5, "listou {listed_dirs}");
            assert!(records > 0);
        }
        other => panic!("{other:?}"),
    }
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&src)
    );
    let j = catalog(env.base()).monitor_journal(&id).unwrap().unwrap();
    assert!(j.last_by_journal);
    assert_eq!(j.base_snapshot_id.as_deref(), Some(snap.as_str()));
}

#[test]
fn the_periodic_full_check_still_runs() {
    let env = Env::new();
    let src = env.src();
    populate(&src);
    if !has_journal(&src) {
        eprintln!("volume sem journal; teste não se aplica");
        return;
    }
    let cat = catalog(env.base());
    // Menor intervalo aceito pelo cadastro.
    panda_monitor::add_folder(
        &cat,
        &env.repo(),
        &src,
        FolderSettings {
            reconcile_interval: Duration::from_secs(10),
            ..fast_settings()
        },
        None,
    )
    .unwrap();
    drop(cat);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    run.wait_up_to("conferência periódica", Duration::from_secs(40), |n| {
        n.iter().any(|x| {
            matches!(x, Notice::Scan { by_journal: false, reason: Some(r), .. } if r.contains("periódica"))
        })
    });
    run.stop();
}
