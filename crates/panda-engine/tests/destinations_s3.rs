//! Fase 9c: destino S3 contra um servidor S3 de verdade (SeaweedFS).
//! Cadastro com prova das gravações condicionais, envio, retomada,
//! segredo, cópia corrompida, download e restauração (inclusive com o
//! original perdido), processo morto no meio do envio.
//!
//! Precisa de `PANDA_S3_TEST_{ENDPOINT,REGION,BUCKET,ACCESS_KEY,
//! SECRET_FILE}` (ver `scripts/s3-teste/`); sem elas os testes avisam e
//! passam, exceto com `PANDA_REQUIRE_S3_TESTS=1` (CI). `PANDA_S3_NOCOND_*`
//! (servidor que ignora as condições) liga o teste de recusa no cadastro.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_catalog::SendResult;
use panda_engine::destination::{
    DestAccess, SendOptions, add_s3_destination, download_copy, needs_secret, open_copy_with, send,
    send_with, verify_copy_with,
};
use panda_engine::*;
use panda_repository::{Credentials, KdfParams};
use panda_restore::RestoreRequest;
use panda_storage::{Addressing, Key, PutFault, S3Auth, S3Provider, S3Target, StorageProvider};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const PW: &str = "senha-do-repositorio-s3";

fn creds() -> Credentials {
    Credentials::password(PW)
}

struct Server {
    endpoint: String,
    region: String,
    bucket: String,
    access: String,
    secret: String,
}

fn load(prefix: &str, required: &str) -> Option<Server> {
    let var = |k: &str| std::env::var(format!("{prefix}_{k}")).ok();
    let (Some(endpoint), Some(region), Some(bucket), Some(access), Some(sf)) = (
        var("ENDPOINT"),
        var("REGION"),
        var("BUCKET"),
        var("ACCESS_KEY"),
        var("SECRET_FILE"),
    ) else {
        assert!(
            std::env::var(required).as_deref() != Ok("1"),
            "{required}=1 mas {prefix}_* não foi configurado"
        );
        eprintln!("AVISO: {prefix}_* não configurado; teste pulado");
        return None;
    };
    Some(Server {
        endpoint: endpoint.trim_end_matches('/').to_owned(),
        region,
        bucket,
        access,
        secret: std::fs::read_to_string(sf).unwrap().trim().to_owned(),
    })
}

fn server() -> Option<Server> {
    load("PANDA_S3_TEST", "PANDA_REQUIRE_S3_TESTS")
}

impl Server {
    fn target_at(&self, endpoint: &str, prefix: &str) -> S3Target {
        S3Target::parse(
            &format!("{endpoint}/{}/{prefix}", self.bucket),
            &self.region,
            Some(Addressing::Path),
        )
        .unwrap()
    }

    fn fresh(&self) -> S3Target {
        self.target_at(
            &self.endpoint,
            &format!("e-{}", uuid::Uuid::new_v4().simple()),
        )
    }

    fn auth(&self) -> S3Auth {
        S3Auth {
            access_key: self.access.clone(),
            secret: Zeroizing::new(self.secret.clone()),
        }
    }

    fn access(&self) -> DestAccess {
        DestAccess {
            secret: Some(Zeroizing::new(self.secret.clone())),
        }
    }

    fn opts(&self) -> SendOptions {
        SendOptions {
            access: self.access(),
            ..Default::default()
        }
    }

    /// Conexão direta (para mexer na cópia como um invasor ou um disco
    /// com defeito faria).
    fn raw(&self, t: &S3Target) -> S3Provider {
        S3Provider::connect(t.clone(), self.auth(), "tmp").unwrap()
    }
}

