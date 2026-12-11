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
            as_of: None,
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
            permissions: false,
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
            as_of: None,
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

// ---------------------------------------------------------------- Fase 11b

/// Bucket com versionamento e Object Lock (COMPLIANCE, 1 dia; criado pelo
/// script de teste como o dono do bucket faria).
fn lock_server() -> Option<Server> {
    let mut s = server()?;
    match std::env::var("PANDA_S3_LOCK_BUCKET") {
        Ok(b) => {
            s.bucket = b;
            Some(s)
        }
        Err(_) => {
            assert!(
                std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"),
                "PANDA_REQUIRE_S3_TESTS=1 mas PANDA_S3_LOCK_BUCKET não foi configurado"
            );
            None
        }
    }
}

fn add_locked(env: &Env, srv: &Server, t: &S3Target) -> panda_catalog::DestinationRecord {
    panda_engine::destination::add_s3_destination_with(
        &env.catalog(),
        &env.repo_path(),
        t,
        &srv.auth(),
        Some(1),
    )
    .unwrap()
}

/// Aceite da Fase 11b: com a credencial do próprio app (a que fica no
/// computador atacado), o invasor grava lixo por cima de tudo e "apaga" os
/// commits; o repositório local se perde. A cópia lida como era antes do
/// ataque restaura tudo igual.
#[test]
fn an_attack_with_the_app_credential_is_undone_by_reading_the_copy_as_it_was() {
    let Some(srv) = lock_server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add_locked(&env, &srv, &t);
    let lock = cat.destination_lock(&d.id).unwrap().unwrap();
    assert_eq!((lock.min_days, lock.mode.as_str()), (1, "COMPLIANCE"));
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    // Primeiro envio: trava de tudo estendida (1,5 × o prazo).
    assert!(r.locks_extended > 0);
    let until = time::OffsetDateTime::parse(
        r.lock_until.as_deref().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    assert!(until > time::OffsetDateTime::now_utc() + time::Duration::hours(35));
    // Segundo envio: nada novo e trava longe de vencer, nada estendido; a
    // data garantida continua a mesma.
    let first_until = r.lock_until.clone();
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!((r.result, r.locks_extended), (SendResult::Ok, 0));
    assert_eq!(r.lock_until, first_until);
    assert_eq!(
        cat.destination_lock(&d.id).unwrap().unwrap().renewed_until,
        first_until
    );

    std::thread::sleep(std::time::Duration::from_millis(1100));
    let raw = srv.raw(&t);
    let held = raw.lock(&Key::new("repo.lock").unwrap()).unwrap();
    let names: Vec<String> = raw
        .list_versions()
        .unwrap()
        .into_iter()
        .filter(|v| v.is_latest && !v.delete_marker && !v.name.starts_with("tmp/"))
        .map(|v| v.name)
        .filter(|n| n != "repo.lock")
        .collect();
    assert!(names.iter().any(|n| n.starts_with("commits/")));
    for n in &names {
        let k = Key::new(n).unwrap();
        if n.starts_with("commits/") {
            assert_eq!(raw.raw_delete(&k, None).unwrap(), 204, "{n}");
        } else {
            assert_eq!(raw.raw_put(&k, b"CIFRADO PELO ATAQUE").unwrap(), 200, "{n}");
        }
    }
    // Apagar as versões é recusado (trava).
    for v in raw.list_versions().unwrap() {
        if !v.delete_marker && !v.name.starts_with("tmp/") && v.name != "repo.lock" {
            let st = raw
                .raw_delete(&Key::new(&v.name).unwrap(), Some(&v.version_id))
                .unwrap();
            assert!(!(200..300).contains(&st), "{} apagada", v.name);
        }
    }
    drop(held);

    // A linha do tempo mostra o ataque e sugere a data de antes dele.
    let h = panda_engine::destination::copy_history(&cat, &d.id, &srv.access()).unwrap();
    // Fatias de chave trocadas por outro programa contam como ataque.
    assert_eq!(h.minutes.iter().map(|m| m.keys_changed).sum::<u64>(), 0);
    let changed: u64 = h.minutes.iter().map(|m| m.replaced).sum();
    assert!(changed >= names.len() as u64 - 2, "{h:?}");
    assert!(h.minutes.iter().map(|m| m.deleted).sum::<u64>() >= 2);
    let as_of = time::OffsetDateTime::parse(
        h.suggested_as_of.as_deref().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();

    // A conferência sem chave acusa a cópia atual.
    let check = verify_copy_with(&cat, &d.id, &srv.access(), None, None);
    assert!(check.as_ref().map_or(true, |c| !c.is_ok()));

    // O original se perde.
    std::fs::rename(env.repo_path(), env.base().join("repo-perdido")).unwrap();
    // Como está agora: nada restaurável.
    let now_dir = env.base().join("baixado-agora");
    let e = open_copy_with(&cat, &d.id, &srv.access(), &creds(), Some(&now_dir));
    assert!(e.is_err());
    // Como era antes do ataque: tudo volta.
    let before = DestAccess {
        as_of: Some(as_of),
        ..srv.access()
    };
    let lease_versions = |raw: &S3Provider| {
        raw.list_versions()
            .unwrap()
            .iter()
            .filter(|v| v.name == "repo.lock")
            .count()
    };
    let leases = lease_versions(&raw);
    let dl = env.base().join("resgate");
    let (copy, rep) = open_copy_with(&cat, &d.id, &before, &creds(), Some(&dl)).unwrap();
    // Ler o passado não grava nada no bucket (nem a reserva).
    assert_eq!(lease_versions(&raw), leases);
    let rep = rep.unwrap();
    assert!(
        rep.complete && rep.incomplete_snapshots.is_empty(),
        "{rep:?}"
    );
    for s in &snaps {
        let to = env.base().join(format!("restaurado-{s}"));
        restore_from(&copy, &cat, s, &to);
    }
    let to = env.base().join(format!("restaurado-{}", snaps[1]));
    assert_eq!(files_under(&to), files_under(&env.base().join("origem")));
    // A vista no passado é só leitura.
    let e = send_with(
        &cat,
        &d.id,
        &SendOptions {
            access: before,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(e.error.code(), "destination.as_of_read_only");
}

#[test]
fn a_bucket_without_lock_cannot_be_an_immutable_destination() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let e = panda_engine::destination::add_s3_destination_with(
        &cat,
        &env.repo_path(),
        &srv.fresh(),
        &srv.auth(),
        Some(1),
    )
    .unwrap_err();
    assert_eq!(e.code(), "destination.not_immutable");
    assert!(cat.destinations(None).unwrap().is_empty());
}

#[test]
fn an_immutable_destination_needs_an_empty_folder() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert!(cat.remove_destination(&d.id).unwrap());
    let e = panda_engine::destination::add_s3_destination_with(
        &cat,
        &env.repo_path(),
        &t,
        &srv.auth(),
        Some(1),
    )
    .unwrap_err();
    assert_eq!(e.code(), "destination.lock_needs_empty");
}

#[test]
fn the_lock_of_old_blocks_is_extended_before_it_gets_short() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add_locked(&env, &srv, &t);
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    // Como se metade do prazo tivesse passado: a menor trava garantida
    // está a uma hora de vencer.
    let soon = (time::OffsetDateTime::now_utc() + time::Duration::hours(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    cat.set_lock_renewed_until(&d.id, &soon).unwrap();
    // Um arquivo fora das pastas da cópia (plantado): não é estendido.
    let raw = srv.raw(&t);
    let planted = Key::new("plantado.txt").unwrap();
    assert_eq!(raw.raw_put(&planted, b"x").unwrap(), 200);
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert!(r.locks_extended > 0);
    let pv = raw
        .list_versions()
        .unwrap()
        .into_iter()
        .find(|v| v.name == "plantado.txt")
        .unwrap();
    {
        let _held = raw.lock(&Key::new("repo.lock").unwrap()).unwrap();
        // Ainda com a trava padrão (1 dia): estender a 30 h muda algo.
        assert!(
            raw.ensure_retention(
                &pv.name,
                &pv.version_id,
                "COMPLIANCE",
                time::OffsetDateTime::now_utc() + time::Duration::hours(30),
            )
            .unwrap()
        );
    }
    // E a trava de cada versão da cópia foi mesmo estendida no servidor.
    let v = raw
        .list_versions()
        .unwrap()
        .into_iter()
        .find(|v| v.name.starts_with("objects/"))
        .unwrap();
    let h = raw.ensure_retention(
        &v.name,
        &v.version_id,
        "COMPLIANCE",
        time::OffsetDateTime::now_utc() + time::Duration::hours(30),
    );
    // Já vai além de 30 h: nada a estender (o servidor não encurta).
    assert!(!h.unwrap());
}

/// O bucket deixou de travar (ex.: dono trocou a regra, ou outro bucket
/// atrás do mesmo endereço): o envio para no primeiro arquivo sem trava e
/// nenhum snapshot é publicado na cópia.
#[test]
fn a_send_to_a_bucket_that_stopped_locking_stops_and_publishes_nothing() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    cat.set_destination_lock(
        &d.id,
        &panda_catalog::DestinationLock {
            min_days: 1,
            mode: "COMPLIANCE".into(),
            credential_can_delete: false,
            proven_at: "2026-12-07T00:00:00Z".into(),
            renewed_until: None,
        },
    )
    .unwrap();
    let f = send_with(&cat, &d.id, &srv.opts()).unwrap_err();
    assert_eq!(f.error.code(), "destination.not_immutable");
    assert_eq!(f.report.commits_sent, 0);
    let raw = srv.raw(&t);
    assert!(raw.list(&Key::new("commits").unwrap()).unwrap().is_empty());
}

/// Ler numa data só existe em S3.
#[test]
fn reading_as_of_a_date_is_refused_for_a_folder_destination() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let dir = env.base().join("copia");
    let d = panda_engine::destination::add_destination(&cat, &env.repo_path(), &dir).unwrap();
    let access = DestAccess {
        as_of: Some(time::OffsetDateTime::now_utc()),
        ..Default::default()
    };
    let e = download_copy(&cat, &d.id, &access, &env.base().join("baixada")).unwrap_err();
    assert_eq!(e.code(), "destination.as_of_unsupported");
}

/// A permissão de estender a trava foi tirada da chave depois do cadastro:
/// o envio grava, mas falha alto (código próprio) em vez de deixar os
/// blocos antigos perderem a proteção em silêncio.
#[test]
fn a_key_that_lost_the_right_to_extend_the_lock_fails_loudly() {
    let Some(mut srv) = lock_server() else { return };
    let (Ok(key), Ok(sf)) = (
        std::env::var("PANDA_S3_NOEXTEND_ACCESS_KEY"),
        std::env::var("PANDA_S3_NOEXTEND_SECRET_FILE"),
    ) else {
        assert!(std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"));
        return;
    };
    srv.access = key;
    srv.secret = std::fs::read_to_string(sf).unwrap().trim().to_owned();
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    cat.set_destination_lock(
        &d.id,
        &panda_catalog::DestinationLock {
            min_days: 1,
            mode: "COMPLIANCE".into(),
            credential_can_delete: true,
            proven_at: "2026-12-07T00:00:00Z".into(),
            renewed_until: None,
        },
    )
    .unwrap();
    let f = send_with(&cat, &d.id, &srv.opts()).unwrap_err();
    assert_eq!(f.error.code(), "destination.lock_not_renewed");
    assert!(f.report.files_sent > 0);
    // Nada foi dado como renovado.
    assert_eq!(
        cat.destination_lock(&d.id).unwrap().unwrap().renewed_until,
        None
    );
}

/// Arquivos novos vêm com a trava padrão do bucket (N dias), menor que a
/// dos antigos já estendidos (1,5 × N): a data garantida no catálogo
/// desce para a deles, e a próxima extensão chega antes de vencerem.
#[test]
fn new_files_lower_the_guaranteed_lock_date() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_locked(&env, &srv, &srv.fresh());
    let rfc = &time::format_description::well_known::Rfc3339;
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    let first = time::OffsetDateTime::parse(r.lock_until.as_deref().unwrap(), rfc).unwrap();
    let src = env.base().join("origem");
    std::fs::write(src.join("novo.bin"), vec![3u8; 50_000]).unwrap();
    let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    drop(o);
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!((r.result, r.locks_extended), (SendResult::Ok, 0));
    let stored = cat
        .destination_lock(&d.id)
        .unwrap()
        .unwrap()
        .renewed_until
        .unwrap();
    let stored = time::OffsetDateTime::parse(&stored, rfc).unwrap();
    // ~agora + 1 dia (trava padrão), bem abaixo de ~agora + 1,5 dia.
    assert!(
        stored < first - time::Duration::hours(6),
        "{stored} vs {first}"
    );
    assert!(stored > time::OffsetDateTime::now_utc() + time::Duration::hours(22));
}

/// Troca de senha substitui fatias de chave: na linha do tempo isso não é
/// alteração de fora, e a cópia abre com a senha nova.
#[test]
fn a_password_change_is_not_taken_for_an_attack() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_locked(&env, &srv, &srv.fresh());
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    {
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
        o.repo
            .change_password(b"outra-senha-do-repositorio", KdfParams::FLOOR)
            .unwrap();
    }
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!((r.result, r.keys_replaced), (SendResult::Ok, 1));
    let h = panda_engine::destination::copy_history(&cat, &d.id, &srv.access()).unwrap();
    assert!(
        h.minutes.iter().map(|m| m.keys_changed).sum::<u64>() >= 1,
        "{h:?}"
    );
    assert_eq!(
        h.minutes
            .iter()
            .map(|m| m.replaced + m.deleted)
            .sum::<u64>(),
        0
    );
    assert_eq!((h.first_change, h.suggested_as_of), (None, None));
}

