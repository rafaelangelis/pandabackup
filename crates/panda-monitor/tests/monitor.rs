//! Monitoramento ponta a ponta (aceite da Fase 4): criar, alterar,
//! renomear, mover e excluir; desconectar e reconectar; eventos perdidos
//! reconciliados ou sinalizados. Arquivos reais, vigia real.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_catalog::{GapReason, MonitorState};
use panda_monitor::Notice;
use std::os::windows::fs::OpenOptionsExt;
use std::time::Duration;

fn pending(env: &Env, id: &str) -> u64 {
    catalog(env.base())
        .monitored_folder(id)
        .unwrap()
        .unwrap()
        .pending_events
}

#[test]
fn every_kind_of_change_reaches_a_verified_snapshot() {
    let env = Env::new();
    let src = env.src();
    std::fs::create_dir_all(src.join("docs").join("antiga")).unwrap();
    std::fs::write(src.join("docs").join("a.txt"), b"a1").unwrap();
    std::fs::write(src.join("docs").join("antiga").join("x.txt"), b"x").unwrap();
    std::fs::write(src.join("vai-mover.txt"), b"m").unwrap();
    std::fs::write(src.join("vai-apagar.txt"), b"d").unwrap();
    let id = env.add(&src);

    let run = Running::start(env.base(), fast_options());
    let first = run.wait_cycle("primeiro backup");
    assert!(
        matches!(first, Notice::Committed { files: 4, .. }),
        "{first:?}"
    );

    // Todas as operações de uma vez; a estabilidade agrupa num ciclo só.
    std::fs::write(src.join("novo 🌊.txt"), b"novo").unwrap();
    std::fs::write(src.join("docs").join("a.txt"), b"a2 maior").unwrap();
    std::fs::rename(
        src.join("docs").join("antiga"),
        src.join("docs").join("nova"),
    )
    .unwrap();
    std::fs::rename(
        src.join("vai-mover.txt"),
        src.join("docs").join("movido.txt"),
    )
    .unwrap();
    std::fs::remove_file(src.join("vai-apagar.txt")).unwrap();
    std::fs::create_dir(src.join("pasta vazia")).unwrap();
    let after = run.wait_cycle("backup das alterações");
    assert!(matches!(after, Notice::Committed { .. }), "{after:?}");
    let snap = last_committed(&run.notices).unwrap();

    // Nada mais muda: nenhum snapshot novo (só conferências sem alteração).
    std::thread::sleep(Duration::from_millis(800));
    let summary = run.stop();
    assert_eq!(summary.snapshots, 2, "{summary:?}");
    assert_eq!(pending(&env, &id), 0, "fila limpa depois do commit");
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&src)
    );
    let f = catalog(env.base()).monitored_folder(&id).unwrap().unwrap();
    assert_eq!(f.state, MonitorState::Stopped);
    assert!(f.stopped_cleanly);
    assert_eq!(f.last_snapshot_id.as_deref(), Some(snap.as_str()));
}

#[test]
fn changes_while_stopped_are_reconciled_and_the_gap_is_recorded() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    let id = env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    run.stop();

    // Monitor desligado: alterações sem nenhum aviso do vigia.
    std::fs::write(src.join("a.txt"), b"alterado com o monitor parado").unwrap();
    std::fs::write(src.join("b.txt"), b"b").unwrap();

    let run = Running::start(env.base(), fast_options());
    let n = run.wait_cycle("reconciliação ao iniciar");
    assert!(matches!(n, Notice::Committed { .. }), "{n:?}");
    let snap = last_committed(&run.notices).unwrap();
    assert_eq!(
        run.count(|n| matches!(
            n,
            Notice::Gap {
                reason: GapReason::Stopped,
                ..
            }
        )),
        1
    );
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&src)
    );
    let gaps = catalog(env.base()).monitor_gaps(&id, 10).unwrap();
    assert!(
        gaps.iter()
            .any(|g| g.reason == GapReason::Stopped && g.ended_at.is_some())
    );
}