/// Repositório cifrado com dois snapshots de uma pasta.
fn env_with_snapshots() -> (Env, Vec<String>) {
    let env = Env::new();
    let cat = env.catalog();
    init_repository_encrypted(&cat, &env.repo_path(), APP, PW.as_bytes(), KdfParams::FLOOR)
        .unwrap();
    let src = env.base().join("origem");
    std::fs::write(src.join("a.txt"), b"versao 1").unwrap();
    std::fs::write(src.join("b.bin"), vec![7u8; 700_000]).unwrap();
    std::fs::create_dir(src.join("sub")).unwrap();
    std::fs::write(src.join("sub").join("c.txt"), b"dentro").unwrap();
    let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    let s1 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    std::fs::write(src.join("a.txt"), b"versao 2, maior").unwrap();
    let s2 = create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    (env, vec![s1.snapshot_id, s2.snapshot_id])
}

fn restore_from(
    repo: &panda_repository::Repository,
    cat: &panda_catalog::Catalog,
    snap: &str,
    to: &Path,
) {
    restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: snap,
            destination: to,
            selection: None,
        },
    )
    .unwrap();
}

fn files_under(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e.path().strip_prefix(dir).unwrap().display().to_string();
                out.push((rel, std::fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn add(env: &Env, srv: &Server, t: &S3Target) -> panda_catalog::DestinationRecord {
    add_s3_destination(&env.catalog(), &env.repo_path(), t, &srv.auth()).unwrap()
}

/// Um objeto qualquer da cópia no servidor (caminho relativo).
fn some_object(raw: &S3Provider) -> String {
    let sub = raw.list_dirs(&Key::new("objects").unwrap()).unwrap()[0].clone();
    let dir = Key::new(&format!("objects/{sub}")).unwrap();
    let name = raw.list(&dir).unwrap()[0].name.clone();
    format!("objects/{sub}/{name}")
}

#[test]
fn an_s3_copy_is_sent_verified_downloaded_and_restored_identically() {
    let Some(srv) = server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    assert_eq!((d.kind.as_str(), d.medium.as_str()), ("s3", "network"));
    assert_eq!(d.location, t.location());
    let det = cat.s3_details(&d.id).unwrap().unwrap();
    assert_eq!(det.endpoint, srv.endpoint);
    assert_eq!(det.bucket, srv.bucket);
    assert_eq!(det.prefix, t.prefix);
    assert_eq!(det.access_key_id, srv.access);
    assert!(needs_secret(&cat, &d).unwrap());
    // O segredo não fica no catálogo.
    let raw_cat = std::fs::read(env.base().join("catalog").join("catalog.db")).unwrap_or_default();
    assert!(
        !raw_cat
            .windows(srv.secret.len())
            .any(|w| w == srv.secret.as_bytes())
    );

    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!((r.commits_sent, r.snapshots_on_copy), (2, 2));
    assert_eq!(r.medium, "network");
    let again = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!((again.files_sent, again.commits_sent), (0, 0));

    let access = srv.access();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(quick.is_ok() && quick.not_yet_sent.is_empty(), "{quick:?}");
    let e = verify_copy_with(&cat, &d.id, &access, Some(&creds()), None).unwrap_err();
    assert_eq!(e.code(), "destination.download_required");
    let dl = env.base().join("baixada");
    let full = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(full.is_ok(), "{:?}", full.full);
    assert_eq!(full.full.as_ref().unwrap().snapshots.len(), 2);
    let first = full.downloaded.unwrap();
    assert!(first.complete && first.files_downloaded > 5);
    assert_eq!(first.snapshots, 2);

    let (copy, again) = open_copy_with(&cat, &d.id, &access, &creds(), Some(&dl)).unwrap();
    let again = again.unwrap();
    assert_eq!(again.files_downloaded, 0);
    assert_eq!(again.files_already_there, first.files_downloaded);
    let original = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    for (i, s) in snaps.iter().enumerate() {
        let a = env.base().join(format!("da-copia-{i}"));
        let b = env.base().join(format!("do-original-{i}"));
        restore_from(&copy, &cat, s, &a);
        restore_from(&original.repo, &cat, s, &b);
        assert_eq!(files_under(&a), files_under(&b));
    }
    drop(copy);
    let repos = cat.repositories().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(PathBuf::from(&repos[0].location), env.repo_path());

    // Backup novo: só ele vai.
    let mut o = original;
    std::fs::write(env.base().join("origem").join("novo.txt"), b"novo").unwrap();
    create_snapshot_from_folder(&cat, &mut o.repo, &env.base().join("origem"), APP).unwrap();
    drop(o);
    let inc = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!((inc.commits_sent, inc.snapshots_on_copy), (1, 3));
    // A reserva ficou "livre" (regravada, nunca apagada).
    assert_eq!(
        srv.raw(&t)
            .get(&Key::new(panda_repository::LOCK_FILE).unwrap(), 1024)
            .unwrap(),
        b"PANDA BACKUP reserva livre\n"
    );
}

#[test]
fn a_dropped_send_leaves_no_false_snapshot_and_the_next_one_completes() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    let f = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::DisconnectAt(6)),
            ..srv.opts()
        },
    )
    .unwrap_err();
    assert_eq!(f.error.code(), "destination.unavailable", "{}", f.error);
    assert_eq!(f.report.result, SendResult::Partial);
    assert_eq!(f.report.commits_sent, 0);
    let check = verify_copy_with(&cat, &d.id, &srv.access(), None, None).unwrap();
    assert_eq!(check.snapshots_on_copy, 0);
    assert!(!check.not_yet_sent.is_empty());
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    // S3 não usa temporários: nada a limpar.
    assert_eq!(r.temps_cleaned, 0);
    assert_eq!(r.snapshots_on_copy, 2);
}

