//! Quedas reais: um processo filho é encerrado na hora (sem destrutores) em
//! cada ponto do protocolo de commit; o processo pai reabre catálogo e
//! repositório e confere que nenhum snapshot falso aparece como concluído.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env, catalog_at, repo_path, source_at};
use panda_catalog::SnapshotStatus;
use panda_engine::*;
use panda_repository::{
    CRASH_EXIT_CODE, Credentials, FaultAction, FaultPlan, FaultPoint, KdfParams, VerifyLevel,
};
use std::path::{Path, PathBuf};
use std::process::Command;

const ENV_POINT: &str = "PANDA_TEST_CRASH_POINT";
const ENV_BASE: &str = "PANDA_TEST_CRASH_BASE";
/// Formato do repositório da rodada (2 = sem senha, 3 = cifrado, 4 =
/// cifrado com pacotes).
const ENV_FORMAT: &str = "PANDA_TEST_CRASH_FORMAT";
const PW: &str = "senha-das-quedas-123";

fn creds(format: u16) -> Credentials {
    if format >= 3 {
        Credentials::password(PW)
    } else {
        Credentials::None
    }
}
/// O filho sai com este código se a falha não aconteceu.
const NO_CRASH_EXIT: i32 = 3;

fn sources(base: &Path) -> Vec<PathBuf> {
    // Dois arquivos: as falhas em objetos acontecem no 2º, com o 1º já
    // publicado.
    vec![
        source_at(base, "a.bin", &[1u8; 1000]),
        source_at(base, "b.bin", &[2u8; 2000]),
    ]
}

/// Processo filho. Ignorado numa execução normal; o teste pai o executa.
#[test]
#[ignore = "executado como processo filho por crash_at_every_point_is_recovered"]
fn crash_child() {
    let (Ok(point), Ok(base)) = (std::env::var(ENV_POINT), std::env::var(ENV_BASE)) else {
        return;
    };
    let point = FaultPoint::from_name(&point).unwrap();
    let base = PathBuf::from(base);
    let cat = catalog_at(&base);
    let format: u16 = std::env::var(ENV_FORMAT).unwrap().parse().unwrap();
    let mut o = open_repository_with(&cat, &repo_path(&base), &creds(format)).unwrap();
    let skip = u32::from(matches!(
        point,
        FaultPoint::ObjectTempWritten
            | FaultPoint::ObjectBeforePublish
            | FaultPoint::ObjectPublished
    ));
    o.repo.set_fault_plan(Some(FaultPlan {
        point,
        skip,
        action: FaultAction::Crash,
    }));
    let files = sources(&base);
    let _ = create_snapshot_from_files(&cat, &mut o.repo, &files, APP);
    std::process::exit(NO_CRASH_EXIT);
}

