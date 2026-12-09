//! Fase 10: retenção e coleta de lixo de ponta a ponta. Nenhum pedaço
//! usado por um snapshot que fica é apagado: com prazo, desfazer, queda do
//! processo em cada exclusão, backup e coleta disputando o repositório e
//! envio para cópia no meio de uma coleta.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env, catalog_at, repo_path};
use panda_catalog::{RetentionPolicy, SendResult, SnapshotStatus};
use panda_engine::destination::{SendOptions, add_destination, open_copy, send, send_with};
use panda_engine::retention::{self, KeepRule};
use panda_engine::*;
use panda_repository::{
    CRASH_EXIT_CODE, Credentials, FaultAction, FaultPlan, FaultPoint, KdfParams, Repository,
    VerifyLevel,
};
use panda_restore::RestoreRequest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use time::{Duration, OffsetDateTime};

const PW: &str = "senha-da-retencao-123";

fn creds() -> Credentials {
    Credentials::password(PW)
}

fn noise(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed)
        .finalize_xof()
        .fill(&mut out);
    out
}

type Files = BTreeMap<String, Vec<u8>>;

fn files_under(dir: &Path) -> Files {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e.path().strip_prefix(dir).unwrap().display().to_string();
                out.insert(rel, std::fs::read(e.path()).unwrap());
            }
        }
    }
    out
}

fn restore_to(cat: &panda_catalog::Catalog, repo: &Repository, snap: &str, to: &Path) -> Files {
    restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: snap,
            destination: to,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    files_under(to)
}

/// Pasta com um arquivo grande que não muda (pedaços divididos por todos)
/// e um que muda a cada backup.
fn write_state(src: &Path, i: usize) {
    std::fs::write(src.join("grande.bin"), noise(b"grande", 1_500_000)).unwrap();
    std::fs::write(
        src.join("muda.bin"),
        noise(format!("muda {i}").as_bytes(), 300_000),
    )
    .unwrap();
    std::fs::write(src.join("texto.txt"), format!("versão {i}")).unwrap();
}

struct Scene {
    env: Env,
    src: PathBuf,
    /// Snapshot → conteúdo da pasta quando foi feito (mais antigo primeiro).
    snaps: Vec<(String, Files)>,
}

fn scene(n: usize, encrypted: bool) -> Scene {
    let env = Env::new();
    let cat = env.catalog();
    if encrypted {
        init_repository_encrypted(&cat, &env.repo_path(), APP, PW.as_bytes(), KdfParams::FLOOR)
            .unwrap();
    } else {
        init_repository(&cat, &env.repo_path(), APP).unwrap();
    }
    let src = env.base().join("origem");
    let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    let mut snaps = Vec::new();
    for i in 0..n {
        write_state(&src, i);
        let s = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
        snaps.push((s.snapshot_id, files_under(&src)));
    }
    Scene { env, src, snaps }
}

fn open(env: &Env, cat: &panda_catalog::Catalog) -> OpenedRepository {
    open_repository_with(cat, &env.repo_path(), &creds()).unwrap()
}

fn later(days: i64) -> OffsetDateTime {
    OffsetDateTime::now_utc() + Duration::days(days)
}