#[test]
fn the_minimum_lock_days_are_checked_before_any_request() {
    let (env, _) = env_with_snapshots();
    let t = S3Target::parse("http://127.0.0.1:9/bucket/pasta", "us-east-1", None).unwrap();
    let auth = S3Auth {
        access_key: "chave".into(),
        secret: Zeroizing::new("segredo".into()),
    };
    for days in [0, 36_501] {
        let e = panda_engine::destination::add_s3_destination_with(
            &env.catalog(),
            &env.repo_path(),
            &t,
            &auth,
            Some(days),
        )
        .unwrap_err();
        assert_eq!(e.code(), "destination.lock_days_invalid");
    }
}

/// Envio que cai no meio depois de gravar arquivos novos: a data garantida
/// no catálogo já desceu para a trava deles (não fica prometendo a data da
/// última extensão).
#[test]
fn a_send_dropped_midway_does_not_leave_a_promise_bigger_than_the_lock() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_locked(&env, &srv, &srv.fresh());
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    // Como se a última extensão tivesse sido longa.
    let far = (time::OffsetDateTime::now_utc() + time::Duration::days(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    cat.set_lock_renewed_until(&d.id, &far).unwrap();
    let src = env.base().join("origem");
    for i in 0..5 {
        std::fs::write(src.join(format!("novo{i}.bin")), vec![i as u8 + 40; 40_000]).unwrap();
    }
    let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    drop(o);
    let f = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::DisconnectAt(3)),
            ..srv.opts()
        },
    )
    .unwrap_err();
    assert_eq!(f.error.code(), "destination.unavailable", "{}", f.error);
    assert!(f.report.files_sent > 0);
    let stored = cat
        .destination_lock(&d.id)
        .unwrap()
        .unwrap()
        .renewed_until
        .unwrap();
    let stored =
        time::OffsetDateTime::parse(&stored, &time::format_description::well_known::Rfc3339)
            .unwrap();
    assert!(stored <= time::OffsetDateTime::now_utc() + time::Duration::days(1));
}

