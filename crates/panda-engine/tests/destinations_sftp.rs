//! Fase 9b: destino SFTP contra um servidor OpenSSH de verdade. Cadastro
//! com confirmação da chave do servidor, envio, retomada, chave trocada,
//! senha, cópia corrompida, download e restauração (inclusive com o
//! original perdido).
//!
//! Precisa de `PANDA_SFTP_TEST_{HOST,PORT,USER,KEY,PASSWORD_FILE,DIR}` (ver
//! `scripts/sftp-teste/`); sem elas os testes avisam e passam, exceto com
//! `PANDA_REQUIRE_SFTP_TESTS=1` (CI). `PANDA_SFTP_TEST_MAP` (`wsl` ou
//! `windows`) diz como o servidor enxerga as pastas desta máquina (teste
//! do destino que é o próprio repositório).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_catalog::SendResult;
use panda_engine::destination::{
    DestAccess, SendOptions, add_sftp_destination, download_copy, needs_secret, open_copy_with,
    send, send_with, trust_server_key, verify_copy_with,
};
use panda_engine::*;
use panda_repository::{Credentials, KdfParams};
use panda_restore::RestoreRequest;
use panda_storage::sftp::probe_host_key;
use panda_storage::{Key, PutFault, SftpAuth, SftpProvider, SftpTarget, StorageProvider};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const PW: &str = "senha-do-repositorio-sftp";

fn creds() -> Credentials {
    Credentials::password(PW)
}

struct Server {
    host: String,
    port: u16,
    user: String,
    key: PathBuf,
    password: String,
    dir: String,
    map: Option<String>,
}

fn server() -> Option<Server> {
    let var = |k: &str| std::env::var(format!("PANDA_SFTP_TEST_{k}")).ok();
    let (Some(host), Some(port), Some(user), Some(key), Some(pw), Some(dir)) = (
        var("HOST"),
        var("PORT"),
        var("USER"),
        var("KEY"),
        var("PASSWORD_FILE"),
        var("DIR"),
    ) else {
        assert!(
            std::env::var("PANDA_REQUIRE_SFTP_TESTS").as_deref() != Ok("1"),
            "PANDA_REQUIRE_SFTP_TESTS=1 mas o servidor SFTP de teste não foi configurado"
        );
        eprintln!("AVISO: servidor SFTP de teste não configurado; teste pulado");
        return None;
    };
    Some(Server {
        host,
        port: port.parse().unwrap(),
        user,
        key: key.into(),
        password: std::fs::read_to_string(pw).unwrap().trim().to_owned(),
        dir,
        map: var("MAP"),
    })
}

impl Server {
    fn target_at(&self, root: &str) -> SftpTarget {
        SftpTarget::new(&self.user, &self.host, self.port, root).unwrap()
    }

    fn fresh(&self) -> SftpTarget {
        self.target_at(&format!("{}/e-{}", self.dir, uuid::Uuid::new_v4().simple()))
    }

    fn key_auth(&self) -> SftpAuth {
        SftpAuth::Key {
            path: self.key.clone(),
            passphrase: None,
        }
    }

    fn password(&self) -> Zeroizing<String> {
        Zeroizing::new(self.password.clone())
    }

    /// Conexão direta (para mexer na cópia como um invasor ou um disco
    /// com defeito faria).
    fn raw(&self, t: &SftpTarget) -> SftpProvider {
        let fp = probe_host_key(t).unwrap().fingerprint;
        SftpProvider::connect(t.clone(), &fp, &self.key_auth(), "tmp").unwrap()
    }