#[test]
fn rules_mark_with_a_deadline_and_the_collection_frees_space_keeping_the_rest_whole() {
    let sc = scene(4, true);
    let cat = sc.env.catalog();
    let o = open(&sc.env, &cat);
    // Sem regras: nada é marcado.
    let e = retention::apply(&cat, &o.repo, later(0)).unwrap_err();
    assert_eq!(e.code(), "retention.no_rules");
    cat.set_retention_policy(
        o.repo.id(),
        &RetentionPolicy {
            keep_last: Some(2),
            ..RetentionPolicy::default()
        },
    )
    .unwrap();

    // Prévia: os dois mais antigos sairiam; nada muda.
    let p = retention::preview(&cat, &o.repo, later(0)).unwrap();
    let old: Vec<String> = sc.snaps[..2].iter().map(|s| s.0.clone()).collect();
    let mut to_mark = p.to_mark.clone();
    to_mark.sort();
    let mut expected = old.clone();
    expected.sort();
    assert_eq!(to_mark, expected);
    assert_eq!(p.effect.snapshots_removed, 2);
    assert_eq!(p.effect.snapshots_remaining, 2);
    // Cada antigo tinha um "muda.bin" só dele (~300 KB cada, cifrado).
    assert!(p.effect.object_bytes > 500_000, "{:?}", p.effect);
    assert!(p.effect.blocked.is_empty());
    let newest = p
        .decisions
        .iter()
        .find(|d| d.snapshot_id == sc.snaps[3].0)
        .unwrap();
    assert!(newest.rules.contains(&KeepRule::Newest) && newest.rules.contains(&KeepRule::Last));
    assert!(cat.pending_removals(o.repo.id()).unwrap().is_empty());

    let m = retention::apply(&cat, &o.repo, later(0)).unwrap();
    assert_eq!(m.marked.len(), 2);
    // Aplicar de novo não marca nada novo.
    assert!(
        retention::apply(&cat, &o.repo, later(0))
            .unwrap()
            .marked
            .is_empty()
    );
    drop(o);

    // Dentro do prazo, a coleta não remove nada: marcados continuam
    // restauráveis.
    let mut o = open(&sc.env, &cat);
    let r = retention::collect_garbage(&cat, &mut o, later(6)).unwrap();
    assert!(r.run.removed_snapshots.is_empty());
    assert_eq!(r.waiting, 2);
    assert!(r.next_eligible_at.is_some());
    let back = restore_to(&cat, &o.repo, &old[0], &sc.env.base().join("r-antes"));
    assert_eq!(back, sc.snaps[0].1);

    // Prazo vencido: saem os dois; o espaço liberado é o previsto.
    let used_before = o.repo.gc_simulate().unwrap().referenced_object_bytes;
    let r = retention::collect_garbage(&cat, &mut o, later(8)).unwrap();
    let mut removed = r.run.removed_snapshots.clone();
    removed.sort();
    assert_eq!(removed, expected);
    assert_eq!(r.run.deleted_object_bytes, p.effect.object_bytes);
    assert_eq!(r.run.deleted_manifests, 2);
    let used_after = o.repo.gc_simulate().unwrap().referenced_object_bytes;
    assert_eq!(used_before - used_after, r.run.deleted_object_bytes);
    assert_eq!(r.waiting, 0);

    // Os que ficam: verificação completa e restauração idênticas.
    let v = o.repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok() && v.orphan_objects == 0, "{v:?}");
    for (i, (id, files)) in sc.snaps.iter().enumerate().skip(2) {
        let back = restore_to(&cat, &o.repo, id, &sc.env.base().join(format!("r{i}")));
        assert_eq!(&back, files);
    }
    // Os que saíram: nem no repositório nem no catálogo.
    for id in &old {
        assert!(o.repo.read_commit(id).is_err());
        assert!(cat.snapshot(id).unwrap().is_none());
    }
    let list = list_snapshots(&cat, &o.repo).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|s| s.status == SnapshotStatus::Committed));
    // Linha do tempo refeita: o arquivo que muda tem 2 versões agora.
    let resolved = history::resolve_source_path(&cat, o.repo.id(), &sc.src.join("muda.bin"))
        .unwrap()
        .unwrap();
    let h = history::file_history(&cat, resolved).unwrap();
    assert_eq!(h.versions().count(), 2);
    // Registro do que saiu.
    let removals = cat.removals(o.repo.id()).unwrap();
    assert_eq!(removals.len(), 2);
    assert!(removals.iter().all(|r| r.removed_at.is_some()));
    drop(o);
    // Reabrir não "descobre" nada nem rebaixa ninguém.
    let o = open(&sc.env, &cat);
    assert_eq!(o.sync.marked_missing, 0);
    assert_eq!(o.sync.discovered, 0);
}