#[test]
fn crash_at_every_point_is_recovered() {
    let exe = std::env::current_exe().unwrap();
    // Fase 7: todos os pontos no formato 2 e no formato 3 (cifrado);
    // Fase 14b: os do formato 4 (pacotes e índice no lugar dos objetos).
    for (format, point) in [2u16, 3]
        .into_iter()
        .flat_map(|f| FaultPoint::ALL.into_iter().map(move |p| (f, p)))
        .chain(FaultPoint::ALL_PACKED.into_iter().map(|p| (4u16, p)))
        .chain(FaultPoint::ALL_PACKED.into_iter().map(|p| (5u16, p)))
    {
        let env = Env::new();
        let baseline = {
            let cat = env.catalog();
            if format >= 3 {
                init_repository_encrypted_format(
                    &cat,
                    &env.repo_path(),
                    APP,
                    PW.as_bytes(),
                    KdfParams::FLOOR,
                    format,
                )
                .unwrap();
            } else {
                init_repository(&cat, &env.repo_path(), APP).unwrap();
            }
            let mut o = open_repository_with(&cat, &env.repo_path(), &creds(format)).unwrap();
            let f = env.source("base.txt", b"base");
            create_snapshot_from_files(&cat, &mut o.repo, &[f], APP)
                .unwrap()
                .snapshot_id
        };

        let out = Command::new(&exe)
            .args(["crash_child", "--exact", "--ignored", "--test-threads=1"])
            .env(ENV_POINT, point.name())
            .env(ENV_BASE, env.base())
            .env(ENV_FORMAT, format.to_string())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(CRASH_EXIT_CODE),
            "{format}/{point:?}: filho não caiu no ponto esperado\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        // "Reinício": reabre tudo.
        let cat = env.catalog();
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds(format)).unwrap();
        assert_eq!(o.repo.format_version(), format);
        let list = list_snapshots(&cat, &o.repo).unwrap();
        assert_eq!(list.len(), 2, "{point:?}: {list:?}");
        let base_rec = list.iter().find(|s| s.id == baseline).unwrap();
        assert_eq!(base_rec.status, SnapshotStatus::Committed, "{point:?}");
        let crashed = list.iter().find(|s| s.id != baseline).unwrap();
        if point.is_after_commit() {
            assert_eq!(crashed.status, SnapshotStatus::Committed, "{point:?}");
            assert_eq!(crashed.entry_count, Some(2), "{point:?}");
        } else {
            assert_eq!(crashed.status, SnapshotStatus::Failed, "{point:?}");
            assert!(
                !env.repo_path().join("commits").join(&crashed.id).exists(),
                "{point:?}: registro de commit falso"
            );
        }
        if point != FaultPoint::JournalCleared {
            assert!(!o.recovery.is_empty(), "{point:?}: nada a recuperar?");
        }
        let v = o.repo.verify(VerifyLevel::Full).unwrap();
        assert!(v.is_ok(), "{point:?}: {v:?}");
        if format >= 3 {
            // Nenhum nonce repetido, nem depois da queda.
            assert!(v.nonces_checked > 0, "{point:?}");
            let audit = o.repo.nonce_audit().unwrap();
            assert!(audit.duplicates.is_empty(), "{point:?}: {audit:?}");
        }
        assert_eq!(v.temp_files, 0, "{point:?}");
        assert_eq!(v.pending_journal_entries, 0, "{point:?}");
        // Índice de versões (Fase 5): a queda depois do commit acontece
        // antes de indexar; a abertura completa o índice.
        assert_eq!(
            o.history.indexed,
            u32::from(point.is_after_commit()),
            "{point:?}"
        );
        let hs = cat.history_snapshots(o.repo.id()).unwrap();
        assert_eq!(hs.len(), 1 + usize::from(point.is_after_commit()));
        assert!(
            hs.iter().all(|h| h.state.as_deref() == Some("indexed")),
            "{point:?}: {hs:?}"
        );

        // Fase 6: índice de pedaços completado na abertura; a coleta
        // simulada lista o que o snapshot interrompido gravou e nunca o que
        // um snapshot concluído usa.
        assert_eq!(
            o.chunks.indexed,
            u32::from(point.is_after_commit()),
            "{point:?}"
        );
        let plan = o.repo.gc_simulate().unwrap();
        assert!(plan.blocked.is_empty(), "{point:?}: {plan:?}");
        let mut used = std::collections::HashSet::new();
        for s in &list {
            if let Ok((_, m)) = o.repo.read_snapshot(&s.id) {
                for e in &m.entries {
                    used.extend(e.segments.iter().map(|g| g.object_id.clone()));
                }
            }
        }
        assert!(
            plan.orphan_objects.iter().all(|x| !used.contains(&x.id)),
            "{point:?}: lista um objeto em uso"
        );
        // Formato 4: a coleta lista pacotes (ver gc.rs), não pedaços; antes
        // de o pacote ser publicado não sobra nada.
        if format < 4 {
            assert_eq!(plan.orphan_objects.len() as u64, v.orphan_objects);
        }
        let nothing_published = matches!(
            point,
            FaultPoint::JournalWritten
                | FaultPoint::PackTempWritten
                | FaultPoint::PackBeforePublish
        );
        if !point.is_after_commit() && !nothing_published {
            assert!(
                !plan.orphan_objects.is_empty(),
                "{point:?}: objetos do snapshot interrompido não listados"
            );
        }

        // E o sistema segue funcionando.
        let f = env.source("depois.txt", b"depois");
        create_snapshot_from_files(&cat, &mut o.repo, &[f], APP).unwrap();
        assert!(
            o.repo.verify(VerifyLevel::Full).unwrap().is_ok(),
            "{point:?}"
        );
    }
}