    /// Como o servidor enxerga uma pasta desta máquina.
    fn server_path_of(&self, local: &Path) -> Option<String> {
        let full = std::fs::canonicalize(local).ok()?;
        let s = full.to_string_lossy().replace('\\', "/");
        let s = s.strip_prefix("//?/").unwrap_or(&s);
        let (drive, rest) = s.split_once(':')?;
        match self.map.as_deref()? {
            "wsl" => Some(format!("/mnt/{}{rest}", drive.to_lowercase())),
            "windows" => Some(format!("/{drive}:{rest}")),
            _ => None,
        }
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

fn add(env: &Env, srv: &Server, t: &SftpTarget) -> panda_catalog::DestinationRecord {
    add_sftp_destination(&env.catalog(), &env.repo_path(), t, &srv.key_auth(), |_| {
        true
    })
    .unwrap()
}

#[test]
fn an_sftp_copy_is_sent_verified_downloaded_and_restored_identically() {
    let Some(srv) = server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let mut seen = None;
    let d = add_sftp_destination(&cat, &env.repo_path(), &t, &srv.key_auth(), |hk| {
        seen = Some(hk.clone());
        true
    })
    .unwrap();
    let hk = seen.unwrap();
    assert!(hk.fingerprint.starts_with("SHA256:"));
    assert_eq!((d.kind.as_str(), d.medium.as_str()), ("sftp", "network"));
    assert!(d.location.starts_with("sftp://"), "{}", d.location);
    let det = cat.sftp_details(&d.id).unwrap().unwrap();
    assert_eq!(det.host_key_fingerprint, hk.fingerprint);
    assert_eq!(det.auth, "key");
    assert!(!needs_secret(&cat, &d).unwrap());

    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!((r.commits_sent, r.snapshots_on_copy), (2, 2));
    assert_eq!(r.medium, "network");
    let again = send(&cat, &d.id).unwrap();
    assert_eq!((again.files_sent, again.commits_sent), (0, 0));

    let access = DestAccess::default();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(quick.is_ok() && quick.not_yet_sent.is_empty(), "{quick:?}");
    // Completa sem pasta para baixar: recusada com explicação.
    let e = verify_copy_with(&cat, &d.id, &access, Some(&creds()), None).unwrap_err();
    assert_eq!(e.code(), "destination.download_required");
    let dl = env.base().join("baixada");
    let full = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(full.is_ok(), "{:?}", full.full);
    assert_eq!(full.full.as_ref().unwrap().snapshots.len(), 2);
    let first = full.downloaded.unwrap();
    assert!(first.complete && first.files_downloaded > 5);
    assert_eq!(first.snapshots, 2);

    // Restauração pela cópia baixada (de novo: download retomado, nada
    // novo) = restauração do original.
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
    let inc = send(&cat, &d.id).unwrap();
    assert_eq!((inc.commits_sent, inc.snapshots_on_copy), (1, 3));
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
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(f.error.code(), "destination.unavailable", "{}", f.error);
    assert_eq!(f.report.result, SendResult::Partial);
    assert_eq!(f.report.commits_sent, 0);
    let check = verify_copy_with(&cat, &d.id, &DestAccess::default(), None, None).unwrap();
    assert_eq!(check.snapshots_on_copy, 0);
    assert!(!check.not_yet_sent.is_empty());
    // Temporário parcial apagado; tudo chega.
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert!(r.temps_cleaned >= 1);
    assert_eq!(r.snapshots_on_copy, 2);
}

#[test]
fn an_unencrypted_repository_never_goes_to_a_server() {
    let Some(srv) = server() else { return };
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let t = srv.fresh();
    let e =
        add_sftp_destination(&cat, &env.repo_path(), &t, &srv.key_auth(), |_| true).unwrap_err();
    assert_eq!(e.code(), "destination.unencrypted_network");
    assert!(cat.destinations(None).unwrap().is_empty());
}

#[test]
fn an_unconfirmed_server_key_registers_nothing() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let e =
        add_sftp_destination(&cat, &env.repo_path(), &t, &srv.key_auth(), |_| false).unwrap_err();
    assert_eq!(e.code(), "destination.host_key_not_confirmed");
    assert!(cat.destinations(None).unwrap().is_empty());
    // Nem a pasta foi criada no servidor.
    let parent = srv.target_at(&srv.dir);
    let (_, dirs) = srv.raw(&parent).list_root().unwrap();
    assert!(!dirs.iter().any(|n| t.root.ends_with(&format!("/{n}"))));
}

#[test]
fn a_changed_server_key_stops_the_send_until_trusted_again() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    let real = cat
        .sftp_details(&d.id)
        .unwrap()
        .unwrap()
        .host_key_fingerprint;
    // Como se o servidor tivesse trocado de chave depois do cadastro.
    let fake = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    cat.trust_host_key(&d.id, "ssh-ed25519", fake).unwrap();
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(
        f.error.code(),
        "destination.host_key_changed",
        "{}",
        f.error
    );
    assert_eq!(f.report.files_sent, 0);
    let e = trust_server_key(&cat, &d.id, |_, _| false).unwrap_err();
    assert_eq!(e.code(), "destination.host_key_not_confirmed");
    let out = trust_server_key(&cat, &d.id, |prev, now| {
        assert_eq!(prev, fake);
        assert_eq!(now.fingerprint, real);
        true
    })
    .unwrap();
    assert!(out.changed);
    let same = trust_server_key(&cat, &d.id, |_, _| panic!("nada a confirmar")).unwrap();
    assert!(!same.changed);
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

#[test]
fn a_password_destination_needs_the_secret() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let auth = SftpAuth::Password(srv.password());
    let d = add_sftp_destination(&cat, &env.repo_path(), &srv.fresh(), &auth, |_| true).unwrap();
    assert!(needs_secret(&cat, &d).unwrap());
    let det = cat.sftp_details(&d.id).unwrap().unwrap();
    assert_eq!((det.auth.as_str(), det.key_path), ("password", None));
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(f.error.code(), "destination.secret_missing");
    let wrong = SendOptions {
        access: DestAccess {
            secret: Some(Zeroizing::new("errada".into())),
            as_of: None,
        },
        ..Default::default()
    };
    let f = send_with(&cat, &d.id, &wrong).unwrap_err();
    assert_eq!(f.error.code(), "destination.auth_failed");
    assert!(!f.error.to_string().contains("errada"));
    let right = SendOptions {
        access: DestAccess {
            secret: Some(srv.password()),
            as_of: None,
        },
        ..Default::default()
    };
    assert_eq!(
        send_with(&cat, &d.id, &right).unwrap().result,
        SendResult::Ok
    );
}