#[test]
fn a_mark_can_be_undone_before_the_deadline() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let mut o = open(&sc.env, &cat);
    let first = &sc.snaps[0].0;
    let m = retention::forget(&cat, &o.repo, first, false, later(0)).unwrap();
    assert_eq!(m.marked, vec![first.clone()]);
    assert_eq!(m.preview.effect.snapshots_removed, 1);
    // De novo: o prazo antigo vale.
    let again = retention::forget(&cat, &o.repo, first, false, later(3)).unwrap();
    assert!(again.marked.is_empty());
    assert_eq!(again.eligible_at, m.eligible_at);
    retention::unforget(&cat, &o.repo, first).unwrap();
    assert_eq!(
        retention::unforget(&cat, &o.repo, first)
            .unwrap_err()
            .code(),
        "retention.not_marked"
    );
    let r = retention::collect_garbage(&cat, &mut o, later(30)).unwrap();
    assert!(r.run.removed_snapshots.is_empty());
    let back = restore_to(&cat, &o.repo, first, &sc.env.base().join("r"));
    assert_eq!(back, sc.snaps[0].1);
}

#[test]
fn the_newest_of_a_folder_needs_an_explicit_request() {
    let sc = scene(2, false);
    let cat = sc.env.catalog();
    let mut o = open(&sc.env, &cat);
    let newest = &sc.snaps[1].0;
    let e = retention::forget(&cat, &o.repo, newest, false, later(0)).unwrap_err();
    assert_eq!(e.code(), "retention.newest_of_folder");
    assert!(cat.pending_removals(o.repo.id()).unwrap().is_empty());
    let e = retention::forget(
        &cat,
        &o.repo,
        "11111111-1111-4111-8111-111111111111",
        false,
        later(0),
    )
    .unwrap_err();
    assert_eq!(e.code(), "retention.unknown_snapshot");
    retention::forget(&cat, &o.repo, newest, true, later(0)).unwrap();
    let r = retention::collect_garbage(&cat, &mut o, later(8)).unwrap();
    assert_eq!(r.run.removed_snapshots, vec![newest.clone()]);
    let back = restore_to(&cat, &o.repo, &sc.snaps[0].0, &sc.env.base().join("r"));
    assert_eq!(back, sc.snaps[0].1);
}

#[test]
fn a_collection_interrupted_before_the_catalog_is_finished_on_the_next_open() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(-8)).unwrap();
    }
    // Só o repositório (o processo "caiu" antes do catálogo).
    {
        let (mut repo, _) = Repository::open(&sc.env.repo_path()).unwrap();
        let run = repo.collect_garbage(std::slice::from_ref(&first)).unwrap();
        assert_eq!(run.removed_snapshots, vec![first.clone()]);
    }
    let o = open(&sc.env, &cat);
    assert_eq!(o.sync.removals_finished, 1);
    assert_eq!(o.sync.marked_missing, 0, "removido, não danificado");
    assert!(cat.snapshot(&first).unwrap().is_none());
    let list = list_snapshots(&cat, &o.repo).unwrap();
    assert!(list.iter().all(|s| s.status == SnapshotStatus::Committed));
    assert_eq!(list.len(), 2);
}

#[test]
fn undoing_a_mark_is_refused_once_the_snapshot_is_gone() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        // Marca vencida (feita "há 8 dias").
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(-8)).unwrap();
    }
    {
        // A coleta apagou o commit e o processo caiu antes do catálogo.
        let (mut repo, _) = Repository::open(&sc.env.repo_path()).unwrap();
        repo.collect_garbage(std::slice::from_ref(&first)).unwrap();
    }
    let o = open(&sc.env, &cat);
    let e = retention::unforget(&cat, &o.repo, &first).unwrap_err();
    assert_eq!(e.code(), "retention.already_removed");
}

#[test]
fn a_marked_snapshot_that_vanishes_before_the_deadline_is_damaged_not_removed() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(0)).unwrap();
    }
    // Sumiço por defeito (não pela coleta), ainda no prazo.
    std::fs::remove_file(sc.env.repo_path().join("commits").join(&first)).unwrap();
    let o = open(&sc.env, &cat);
    assert_eq!(o.sync.removals_finished, 0);
    assert_eq!(o.sync.marked_missing, 1);
    let rec = cat.snapshot(&first).unwrap().unwrap();
    assert_eq!(rec.status, SnapshotStatus::Degraded);
    // E a marca não pode mais ser desfeita como se ele ficasse.
    let e = retention::unforget(&cat, &o.repo, &first).unwrap_err();
    assert_eq!(e.code(), "retention.already_removed");
}