#[test]
fn lost_events_are_flagged_and_reconciled() {
    let env = Env::new();
    let src = env.src();
    let id = env.add(&src);
    let mut opts = fast_options();
    // Buffer mínimo + consumidor lento: o Windows descarta avisos.
    opts.watcher_buffer = 64;
    opts.watcher_sink_delay = Some(Duration::from_millis(50));
    let run = Running::start(env.base(), opts);
    run.wait_cycle("primeiro backup (pasta vazia)");
    for i in 0..1500 {
        std::fs::write(src.join(format!("f{i:04}.txt")), format!("{i}")).unwrap();
    }
    run.wait("aviso de perda", |n| {
        n.iter().any(|x| {
            matches!(
                x,
                Notice::Gap {
                    reason: GapReason::Overflow,
                    ..
                }
            )
        })
    });
    // A reconciliação encontra tudo, mesmo sem os avisos perdidos. Um
    // ciclo pode acontecer no meio da gravação (runner lento): vale o
    // snapshot que tem os 1500. `files` é o total do snapshot; os
    // reaproveitados (`unchanged`) já estão contados nele.
    run.wait_up_to(
        "snapshot com os 1500 arquivos",
        Duration::from_secs(120),
        |n| {
            n.iter()
                .any(|x| matches!(x, Notice::Committed { files, .. } if *files == 1500))
        },
    );
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")).len(),
        1500
    );
    assert!(
        catalog(env.base())
            .monitor_gaps(&id, 50)
            .unwrap()
            .iter()
            .any(|g| g.reason == GapReason::Overflow)
    );
}

#[test]
fn full_queue_is_flagged_and_nothing_is_lost() {
    let env = Env::new();
    let src = env.src();
    env.add(&src);
    let mut opts = fast_options();
    opts.queue_limit = 5;
    let run = Running::start(env.base(), opts);
    run.wait_cycle("primeiro backup");
    for i in 0..50 {
        std::fs::write(src.join(format!("f{i:02}.txt")), b"x").unwrap();
    }
    run.wait("fila cheia sinalizada", |n| {
        n.iter().any(|x| {
            matches!(
                x,
                Notice::Gap {
                    reason: GapReason::QueueFull,
                    ..
                }
            )
        })
    });
    // Um ciclo pode cair no meio da gravação: vale o snapshot com os 50
    // (`files` é o total; os reaproveitados já estão nele).
    run.wait("snapshot com os 50", |n| {
        n.iter()
            .any(|x| matches!(x, Notice::Committed { files, .. } if *files == 50))
    });
    let s = run.stop();
    assert!(s.events_rejected > 0);
}

#[test]
fn folder_removed_and_returned_never_counts_as_deletion() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    std::fs::write(src.join("b.txt"), b"b").unwrap();
    let id = env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();

    // "Desconectar": a pasta some do caminho monitorado.
    let away = env.base().join("guardada");
    std::fs::rename(&src, &away).unwrap();
    run.wait("indisponível", |n| {
        n.iter().any(|x| matches!(x, Notice::Unavailable { .. }))
    });
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(last_committed(&run.notices).unwrap(), first, "nada gravado");

    // Outra pasta no mesmo caminho: recusada, nada gravado.
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("impostor.txt"), b"?").unwrap();
    run.wait("disco/pasta trocada", |n| {
        n.iter().any(|x| matches!(x, Notice::VolumeMismatch { .. }))
    });
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(last_committed(&run.notices).unwrap(), first, "nada gravado");
    std::fs::remove_dir_all(&src).unwrap();

    // "Reconectar" a original, alterada enquanto estava fora.
    std::fs::write(away.join("b.txt"), b"b alterado fora").unwrap();
    std::fs::rename(&away, &src).unwrap();
    run.wait("snapshot depois de voltar", |n| {
        n.iter()
            .any(|x| matches!(x, Notice::Committed { snapshot_id, .. } if *snapshot_id != first))
    });
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&src)
    );
    let gaps = catalog(env.base()).monitor_gaps(&id, 20).unwrap();
    assert!(gaps.iter().any(|g| g.reason == GapReason::Unavailable));
    assert!(gaps.iter().any(|g| g.reason == GapReason::VolumeMismatch));
    assert!(gaps.iter().all(|g| g.ended_at.is_some()));
}