/// Destino provado em COMPLIANCE cujo bucket passou a travar em
/// GOVERNANCE (o dono trocou a regra): o envio para.
#[test]
fn a_compliance_destination_refuses_objects_locked_in_governance() {
    let Some(mut srv) = server() else { return };
    let Ok(gov) = std::env::var("PANDA_S3_LOCK_GOV_BUCKET") else {
        assert!(std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"));
        return;
    };
    srv.bucket = gov;
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    cat.set_destination_lock(
        &d.id,
        &panda_catalog::DestinationLock {
            min_days: 1,
            mode: "COMPLIANCE".into(),
            credential_can_delete: false,
            proven_at: "2026-12-07T00:00:00Z".into(),
            renewed_until: Some("2026-12-30T00:00:00Z".into()),
        },
    )
    .unwrap();
    let f = send_with(&cat, &d.id, &srv.opts()).unwrap_err();
    assert_eq!(f.error.code(), "destination.not_immutable");
    assert!(f.error.to_string().contains("GOVERNANCE"), "{}", f.error);
    // A data garantida ficou desconhecida: o próximo envio estende tudo.
    assert_eq!(
        cat.destination_lock(&d.id).unwrap().unwrap().renewed_until,
        None
    );
}

/// Pasta reaproveitada: versões e marcas de exclusão de antes do cadastro
/// (a pasta parece vazia) não aparecem como ataque na linha do tempo.
#[test]
fn versions_from_before_the_registration_are_not_an_attack() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let raw = srv.raw(&t);
    let k = Key::new("objects/ab/antigo").unwrap();
    assert_eq!(raw.raw_put(&k, b"um").unwrap(), 200);
    assert_eq!(raw.raw_put(&k, b"dois").unwrap(), 200);
    assert_eq!(raw.raw_delete(&k, None).unwrap(), 204);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let d = add_locked(&env, &srv, &t);
    send_with(&cat, &d.id, &srv.opts()).unwrap();
    let h = panda_engine::destination::copy_history(&cat, &d.id, &srv.access()).unwrap();
    assert_eq!(h.first_change, None, "{h:?}");
    // Só uma gravação por cima (sem apagar nada): já é alteração de fora.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let obj = some_object(&raw);
    assert_eq!(raw.raw_put(&Key::new(&obj).unwrap(), b"lixo").unwrap(), 200);
    let h = panda_engine::destination::copy_history(&cat, &d.id, &srv.access()).unwrap();
    assert!(h.first_change.is_some(), "{h:?}");
    assert_eq!(h.minutes.iter().map(|m| m.deleted).sum::<u64>(), 0);
}