#[test]
fn the_last_intact_snapshot_is_held_back_when_the_newest_becomes_damaged() {
    let sc = scene(2, false);
    let cat = sc.env.catalog();
    let (old, new) = (sc.snaps[0].0.clone(), sc.snaps[1].0.clone());
    {
        let o = open(&sc.env, &cat);
        cat.set_retention_policy(
            o.repo.id(),
            &RetentionPolicy {
                keep_last: Some(1),
                ..RetentionPolicy::default()
            },
        )
        .unwrap();
        assert_eq!(
            retention::apply(&cat, &o.repo, later(0)).unwrap().marked,
            vec![old.clone()]
        );
        // Danificado depois da marca: some um pedaço só do mais novo.
        let mine: Vec<_> = {
            let plan_new = o
                .repo
                .gc_simulate_forgetting(std::slice::from_ref(&new))
                .unwrap();
            plan_new
                .orphan_objects
                .iter()
                .map(|x| x.id.clone())
                .collect()
        };
        let victim = &mine[0];
        let path = sc
            .env
            .repo_path()
            .join("objects")
            .join(&victim[..2])
            .join(victim);
        drop(o);
        std::fs::remove_file(path).unwrap();
    }
    let mut o = open(&sc.env, &cat);
    // A abertura já viu o dano (Fase 11): alerta de repositório aberto.
    assert_eq!(o.sync.newly_damaged, vec![new.clone()]);
    let alert = o.sync.alert_id.clone().unwrap();
    let v = o.repo.verify(VerifyLevel::Quick).unwrap();
    sync_catalog_with(&cat, &o.repo, &v.snapshots, VerifyLevel::Quick).unwrap();
    assert_eq!(
        cat.snapshot(&new).unwrap().unwrap().status,
        SnapshotStatus::Degraded
    );
    // Marca vencida, mas o antigo agora é a última cópia boa: fica.
    let preview = retention::gc_preview(&cat, &o.repo, later(8)).unwrap();
    assert!(preview.due.is_empty());
    assert_eq!(preview.held.len(), 1);
    // Com o alerta aberto, nada é coletado.
    let e = retention::collect_garbage(&cat, &mut o, later(8)).unwrap_err();
    assert_eq!(e.code(), "security.frozen");
    // Decidir com a mesma abertura que achou o dano é recusado (o usuário
    // ainda não viu).
    let e = security::resolve_alert(&cat, &o, &alert, false).unwrap_err();
    assert_eq!(e.code(), "security.alert_changed");
    drop(o);
    let mut o = open(&sc.env, &cat);
    // O usuário confere e diz que já sabia: a proteção da Fase 10 continua.
    security::resolve_alert(&cat, &o, &alert, false).unwrap();
    let r = retention::collect_garbage(&cat, &mut o, later(8)).unwrap();
    assert!(r.run.removed_snapshots.is_empty());
    assert_eq!(r.held[0].snapshot_id, old);
    assert_eq!(r.held[0].rule, KeepRule::NewestIntact);
    let back = restore_to(&cat, &o.repo, &old, &sc.env.base().join("r"));
    assert_eq!(back, sc.snaps[0].1);
    // Esquecer à mão também é recusado.
    let e = retention::forget(&cat, &o.repo, &old, true, later(8)).unwrap_err();
    assert_eq!(e.code(), "retention.last_intact_of_folder");
}

#[test]
fn a_copy_opened_under_another_path_is_never_collected() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(-8)).unwrap();
    }
    // Cópia da pasta inteira (ex.: disco da cópia montado em outra letra).
    let other = sc.env.base().join("outra-letra");
    copy_dir(&sc.env.repo_path(), &other);
    let mut o = open_repository_with(&cat, &other, &creds()).unwrap();
    assert!(o.moved_from.is_some());
    let e = retention::collect_garbage(&cat, &mut o, later(0)).unwrap_err();
    assert_eq!(e.code(), "retention.repository_in_two_places");
    assert!(other.join("commits").join(&first).exists());
    assert!(sc.env.repo_path().join("commits").join(&first).exists());
}