/// Unidade virtual (`subst`, sem administrador): a letra some e volta, e
/// depois aponta para outra pasta.
#[test]
fn drive_letter_disconnect_and_reconnect_with_subst() {
    let Some(letter) = free_drive_letter() else {
        eprintln!("nenhuma letra de unidade livre; teste não executado");
        return;
    };
    let env = Env::new();
    let real = env.src();
    std::fs::write(real.join("a.txt"), b"a").unwrap();
    let drive = format!("{letter}:");
    let root = std::path::PathBuf::from(format!("{drive}\\"));
    subst(&[&drive, real.to_str().unwrap()]);
    let _guard = SubstGuard(drive.clone());
    env.add(&root);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();

    subst(&[&drive, "/d"]);
    // Alteração com a letra desconectada: o ciclo acha a pasta indisponível.
    std::fs::write(real.join("b.txt"), b"b").unwrap();
    run.wait("indisponível", |n| {
        n.iter().any(|x| matches!(x, Notice::Unavailable { .. }))
    });
    // Letra apontando para outra pasta: recusada.
    let other = env.base().join("outra");
    std::fs::create_dir(&other).unwrap();
    subst(&[&drive, other.to_str().unwrap()]);
    run.wait("outra pasta na mesma letra", |n| {
        n.iter().any(|x| matches!(x, Notice::VolumeMismatch { .. }))
    });
    assert_eq!(last_committed(&run.notices).unwrap(), first);
    subst(&[&drive, "/d"]);
    // Reconectada a certa: reconcilia (b.txt entra).
    subst(&[&drive, real.to_str().unwrap()]);
    run.wait("snapshot depois de reconectar", |n| {
        n.iter()
            .any(|x| matches!(x, Notice::Committed { snapshot_id, .. } if *snapshot_id != first))
    });
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&real)
    );
}

fn free_drive_letter() -> Option<char> {
    ('P'..='Y')
        .rev()
        .find(|c| !std::path::Path::new(&format!("{c}:\\")).exists())
}

fn subst(args: &[&str]) {
    let out = std::process::Command::new("subst")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "subst {args:?}: {out:?}");
}

struct SubstGuard(String);
impl Drop for SubstGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("subst")
            .args([self.0.as_str(), "/d"])
            .output();
    }
}

#[test]
fn locked_file_keeps_previous_version_then_retries() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("planilha.xlsx"), b"versao 1").unwrap();
    env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");

    std::fs::write(src.join("planilha.xlsx"), b"versao 2").unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(src.join("planilha.xlsx"))
        .unwrap();
    run.wait("versão anterior mantida", |n| {
        n.iter().any(|x| {
            matches!(
                x,
                Notice::Committed {
                    kept_previous: 1,
                    ..
                }
            )
        })
    });
    run.wait("nova tentativa agendada", |n| {
        n.iter().any(|x| matches!(x, Notice::RetryScheduled { .. }))
    });
    let kept = last_committed(&run.notices).unwrap();
    let commits_so_far = run.count(|x| matches!(x, Notice::Committed { .. }));
    drop(lock);
    run.wait("versão nova depois de destravar", |n| {
        n.iter()
            .filter(|x| matches!(x, Notice::Committed { .. }))
            .skip(commits_so_far)
            .any(|x| {
                matches!(
                    x,
                    Notice::Committed {
                        kept_previous: 0,
                        ..
                    }
                )
            })
    });
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    let r = restored(env.base(), &kept, &env.base().join("r1"));
    assert_eq!(
        r[std::path::Path::new("planilha.xlsx")].as_deref(),
        Some(&b"versao 1"[..])
    );
    let r = restored(env.base(), &snap, &env.base().join("r2"));
    assert_eq!(
        r[std::path::Path::new("planilha.xlsx")].as_deref(),
        Some(&b"versao 2"[..])
    );
}

#[test]
fn repository_inside_the_folder_does_not_trigger_itself() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    // Repositório dentro da pasta monitorada.
    let inner = src.join("repo-interno");
    let cat = catalog(env.base());
    panda_engine::init_repository(&cat, &inner, APP).unwrap();
    panda_monitor::add_folder(&cat, &inner, &src, fast_settings(), None).unwrap();
    drop(cat);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    // Gravar o snapshot mexeu no repositório; isso não pode gerar outro.
    std::thread::sleep(Duration::from_millis(1500));
    let s = run.stop();
    assert_eq!(s.snapshots, 1, "{s:?}");
    assert_eq!(s.events_stored, 0, "{s:?}");
}