#[test]
fn an_object_that_fails_the_reread_does_not_pass_as_sent_on_the_next_send() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    // Uma gravação de dados (a 6ª) volta diferente na releitura.
    let first = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::CorruptAt(6)),
            ..srv.opts()
        },
    );
    let (result, commits) = match &first {
        Ok(r) => (r.result, r.commits_sent),
        Err(f) => (f.report.result, f.report.commits_sent),
    };
    assert_ne!(result, SendResult::Ok);
    assert_eq!(commits, 0);
    // O envio seguinte não o dá como "já estava lá": substitui e confere.
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!(r.snapshots_on_copy, 2);
    let dl = env.base().join("baixada");
    let full = verify_copy_with(&cat, &d.id, &srv.access(), Some(&creds()), Some(&dl)).unwrap();
    assert!(full.is_ok(), "{full:?}");
}

#[test]
fn an_unencrypted_repository_never_goes_to_a_bucket() {
    let Some(srv) = server() else { return };
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let t = srv.fresh();
    let e = add_s3_destination(&cat, &env.repo_path(), &t, &srv.auth()).unwrap_err();
    assert_eq!(e.code(), "destination.unencrypted_network");
    assert!(cat.destinations(None).unwrap().is_empty());
    // Nada foi gravado no bucket.
    assert_eq!(srv.raw(&t).list_root().unwrap(), (vec![], vec![]));
}

#[test]
fn the_secret_is_needed_and_a_wrong_one_is_never_shown() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(f.error.code(), "destination.secret_missing");
    let wrong = SendOptions {
        access: DestAccess {
            secret: Some(Zeroizing::new("segredo-errado-s3".into())),
        },
        ..Default::default()
    };
    let f = send_with(&cat, &d.id, &wrong).unwrap_err();
    assert_eq!(f.error.code(), "destination.auth_failed", "{}", f.error);
    assert!(!f.error.to_string().contains("segredo-errado"));
    assert_eq!(
        send_with(&cat, &d.id, &srv.opts()).unwrap().result,
        SendResult::Ok
    );
}