#[test]
fn a_corrupted_file_on_the_server_is_caught_and_never_downloaded_as_good() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    send(&cat, &d.id).unwrap();
    // Um objeto alterado na cópia (mesmo tamanho).
    let raw = srv.raw(&t);
    let sub = raw.list_dirs(&Key::new("objects").unwrap()).unwrap()[0].clone();
    let dir = Key::new(&format!("objects/{sub}")).unwrap();
    let name = raw.list(&dir).unwrap()[0].name.clone();
    let k = dir.join(&name).unwrap();
    let mut bytes = raw.get(&k, 64 << 20).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    raw.put_replace(&k, &bytes).unwrap();
    drop(raw);
    let rel = format!("objects/{sub}/{name}");
    let access = DestAccess::default();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(!quick.is_ok());
    assert_eq!(quick.corrupt, vec![rel.clone()]);
    // O download não grava o arquivo ruim nem os commits.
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
    // Verificação completa também acusa.
    let full = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(!full.is_ok());
    // O próximo envio não "conserta" sobrescrevendo (mesmo tamanho: confia),
    // mas a conferência continua acusando até alguém resolver.
    send(&cat, &d.id).unwrap();
    let still = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert_eq!(still.corrupt, vec![rel]);
}

/// Um objeto qualquer da cópia no servidor (caminho relativo).
fn some_object(raw: &SftpProvider) -> String {
    let sub = raw.list_dirs(&Key::new("objects").unwrap()).unwrap()[0].clone();
    let dir = Key::new(&format!("objects/{sub}")).unwrap();
    let name = raw.list(&dir).unwrap()[0].name.clone();
    format!("objects/{sub}/{name}")
}