/// Formato 4 (Fase 14c) no S3: pacotes e índice vão; depois de um
/// reempacotamento no repositório, o envio leva os pacotes novos (a cópia
/// guarda os antigos), a cópia baixada passa na conferência completa e a
/// restauração dela é igual à do original.
#[test]
fn a_format_4_copy_follows_repacking_and_restores_identically() {
    let Some(srv) = server() else { return };
    let (env, snaps) = common::packed::env_with_snapshots(PW);
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!(r.commits_sent, 2);
    assert!(common::packed::forget_and_repack(&env, PW, &snaps[0]) > 0);
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert!(r.files_sent >= 2, "pacote novo e índice novo: {r:?}");
    let access = srv.access();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(quick.is_ok() && quick.not_yet_sent.is_empty(), "{quick:?}");
    let dl = env.base().join("baixada");
    let full = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(full.is_ok(), "{:?} {:?}", full.full, full.downloaded);
    assert!(dl.join("packs").is_dir() && dl.join("index").is_dir());
    let (copy, _) = open_copy_with(&cat, &d.id, &access, &creds(), Some(&dl)).unwrap();
    let original = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
    let a = env.base().join("da-copia");
    let b = env.base().join("do-original");
    restore_from(&copy, &cat, &snaps[1], &a);
    restore_from(&original.repo, &cat, &snaps[1], &b);
    assert_eq!(files_under(&a), files_under(&b));
    // O snapshot esquecido aqui continua na cópia e restaura.
    restore_from(&copy, &cat, &snaps[0], &env.base().join("antigo"));
}

