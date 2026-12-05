//! Monitor com cópia de sombra (VSS, Fase 8). No modo automático, a cópia
//! só é criada na nova tentativa de itens em uso.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_engine::VssMode;
use panda_fs_windows::vss::is_elevated;
use panda_monitor::Notice;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

fn lock(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

fn vss_notices(run: &Running) -> Vec<(bool, Option<String>)> {
    run.notices
        .lock()
        .unwrap()
        .iter()
        .filter_map(|n| match n {
            Notice::Vss { used, detail, .. } => Some((*used, detail.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn auto_uses_the_shadow_copy_only_to_retry_files_in_use() {
    let _serial = panda_fs_windows::vss::test_support::serial();
    let env = Env::new();
    let src = env.src();
    std::fs::write(src.join("planilha.xlsx"), b"versao 1").unwrap();
    std::fs::write(src.join("leia.txt"), b"leia").unwrap();
    env.add(&src);
    let held = lock(&src.join("planilha.xlsx"));
    let mut opts = fast_options();
    opts.vss = VssMode::Auto;
    let run = Running::start(env.base(), opts);
    // 1º ciclo: sem nova tentativa pendente, sem cópia de sombra.
    run.wait("primeiro ciclo", |n| n.iter().any(is_cycle));
    run.wait("nova tentativa agendada", |n| {
        n.iter().any(|x| matches!(x, Notice::RetryScheduled { .. }))
    });
    assert!(
        vss_notices(&run).is_empty(),
        "o primeiro ciclo não devia pedir cópia de sombra"
    );
    // A nova tentativa pede a cópia de sombra.
    run.wait("nova tentativa com VSS", |n| {
        n.iter().any(|x| matches!(x, Notice::Vss { .. }))
    });
    let (used, detail) = vss_notices(&run)[0].clone();
    if !is_elevated() {
        assert!(
            std::env::var_os("PANDA_REQUIRE_ADMIN_TESTS").is_none(),
            "exige administrador e PANDA_REQUIRE_ADMIN_TESTS está definida"
        );
        assert!(!used);
        assert!(detail.unwrap().contains("administrador"));
        eprintln!("sem administrador: só o caminho sem VSS foi conferido");
        drop(held);
        return;
    }
    assert!(used, "{detail:?}");
    // Com a cópia, o arquivo travado entrou: snapshot sem item em uso.
    run.wait("snapshot completo pela cópia de sombra", |n| {
        n.iter().any(|x| {
            matches!(
                x,
                Notice::Committed {
                    kept_previous: 0,
                    skipped: 0,
                    ..
                }
            )
        })
    });
    let snap = last_committed(&run.notices).unwrap();
    run.stop();
    drop(held);
    let r = restored(env.base(), &snap, &env.base().join("r"));
    assert_eq!(
        r[Path::new("planilha.xlsx")].as_deref(),
        Some(&b"versao 1"[..])
    );
    assert_eq!(r[Path::new("leia.txt")].as_deref(), Some(&b"leia"[..]));
}