#[test]
fn a_full_check_rereads_the_server_even_with_a_reused_download_folder() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    send(&cat, &d.id).unwrap();
    let access = DestAccess::default();
    let dl = env.base().join("baixada");
    let ok = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(ok.is_ok(), "{ok:?}");
    // Depois do download, o servidor estraga um objeto (mesmo tamanho):
    // a pasta local continua boa, mas a cópia não.
    let raw = srv.raw(&t);
    let rel = some_object(&raw);
    let k = Key::new(&rel).unwrap();
    let mut bytes = raw.get(&k, 64 << 20).unwrap();
    bytes[0] ^= 0xff;
    raw.put_replace(&k, &bytes).unwrap();
    drop(raw);
    let again = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(!again.is_ok(), "cópia estragada dada como boa");
    assert!(again.corrupt.contains(&rel), "{:?}", again.corrupt);
}

#[test]
fn a_file_missing_on_the_server_is_reported_after_downloading() {
    let Some(srv) = server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let t = srv.fresh();
    let d = add(&env, &srv, &t);
    send(&cat, &d.id).unwrap();
    // Um objeto some da cópia (disco do servidor, alguém apagou).
    let raw = srv.raw(&t);
    let rel = some_object(&raw);
    raw.delete_for_test(&Key::new(&rel).unwrap()).unwrap();
    drop(raw);
    let access = DestAccess::default();
    let quick = verify_copy_with(&cat, &d.id, &access, None, None).unwrap();
    assert!(
        quick.not_yet_sent.contains(&rel),
        "{:?}",
        quick.not_yet_sent
    );
    // Sem a senha não se sabe quem usa o objeto: o download vem "inteiro"
    // do que existe; ao abrir com a senha, os snapshots afetados aparecem.
    let dl = env.base().join("baixada");
    let (_, rep) = open_copy_with(&cat, &d.id, &access, &creds(), Some(&dl)).unwrap();
    let rep = rep.unwrap();
    assert!(!rep.incomplete_snapshots.is_empty());
    assert!(rep.incomplete_snapshots.iter().all(|s| snaps.contains(s)));
    let full = verify_copy_with(&cat, &d.id, &access, Some(&creds()), Some(&dl)).unwrap();
    assert!(!full.is_ok());
}

#[test]
fn different_local_keys_are_never_replaced_by_a_download() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    send(&cat, &d.id).unwrap();
    let access = DestAccess::default();
    let dl = env.base().join("baixada");
    assert!(download_copy(&cat, &d.id, &access, &dl).unwrap().complete);
    // As chaves locais mudaram depois (outra cópia; senha trocada).
    let slot = dl.join("keys").join(panda_repository::PASSWORD_FILE);
    let mut local = std::fs::read(&slot).unwrap();
    let last = local.len() - 1;
    local[last] ^= 0x01;
    std::fs::write(&slot, &local).unwrap();
    let rep = download_copy(&cat, &d.id, &access, &dl).unwrap();
    assert!(!rep.complete);
    assert!(
        rep.problems
            .iter()
            .any(|p| p.code == "destination.download_keys_differ"),
        "{:?}",
        rep.problems
    );
    assert_eq!(std::fs::read(&slot).unwrap(), local, "chave local trocada");
}

#[test]
fn the_same_server_folder_by_another_name_cannot_be_registered_twice() {
    let Some(srv) = server() else { return };
    if srv.host != "127.0.0.1" {
        eprintln!("AVISO: servidor de teste não é 127.0.0.1; teste pulado");
        return;
    }
    let (env, _) = env_with_snapshots();
    let t = srv.fresh();
    add(&env, &srv, &t);
    // A mesma pasta, pelo outro nome da mesma máquina.
    let other = SftpTarget::new(&srv.user, "localhost", srv.port, &t.root).unwrap();
    let e = add_sftp_destination(
        &env.catalog(),
        &env.repo_path(),
        &other,
        &srv.key_auth(),
        |_| true,
    )
    .unwrap_err();
    assert_eq!(e.code(), "destination.already_registered", "{e}");
    assert_eq!(env.catalog().destinations(None).unwrap().len(), 1);
}