/// Formato 4 num destino imutável: cada pacote e arquivo de índice volta
/// com a trava, e a extensão da trava alcança os pacotes.
#[test]
fn packs_on_an_immutable_destination_are_locked_and_extended() {
    let Some(srv) = lock_server() else { return };
    let (env, _) = common::packed::env_with_snapshots(PW);
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add_locked(&env, &srv, &t);
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    let soon = (time::OffsetDateTime::now_utc() + time::Duration::hours(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    cat.set_lock_renewed_until(&d.id, &soon).unwrap();
    let r = send_with(&cat, &d.id, &srv.opts()).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert!(r.locks_extended > 0);
    let raw = srv.raw(&t);
    let _held = raw.lock(&Key::new("repo.lock").unwrap()).unwrap();
    for prefix in ["packs/", "index/"] {
        let v = raw
            .list_versions()
            .unwrap()
            .into_iter()
            .find(|v| v.name.starts_with(prefix))
            .unwrap_or_else(|| panic!("nenhum arquivo em {prefix}"));
        // Já estendida além de 30 h (o servidor não encurta).
        let more = raw
            .ensure_retention(
                &v.name,
                &v.version_id,
                "COMPLIANCE",
                time::OffsetDateTime::now_utc() + time::Duration::hours(30),
            )
            .unwrap();
        assert!(!more, "{} não teve a trava estendida", v.name);
    }
}