#[test]
fn an_interrupted_collection_records_at_once_what_left() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(-8)).unwrap();
    }
    let mut o = open(&sc.env, &cat);
    o.repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::GcObjectRemoved,
        skip: 0,
        action: FaultAction::Error,
    }));
    let e = retention::collect_garbage(&cat, &mut o, later(0)).unwrap_err();
    assert_eq!(e.code(), "repo.gc_interrupted");
    assert!(!e.to_string().contains("nada foi apagado"), "{e}");
    // O catálogo já sabe que saiu (não vira "danificado" depois).
    assert!(cat.snapshot(&first).unwrap().is_none());
    drop(o);
    let mut o = open(&sc.env, &cat);
    assert_eq!(o.sync.marked_missing, 0);
    retention::collect_garbage(&cat, &mut o, later(0)).unwrap();
    let v = o.repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok() && v.orphan_objects == 0, "{v:?}");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

// ------------------------------------------------- queda em cada exclusão

const ENV_POINT: &str = "PANDA_TEST_GC_POINT";
const ENV_SKIP: &str = "PANDA_TEST_GC_SKIP";
const ENV_BASE: &str = "PANDA_TEST_GC_BASE";
const NO_CRASH_EXIT: i32 = 3;

#[test]
#[ignore = "executado como processo filho por a_crash_at_every_deletion_never_loses_what_stays"]
fn gc_crash_child() {
    let (Ok(point), Ok(skip), Ok(base)) = (
        std::env::var(ENV_POINT),
        std::env::var(ENV_SKIP),
        std::env::var(ENV_BASE),
    ) else {
        return;
    };
    let base = PathBuf::from(base);
    let cat = catalog_at(&base);
    let mut o = open_repository_with(&cat, &repo_path(&base), &creds()).unwrap();
    o.repo.set_fault_plan(Some(FaultPlan {
        point: FaultPoint::from_name(&point).unwrap(),
        skip: skip.parse().unwrap(),
        action: FaultAction::Crash,
    }));
    let _ = retention::collect_garbage(&cat, &mut o, later(30));
    std::process::exit(NO_CRASH_EXIT);
}

#[test]
fn a_crash_at_every_deletion_never_loses_what_stays() {
    let exe = std::env::current_exe().unwrap();
    for point in FaultPoint::GC {
        for skip in [0u32, 1] {
            let sc = scene(4, true);
            let cat = sc.env.catalog();
            {
                let o = open(&sc.env, &cat);
                for (id, _) in &sc.snaps[..2] {
                    retention::forget(&cat, &o.repo, id, false, later(-8)).unwrap();
                }
            }
            drop(cat);
            let out = Command::new(&exe)
                .args(["gc_crash_child", "--exact", "--ignored", "--test-threads=1"])
                .env(ENV_POINT, point.name())
                .env(ENV_SKIP, skip.to_string())
                .env(ENV_BASE, sc.env.base())
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(CRASH_EXIT_CODE),
                "{point:?}/{skip}: filho não caiu\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            // "Reinício": nada que fica foi perdido; a coleta seguinte termina.
            let cat = sc.env.catalog();
            let mut o = open(&sc.env, &cat);
            let v = o.repo.verify(VerifyLevel::Full).unwrap();
            assert!(v.is_ok(), "{point:?}/{skip}: {v:?}");
            let list = list_snapshots(&cat, &o.repo).unwrap();
            assert!(
                list.iter().all(|s| s.status == SnapshotStatus::Committed),
                "{point:?}/{skip}: {list:?}"
            );
            let r = retention::collect_garbage(&cat, &mut o, later(30)).unwrap();
            let gone = r.run.removed_snapshots.len() + r.run.already_absent.len();
            assert!(gone <= 2);
            assert!(cat.pending_removals(o.repo.id()).unwrap().is_empty());
            let v = o.repo.verify(VerifyLevel::Full).unwrap();
            assert!(v.is_ok() && v.orphan_objects == 0, "{v:?}");
            for (i, (id, files)) in sc.snaps.iter().enumerate().skip(2) {
                let back = restore_to(&cat, &o.repo, id, &sc.env.base().join(format!("r{i}")));
                assert_eq!(&back, files, "{point:?}/{skip}");
            }
            assert_eq!(list_snapshots(&cat, &o.repo).unwrap().len(), 2);
        }
    }
}

// ------------------------------------------- backup e coleta ao mesmo tempo