#[test]
fn the_copy_is_restored_even_after_the_original_is_lost() {
    let Some(srv) = server() else { return };
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    send(&cat, &d.id).unwrap();
    // Original perdido (pasta sumiu).
    let lost = env.base().join("repo-perdido");
    std::fs::rename(env.repo_path(), &lost).unwrap();
    let dl = env.base().join("resgate");
    let (copy, rep) =
        open_copy_with(&cat, &d.id, &DestAccess::default(), &creds(), Some(&dl)).unwrap();
    assert!(rep.unwrap().complete);
    let to = env.base().join("restaurado");
    restore_from(&copy, &cat, &snaps[1], &to);
    assert_eq!(
        std::fs::read(to.join("a.txt")).unwrap(),
        b"versao 2, maior".to_vec()
    );
}

#[test]
fn bad_download_folders_are_refused() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add(&env, &srv, &srv.fresh());
    send(&cat, &d.id).unwrap();
    let access = DestAccess::default();
    let busy = env.base().join("ocupada");
    std::fs::create_dir(&busy).unwrap();
    std::fs::write(busy.join("meu.txt"), b"meu").unwrap();
    assert_eq!(
        download_copy(&cat, &d.id, &access, &busy)
            .unwrap_err()
            .code(),
        "destination.not_empty"
    );
    assert_eq!(std::fs::read(busy.join("meu.txt")).unwrap(), b"meu");
    for inside in [
        env.repo_path(),
        env.repo_path().join("dentro"),
        env.base().to_path_buf(),
    ] {
        assert_eq!(
            download_copy(&cat, &d.id, &access, &inside)
                .unwrap_err()
                .code(),
            "destination.download_overlaps",
            "{}",
            inside.display()
        );
    }
}

/// O servidor de teste deixa este usuário criar links? Com
/// `PANDA_SFTP_TEST_SYMLINKS_OPTIONAL=1` (Windows, onde criar link exige um
/// privilégio que o usuário de teste não tem), a recusa pula o caso com
/// aviso; sem ela, é falha.
fn symlink_or_skip(r: Result<(), panda_storage::StorageError>, case: &str) -> bool {
    match r {
        Ok(()) => true,
        Err(e) if std::env::var("PANDA_SFTP_TEST_SYMLINKS_OPTIONAL").as_deref() == Ok("1") => {
            eprintln!("AVISO: o servidor não criou o link ({e}); caso \"{case}\" pulado");
            false
        }
        Err(e) => panic!("não deu para criar o link no servidor: {e}"),
    }
}

#[test]
fn the_same_server_folder_cannot_be_registered_twice() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let t = srv.fresh();
    let base = srv.raw(&srv.target_at(&srv.dir));
    let real = t.root.rsplit('/').next().unwrap().to_owned();
    // A mesma pasta por um link numa pasta acima.
    let alias = format!("alias-{}", uuid::Uuid::new_v4().simple());
    base.ensure_dir(&Key::new(&format!("{real}/x")).unwrap())
        .unwrap();
    if !symlink_or_skip(base.plant_symlink(&alias, &t.root), "mesma pasta por link") {
        return;
    }
    let t1 = srv.target_at(&format!("{}/x", t.root));
    let t2 = srv.target_at(&format!("{}/{alias}/x", srv.dir));
    add(&env, &srv, &t1);
    let e = add_sftp_destination(
        &env.catalog(),
        &env.repo_path(),
        &t2,
        &srv.key_auth(),
        |_| true,
    )
    .unwrap_err();
    assert_eq!(e.code(), "destination.already_registered", "{e}");
}