#[test]
fn a_corrupted_object_in_the_bucket_is_caught_and_never_downloaded_as_good() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    // Um objeto alterado na cópia (mesmo tamanho), por quem tem a chave.
    let raw = srv.raw(&t);
    let rel = some_object(&raw);
    let k = Key::new(&rel).unwrap();
    let mut bytes = raw.get(&k, 64 << 20).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    {
        let _l = raw
            .lock(&Key::new(panda_repository::LOCK_FILE).unwrap())
            .unwrap();
        raw.put_replace(&k, &bytes).unwrap();
    }
    drop(raw);
    let access = srv.access();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(!quick.is_ok());
    assert_eq!(quick.corrupt, vec![rel.clone()]);
    let dl = env.base().join("baixada");
    let rep = download_copy(&cat, &d.id, &access, &dl).unwrap();
    assert!(!rep.complete);
    assert_eq!(rep.snapshots, 0);
    assert!(
        rep.problems
            .iter()
            .any(|p| p.code == "destination.copy_corrupt" && p.file == rel)
    );
    assert!(!dl.join(&rel).exists());
    let e = open_copy_with(&cat, &d.id, &access, &creds(), Some(&dl)).unwrap_err();
    assert_eq!(e.code(), "destination.download_incomplete");
    // O próximo envio não "conserta" sobrescrevendo; a conferência
    // continua acusando.
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    let still = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert_eq!(still.corrupt, vec![rel]);
}

#[test]
fn the_same_bucket_folder_cannot_be_registered_twice_even_by_another_name() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let t = srv.fresh();
    add(&env, &srv, &t);
    let e = add_s3_destination(&env.catalog(), &env.repo_path(), &t, &srv.auth()).unwrap_err();
    assert_eq!(e.code(), "destination.already_registered", "{e}");
    if let Some(rest) = srv.endpoint.strip_prefix("http://127.0.0.1:") {
        // Mesmo servidor, pelo outro nome: a marca no bucket denuncia.
        let other = srv.target_at(&format!("http://localhost:{rest}"), &t.prefix);
        let e =
            add_s3_destination(&env.catalog(), &env.repo_path(), &other, &srv.auth()).unwrap_err();
        assert_eq!(e.code(), "destination.already_registered", "{e}");
    }
    assert_eq!(env.catalog().destinations(None).unwrap().len(), 1);
}

#[test]
fn a_folder_with_other_things_or_a_missing_bucket_is_refused() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let t = srv.fresh();
    srv.raw(&t)
        .put_new(&Key::new("planilha.xlsx").unwrap(), b"de outra pessoa")
        .unwrap();
    let e = add_s3_destination(&env.catalog(), &env.repo_path(), &t, &srv.auth()).unwrap_err();
    assert_eq!(e.code(), "destination.not_empty", "{e}");
    let missing = S3Target::parse(
        &format!(
            "{}/bucket-que-nao-existe-{}",
            srv.endpoint,
            std::process::id()
        ),
        &srv.region,
        Some(Addressing::Path),
    )
    .unwrap();
    let e =
        add_s3_destination(&env.catalog(), &env.repo_path(), &missing, &srv.auth()).unwrap_err();
    assert_eq!(e.code(), "destination.bucket_missing", "{e}");
    assert!(env.catalog().destinations(None).unwrap().is_empty());
}

#[test]
fn a_server_that_ignores_conditions_cannot_be_registered() {
    let Some(srv) = load("PANDA_S3_NOCOND", "PANDA_REQUIRE_S3_EXTRA_TESTS") else {
        return;
    };
    let (env, _) = env_with_snapshots();
    let e = add_s3_destination(&env.catalog(), &env.repo_path(), &srv.fresh(), &srv.auth())
        .unwrap_err();
    assert_eq!(e.code(), "destination.server_unsupported", "{e}");
    assert!(env.catalog().destinations(None).unwrap().is_empty());
}

#[test]
fn the_copy_is_restored_even_after_the_original_is_lost() {
    let Some(srv) = server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    let lost = env.base().join("repo-perdido");
    std::fs::rename(env.repo_path(), &lost).unwrap();
    let dl = env.base().join("resgate");
    let (copy, rep) = open_copy_with(&cat, &d.id, &srv.access(), &creds(), Some(&dl)).unwrap();
    assert!(rep.unwrap().complete);
    let to = env.base().join("restaurado");
    restore_from(&copy, &cat, &snaps[1], &to);
    assert_eq!(
        std::fs::read(to.join("a.txt")).unwrap(),
        b"versao 2, maior".to_vec()
    );
}