fn open_retrying(base: &Path, cat: &panda_catalog::Catalog) -> OpenedRepository {
    loop {
        match open_repository_with(cat, &repo_path(base), &creds()) {
            Ok(o) => return o,
            Err(e) if e.code() == "repo.busy" => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn backups_and_collections_competing_for_the_repository_never_lose_a_kept_piece() {
    let sc = scene(1, true);
    let base = sc.env.base().to_path_buf();
    let src = sc.src.clone();
    let expected: Mutex<Vec<(String, Files)>> = Mutex::new(sc.snaps.clone());
    let removed: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let cat = catalog_at(&base);
            for i in 1..=10 {
                let mut o = open_retrying(&base, &cat);
                write_state(&src, i);
                let snap = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
                expected
                    .lock()
                    .unwrap()
                    .push((snap.snapshot_id, files_under(&src)));
                drop(o);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        s.spawn(|| {
            let cat = catalog_at(&base);
            let mut rounds = 0;
            while !done.load(std::sync::atomic::Ordering::SeqCst) || rounds < 2 {
                rounds += 1;
                let mut o = open_retrying(&base, &cat);
                // Marca tudo o que não é o mais recente e coleta "depois do
                // prazo".
                for snap in list_snapshots(&cat, &o.repo).unwrap() {
                    let _ = retention::forget(&cat, &o.repo, &snap.id, false, later(0));
                }
                let r = retention::collect_garbage(&cat, &mut o, later(30)).unwrap();
                removed.lock().unwrap().extend(r.run.removed_snapshots);
                drop(o);
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
        });
    });
    let removed = removed.into_inner().unwrap();
    let expected = expected.into_inner().unwrap();
    assert!(!removed.is_empty(), "a coleta nunca removeu nada");
    let cat = sc.env.catalog();
    let o = open(&sc.env, &cat);
    let v = o.repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    let mut kept = 0;
    for (i, (id, files)) in expected.iter().enumerate() {
        if removed.contains(id) {
            assert!(o.repo.read_commit(id).is_err());
            continue;
        }
        kept += 1;
        let back = restore_to(&cat, &o.repo, id, &sc.env.base().join(format!("r{i}")));
        assert_eq!(&back, files, "snapshot {id}");
    }
    assert!(kept >= 1);
    assert_eq!(kept + removed.len(), expected.len());
}

// ------------------------------------------------ envio durante a coleta

static FORGET_DURING_SEND: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn collect_now(repo: &Path) {
    let ids = FORGET_DURING_SEND.lock().unwrap().clone();
    let (mut r, _) = Repository::open(repo).unwrap();
    r.collect_garbage(&ids).unwrap();
}

#[test]
fn a_send_during_a_collection_never_leaves_a_commit_without_its_pieces_in_the_copy() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let first = sc.snaps[0].0.clone();
    {
        let o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(-8)).unwrap();
    }
    let d = add_destination(&cat, &sc.env.repo_path(), &sc.env.base().join("copia")).unwrap();
    *FORGET_DURING_SEND.lock().unwrap() = vec![first.clone()];
    // A coleta roda depois de o envio listar os commits (com o primeiro)
    // e antes de listar objetos e manifests.
    let r = send_with(
        &cat,
        &d.id,
        &SendOptions {
            after_commits_listed: Some(collect_now),
            ..SendOptions::default()
        },
    )
    .unwrap();
    // O commit sumiu entre as listagens: não pôde ser lido e não foi.
    assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
    assert_eq!(r.problems[0].code, "destination.local_unreadable");
    assert!(r.problems[0].file.contains(&first), "{:?}", r.problems);
    // A cópia é íntegra: o primeiro não chegou (sumiu antes), os outros sim.
    let copy = open_copy(&cat, &d.id, &Credentials::None).unwrap();
    let v = copy.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert!(copy.read_commit(&first).is_err());
    for (i, (id, files)) in sc.snaps.iter().enumerate().skip(1) {
        let back = restore_to(&cat, &copy, id, &sc.env.base().join(format!("c{i}")));
        assert_eq!(&back, files);
    }
    drop(copy);
    // O catálogo se acerta na próxima abertura e o envio seguinte é limpo.
    let o = open(&sc.env, &cat);
    assert_eq!(o.sync.removals_finished, 1);
    drop(o);
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
}

#[test]
fn copies_keep_what_the_retention_removed_here_and_say_so() {
    let sc = scene(3, false);
    let cat = sc.env.catalog();
    let d = add_destination(&cat, &sc.env.repo_path(), &sc.env.base().join("copia")).unwrap();
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
    let first = sc.snaps[0].0.clone();
    {
        let mut o = open(&sc.env, &cat);
        retention::forget(&cat, &o.repo, &first, false, later(0)).unwrap();
        retention::collect_garbage(&cat, &mut o, later(8)).unwrap();
    }
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert_eq!(r.snapshots_removed_here, vec![first.clone()]);
    assert!(r.snapshots_only_on_copy.is_empty());
    assert_eq!(r.snapshots_on_copy, 3);
    // Ainda dá para restaurar da cópia o que saiu daqui.
    let copy = open_copy(&cat, &d.id, &Credentials::None).unwrap();
    let back = restore_to(&cat, &copy, &first, &sc.env.base().join("r"));
    assert_eq!(back, sc.snaps[0].1);
}

/// Medição (não roda nos testes normais):
/// `cargo test --release -p panda-engine --test retention measure_collection -- --ignored --nocapture`
/// com `PANDA_MEASURE_DIR` apontando para uma pasta no disco a medir.
#[test]
#[ignore = "medição manual"]
#[allow(clippy::print_stdout)] // o resultado da medição é a saída
fn measure_collection() {
    let Ok(dir) = std::env::var("PANDA_MEASURE_DIR") else {
        return;
    };
    for encrypted in [false, true] {
        let base = tempfile::tempdir_in(&dir).unwrap();
        std::fs::create_dir(base.path().join("catalog")).unwrap();
        let src = base.path().join("origem");
        std::fs::create_dir(&src).unwrap();
        let cat = catalog_at(base.path());
        let repo = repo_path(base.path());
        if encrypted {
            init_repository_encrypted(&cat, &repo, APP, PW.as_bytes(), KdfParams::FLOOR).unwrap();
        } else {
            init_repository(&cat, &repo, APP).unwrap();
        }
        let mut o = open_repository_with(&cat, &repo, &creds()).unwrap();
        // 64 arquivos de 8 MiB (512 MiB); cada backup seguinte troca 8 deles.
        for f in 0..64 {
            std::fs::write(
                src.join(format!("f{f:02}.bin")),
                noise(format!("f{f} r0").as_bytes(), 8 << 20),
            )
            .unwrap();
        }
        let t = std::time::Instant::now();
        create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
        let first = t.elapsed();
        for round in 1..=4 {
            for f in (round * 8)..(round * 8 + 8) {
                std::fs::write(
                    src.join(format!("f{f:02}.bin")),
                    noise(format!("f{f} r{round}").as_bytes(), 8 << 20),
                )
                .unwrap();
            }
            create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
        }
        cat.set_retention_policy(
            o.repo.id(),
            &RetentionPolicy {
                keep_last: Some(2),
                ..RetentionPolicy::default()
            },
        )
        .unwrap();
        let t = std::time::Instant::now();
        let p = retention::preview(&cat, &o.repo, later(0)).unwrap();
        let t_preview = t.elapsed();
        retention::apply(&cat, &o.repo, later(0)).unwrap();
        let t = std::time::Instant::now();
        let r = retention::collect_garbage(&cat, &mut o, later(8)).unwrap();
        let t_gc = t.elapsed();
        let t = std::time::Instant::now();
        let v = o.repo.verify(VerifyLevel::Full).unwrap();
        let t_verify = t.elapsed();
        assert!(v.is_ok() && v.orphan_objects == 0);
        assert_eq!(r.run.deleted_object_bytes, p.effect.object_bytes);
        println!(
            "formato {}: 1º backup 512 MiB {:.1?}; prévia {:.2?} (prevê {} objetos, {} bytes); \
             coleta {:.2?} ({} snapshots, {} objetos, {} bytes, {} manifests; refez histórico e índice); \
             verificação completa depois {:.1?}",
            if encrypted { 3 } else { 2 },
            first,
            t_preview,
            p.effect.objects,
            p.effect.object_bytes,
            t_gc,
            r.run.removed_snapshots.len(),
            r.run.deleted_objects,
            r.run.deleted_object_bytes,
            r.run.deleted_manifests,
            t_verify
        );
    }
}