#[test]
fn a_server_path_that_is_the_repository_is_refused() {
    let Some(srv) = server() else { return };
    let (env, _) = env_with_snapshots();
    let Some(repo_on_server) = srv.server_path_of(&env.repo_path()) else {
        eprintln!("AVISO: PANDA_SFTP_TEST_MAP não configurado; teste pulado");
        return;
    };
    for root in [repo_on_server.clone(), format!("{repo_on_server}/dentro")] {
        let e = add_sftp_destination(
            &env.catalog(),
            &env.repo_path(),
            &srv.target_at(&root),
            &srv.key_auth(),
            |_| true,
        )
        .unwrap_err();
        assert_eq!(e.code(), "destination.overlaps_repository", "{root}: {e}");
    }
    assert!(!env.repo_path().join("dentro").exists());
}

/// Processo auxiliar: morre no meio do envio SFTP (só age com as variáveis).
#[test]
#[ignore = "executado como processo filho por a_process_killed_mid_send_leaves_no_false_snapshot_nor_a_stuck_reservation"]
fn sftp_send_crash_child() {
    let (Ok(base), Ok(n), Ok(id)) = (
        std::env::var("PANDA_SEND_BASE"),
        std::env::var("PANDA_SEND_CRASH_AFTER"),
        std::env::var("PANDA_SEND_DEST"),
    ) else {
        return;
    };
    let cat = common::catalog_at(Path::new(&base));
    let _ = send_with(
        &cat,
        &id,
        &SendOptions {
            fault: Some(PutFault::CrashAfter(n.parse().unwrap())),
            ..Default::default()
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
    // Queda depois do cabeçalho, no meio dos dados e depois do 1º commit.
    for n in [1, total / 2, total - 1] {
        let base = env.base().join(format!("caso-{n}"));
        std::fs::create_dir_all(base.join("catalog")).unwrap();
        let cat = common::catalog_at(&base);
        drop(open_repository_with(&cat, &env.repo_path(), &creds()).unwrap());
        let t = srv.fresh();
        let d =
            add_sftp_destination(&cat, &env.repo_path(), &t, &srv.key_auth(), |_| true).unwrap();
        drop(cat);
        let out = std::process::Command::new(&exe)
            .args([
                "sftp_send_crash_child",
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
        // A reserva do processo morto ficou no servidor.
        let raw = srv.raw(&t);
        assert!(
            raw.head(&Key::new(panda_repository::LOCK_FILE).unwrap())
                .unwrap()
                .is_some(),
            "caso {n}"
        );
        drop(raw);
        let cat = common::catalog_at(&base);
        // Todo commit na cópia tem tudo de que precisa (conferido baixando).
        let quick = verify_copy_with(&cat, &d.id, &DestAccess::default(), None, None).unwrap();
        assert!(quick.corrupt.is_empty(), "caso {n}: {quick:?}");
        if quick.snapshots_on_copy > 0 {
            let dl = base.join(format!("conferir-{n}"));
            let full = verify_copy_with(
                &cat,
                &d.id,
                &DestAccess::default(),
                Some(&creds()),
                Some(&dl),
            )
            .unwrap();
            assert!(full.is_ok(), "caso {n}: {full:?}");
        }
        // Retomada na hora (o dono da reserva morreu neste computador).
        let started = std::time::Instant::now();
        let r = send(&cat, &d.id).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "caso {n}"
        );
        assert_eq!(r.result, SendResult::Ok, "caso {n}: {:?}", r.problems);
        assert_eq!(r.snapshots_on_copy, 2, "caso {n}");
        if n == total - 1 {
            let dl = base.join("restaurar");
            let (c, _) =
                open_copy_with(&cat, &d.id, &DestAccess::default(), &creds(), Some(&dl)).unwrap();
            restore_from(&c, &cat, &snaps[0], &base.join("r"));
        }
    }
}

/// Formato 4 (Fase 14c) no servidor SFTP: pacotes e índice vão; depois de um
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
    let r = send_with(&cat, &d.id, &SendOptions::default()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!(r.commits_sent, 2);
    assert!(common::packed::forget_and_repack(&env, PW, &snaps[0]) > 0);
    let r = send_with(&cat, &d.id, &SendOptions::default()).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert!(r.files_sent >= 2, "pacote novo e índice novo: {r:?}");
    let access = DestAccess::default();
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