#[test]
fn adding_a_folder_refuses_unsafe_choices() {
    let env = Env::new();
    let cat = catalog(env.base());
    let src = env.src();
    let s = fast_settings();
    let code = |r: Result<_, panda_monitor::MonitorError>| {
        r.map(|_: panda_catalog::MonitoredFolder| ())
            .unwrap_err()
            .code()
    };
    assert_eq!(
        code(panda_monitor::add_folder(
            &cat,
            &env.repo(),
            &env.base().join("nao-existe"),
            s,
            None
        )),
        "monitor.folder"
    );
    std::fs::write(src.join("arq.txt"), b"x").unwrap();
    assert_eq!(
        code(panda_monitor::add_folder(
            &cat,
            &env.repo(),
            &src.join("arq.txt"),
            s,
            None
        )),
        "monitor.folder"
    );
    assert_eq!(
        code(panda_monitor::add_folder(
            &cat,
            &env.repo(),
            &env.repo().join("objects"),
            s,
            None
        )),
        "monitor.folder"
    );
    // Pasta que contém a pasta de dados do aplicativo (o catálogo).
    assert_eq!(
        code(panda_monitor::add_folder(
            &cat,
            &env.repo(),
            env.base(),
            s,
            Some(&env.base().join("catalog"))
        )),
        "monitor.folder"
    );
    let junction = env.base().join("atalho");
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&src)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        code(panda_monitor::add_folder(
            &cat,
            &env.repo(),
            &junction,
            s,
            None
        )),
        "monitor.folder"
    );
    panda_monitor::add_folder(&cat, &env.repo(), &src, s, None).unwrap();
    assert_eq!(
        code(panda_monitor::add_folder(&cat, &env.repo(), &src, s, None)),
        "catalog.duplicate"
    );
    assert!(cat.monitored_folders().unwrap().len() == 1);
}

#[test]
fn a_deletion_alone_is_backed_up() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("fica.txt"), b"fica").unwrap();
    std::fs::write(src.join("sai.txt"), b"sai").unwrap();
    env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    std::fs::remove_file(src.join("sai.txt")).unwrap();
    let n = run.wait_cycle("backup da exclusão");
    assert!(matches!(n, Notice::Committed { files: 1, .. }), "{n:?}");
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    assert_eq!(
        restored(env.base(), &snap, &env.base().join("r")),
        contents(&src)
    );
}

/// Fase 10: uma coleta de lixo segura o repositório; o monitor espera (sem
/// erro, sem perder a alteração) e faz o backup assim que ele é liberado.
#[test]
fn a_collection_holding_the_repository_only_delays_the_monitor() {
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("a.txt"), b"a1").unwrap();
    let id = env.add(&src);
    let run = Running::start(env.base(), fast_options());
    run.wait_cycle("primeiro backup");
    let first = last_committed(&run.notices).unwrap();
    std::fs::write(src.join("a.txt"), b"a2").unwrap();
    run.wait_cycle("segundo backup");
    let second = last_committed(&run.notices).unwrap();
    assert_ne!(first, second);

    // Coleta em andamento: o repositório fica aberto (com o lock) enquanto
    // a pasta muda.
    let cat = catalog(env.base());
    let mut o = panda_engine::open_repository(&cat, &env.repo()).unwrap();
    let now = time::OffsetDateTime::now_utc();
    panda_engine::retention::forget(&cat, &o.repo, &first, false, now).unwrap();
    let commits_before = run.count(|n| matches!(n, Notice::Committed { .. }));
    std::fs::write(src.join("b.txt"), b"durante a coleta").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let gc = panda_engine::retention::collect_garbage(&cat, &mut o, now + time::Duration::days(8))
        .unwrap();
    assert_eq!(gc.run.removed_snapshots, vec![first.clone()]);
    assert_eq!(
        run.count(|n| matches!(n, Notice::Committed { .. })),
        commits_before,
        "o monitor gravou com o repositório ocupado"
    );
    assert_eq!(run.count(|n| matches!(n, Notice::Error { .. })), 0);
    drop(o);

    run.wait("backup depois da coleta", |ns| {
        ns.iter()
            .filter(|n| matches!(n, Notice::Committed { .. }))
            .count()
            > commits_before
    });
    let third = last_committed(&run.notices).unwrap();
    run.stop();
    assert_eq!(
        restored(env.base(), &third, &env.base().join("r")),
        contents(&src)
    );
    let f = catalog(env.base()).monitored_folder(&id).unwrap().unwrap();
    assert_eq!(f.last_snapshot_id.as_deref(), Some(third.as_str()));
}