/// Processo auxiliar: morre no meio do envio S3 (só age com as variáveis).
#[test]
#[ignore = "executado como processo filho por a_process_killed_mid_send_leaves_no_false_snapshot_nor_a_stuck_reservation"]
fn s3_send_crash_child() {
    let (Ok(base), Ok(n), Ok(id), Some(srv)) = (
        std::env::var("PANDA_SEND_BASE"),
        std::env::var("PANDA_SEND_CRASH_AFTER"),
        std::env::var("PANDA_SEND_DEST"),
        server(),
    ) else {
        return;
    };
    let cat = common::catalog_at(Path::new(&base));
    let _ = send_with(
        &cat,
        &id,
        &SendOptions {
            fault: Some(PutFault::CrashAfter(n.parse().unwrap())),
            ..srv.opts()
        },
    );
    std::process::exit(0);
}

#[test]
fn a_process_killed_mid_send_leaves_no_false_snapshot_nor_a_stuck_reservation() {
    let Some(srv) = server() else { return };
    let exe = std::env::current_exe().unwrap();
    let (env, snaps) = env_with_snapshots();
    let total = {
        let inv = panda_repository::inventory::inventory(&env.repo_path()).unwrap();
        1 + inv.keys.len() + inv.objects.len() + inv.manifests.len() + inv.commits.len()
    };
    for n in [1, total / 2, total - 1] {
        let base = env.base().join(format!("caso-{n}"));
        std::fs::create_dir_all(base.join("catalog")).unwrap();
        let cat = common::catalog_at(&base);
        drop(open_repository_with(&cat, &env.repo_path(), &creds()).unwrap());
        let t = srv.fresh();
        let d = add_s3_destination(&cat, &env.repo_path(), &t, &srv.auth()).unwrap();
        drop(cat);
        let out = std::process::Command::new(&exe)
            .args([
                "s3_send_crash_child",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env("PANDA_SEND_BASE", &base)
            .env("PANDA_SEND_CRASH_AFTER", n.to_string())
            .env("PANDA_SEND_DEST", &d.id)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(panda_repository::CRASH_EXIT_CODE),
            "caso {n}: o filho não caiu\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // A reserva do processo morto ficou no bucket, ocupada.
        let lock = srv
            .raw(&t)
            .get(&Key::new(panda_repository::LOCK_FILE).unwrap(), 1024)
            .unwrap();
        assert_ne!(lock, b"PANDA BACKUP reserva livre\n", "caso {n}");
        let cat = common::catalog_at(&base);
        let quick = verify_copy_with(&cat, &d.id, &srv.access(), None, None).unwrap();
        assert!(quick.corrupt.is_empty(), "caso {n}: {quick:?}");
        if quick.snapshots_on_copy > 0 {
            let dl = base.join(format!("conferir-{n}"));
            let full =
                verify_copy_with(&cat, &d.id, &srv.access(), Some(&creds()), Some(&dl)).unwrap();
            assert!(full.is_ok(), "caso {n}: {full:?}");
        }
        // Retomada na hora (o dono da reserva morreu neste computador).
        let started = std::time::Instant::now();
        let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "caso {n}"
        );
        assert_eq!(r.result, SendResult::Ok, "caso {n}: {:?}", r.problems);
        assert_eq!(r.snapshots_on_copy, 2, "caso {n}");
        if n == total - 1 {
            let dl = base.join("restaurar");
            let (c, _) = open_copy_with(&cat, &d.id, &srv.access(), &creds(), Some(&dl)).unwrap();
            restore_from(&c, &cat, &snaps[0], &base.join("r"));
        }
    }
}
