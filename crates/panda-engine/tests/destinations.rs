//! Fase 9: destinos (cópias do repositório). Envio em ordem, retomada,
//! queda no meio, arquivo corrompido, conflito, troca de senha, outro
//! disco na mesma letra, restauração direto da cópia e pasta de rede real
//! (`\\localhost\C$`, exige administrador: roda no CI).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_catalog::SendResult;
use panda_engine::destination::{
    SendOptions, add_destination, open_copy, remove_destination, send, send_with, verify_copy,
};
use panda_engine::*;
use panda_fs_windows::vss::test_support::admin_or_skip;
use panda_repository::{CRASH_EXIT_CODE, Credentials, KdfParams, VerifyLevel};
use panda_restore::RestoreRequest;
use panda_storage::folder::PutFault;
use std::path::{Path, PathBuf};
use std::process::Command;

const PW: &str = "senha-do-destino-123";
const PW2: &str = "senha-nova-do-destino-456";

fn creds() -> Credentials {
    Credentials::password(PW)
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

fn copy_path(env: &Env) -> PathBuf {
    env.base().join("copia")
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

/// Arquivos dentro de `dir`, contando os das subpastas (`packs\\xx\\<id>`:
/// contar só as entradas de `packs\\` dava as pastas de prefixo, e um pacote
/// novo com prefixo já existente não mudava a conta).
fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |rd| {
        rd.map(|e| {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                count_files(&e.path())
            } else {
                1
            }
        })
        .sum()
    })
}

#[test]
fn the_copy_gets_everything_and_restores_identically_without_touching_the_catalog_location() {
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    assert_eq!(d.medium, "fixed");
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert!(r.files_sent > 5);
    assert_eq!(r.commits_sent, 2);
    assert_eq!(r.snapshots_on_copy, 2);
    assert!(r.problems.is_empty() && r.snapshots_only_on_copy.is_empty());
    // Journal, tmp e lock não vão; a estrutura sim.
    assert_eq!(count_files(&copy_path(&env).join("journal")), 0);
    assert!(copy_path(&env).join("keys").join("password").is_file());
    let rec = cat.destination(&d.id).unwrap().unwrap();
    assert_eq!(rec.last_result, Some(SendResult::Ok));
    assert_eq!(rec.snapshots_on_copy, Some(2));

    // Nada novo: nada enviado de novo.
    let again = send(&cat, &d.id).unwrap();
    assert_eq!((again.files_sent, again.commits_sent), (0, 0));
    assert_eq!(
        again.files_already_there,
        r.files_sent + r.files_already_there
    );

    // Conferência rápida (sem chave) e completa (com a chave).
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert!(quick.is_ok() && quick.not_yet_sent.is_empty(), "{quick:?}");
    let full = verify_copy(&cat, &d.id, Some(&creds())).unwrap();
    assert!(full.is_ok(), "{:?}", full.full);
    assert_eq!(full.full.as_ref().unwrap().snapshots.len(), 2);

    // Restauração direto da cópia = restauração do original.
    let copy = open_copy(&cat, &d.id, &creds()).unwrap();
    for (i, s) in snaps.iter().enumerate() {
        let from_copy = env.base().join(format!("da-copia-{i}"));
        restore_from(&copy, &cat, s, &from_copy);
        drop_original_and_compare(&env, &cat, s, &from_copy, i);
    }
    drop(copy);
    // O catálogo continua apontando para o original.
    let repos = cat.repositories().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(PathBuf::from(&repos[0].location), env.repo_path());
}

fn drop_original_and_compare(
    env: &Env,
    cat: &panda_catalog::Catalog,
    snap: &str,
    from_copy: &Path,
    i: usize,
) {
    let o = open_repository_with(cat, &env.repo_path(), &creds()).unwrap();
    let from_orig = env.base().join(format!("do-original-{i}"));
    restore_from(&o.repo, cat, snap, &from_orig);
    assert_eq!(files_under(from_copy), files_under(&from_orig));
}

#[test]
fn opening_a_registered_copy_as_the_repository_is_refused() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    let e = open_repository_with(&cat, &copy_path(&env), &creds()).unwrap_err();
    assert_eq!(e.code(), "engine.repository_is_a_copy", "{e}");
    // Grafia diferente do mesmo caminho também.
    let upper = PathBuf::from(copy_path(&env).to_string_lossy().to_uppercase());
    assert_eq!(
        open_repository_with(&cat, &upper, &creds())
            .unwrap_err()
            .code(),
        "engine.repository_is_a_copy"
    );
    let repos = cat.repositories().unwrap();
    assert_eq!(PathBuf::from(&repos[0].location), env.repo_path());
    // Removido o cadastro (ex.: o original se perdeu), a cópia vira o
    // repositório principal.
    assert!(remove_destination(&cat, &d.id).unwrap());
    let o = open_repository_with(&cat, &copy_path(&env), &creds()).unwrap();
    assert_eq!(list_snapshots(&cat, &o.repo).unwrap().len(), 2);
}

#[test]
fn destinations_that_would_mix_with_the_repository_or_other_data_are_refused() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let code = |p: &Path| {
        add_destination(&cat, &env.repo_path(), p)
            .unwrap_err()
            .code()
    };
    assert_eq!(code(&env.repo_path()), "destination.overlaps_repository");
    assert_eq!(
        code(&env.repo_path().join("dentro")),
        "destination.overlaps_repository"
    );
    assert_eq!(code(env.base()), "destination.overlaps_repository");
    // Pasta com outros arquivos: não vira destino (e nada é apagado).
    let busy = env.base().join("ocupada");
    std::fs::create_dir(&busy).unwrap();
    std::fs::write(busy.join("documento.txt"), b"do usuario").unwrap();
    assert_eq!(code(&busy), "destination.not_empty");
    assert_eq!(
        std::fs::read(busy.join("documento.txt")).unwrap(),
        b"do usuario"
    );
    // Pasta-mãe inexistente: não cria o caminho inteiro.
    assert!(add_destination(&cat, &env.repo_path(), &env.base().join("x").join("y")).is_err());
    // O mesmo local não serve dois destinos.
    add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    assert_eq!(code(&copy_path(&env)), "catalog.duplicate");
    // Repositório que o catálogo não conhece.
    let other = Env::new();
    let other_cat = other.catalog();
    let e = add_destination(&other_cat, &env.repo_path(), &other.base().join("c")).unwrap_err();
    assert_eq!(e.code(), "destination.repository_unknown");
}

#[test]
fn an_unencrypted_repository_never_goes_to_a_network_folder() {
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    drop(open_repository(&cat, &env.repo_path()).unwrap());
    let e = add_destination(
        &cat,
        &env.repo_path(),
        Path::new(r"\\servidor-inexistente\backup\copia"),
    )
    .unwrap_err();
    assert_eq!(e.code(), "destination.unencrypted_network", "{e}");
    assert!(cat.destinations(None).unwrap().is_empty());
    // Disco local: permitido (o aviso de "sem criptografia" é da CLI).
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

#[test]
fn a_new_password_reaches_the_copy_and_the_old_one_stops_opening_it() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    {
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
        o.repo
            .change_password(PW2.as_bytes(), KdfParams::FLOOR)
            .unwrap();
    }
    // Antes do envio, a cópia ainda abre com a senha antiga.
    drop(open_copy(&cat, &d.id, &creds()).unwrap());
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert_eq!(r.keys_replaced, 1);
    assert_eq!(r.files_sent, 0);
    let e = open_copy(&cat, &d.id, &creds()).unwrap_err();
    assert_eq!(e.code(), "repo.wrong_password", "{e}");
    drop(open_copy(&cat, &d.id, &Credentials::password(PW2)).unwrap());
}

#[test]
fn an_interrupted_send_resumes_and_never_publishes_a_commit_early() {
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    // A conexão cai na 6ª gravação (depois do cabeçalho e das chaves).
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
    assert!(f.report.files_sent >= 4);
    assert_eq!(
        count_files(&copy_path(&env).join("commits")),
        0,
        "nenhum commit antes dos dados"
    );
    assert_eq!(
        count_files(&copy_path(&env).join("tmp")),
        1,
        "temporário parcial ficou"
    );
    let rec = cat.destination(&d.id).unwrap().unwrap();
    assert_eq!(rec.last_result, Some(SendResult::Partial));
    assert_eq!(rec.last_code.as_deref(), Some("destination.unavailable"));
    assert_eq!(rec.last_success_at, None);
    // Conferência rápida mostra o que falta.
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert!(quick.is_ok() && !quick.not_yet_sent.is_empty());
    // Retomada: limpa o temporário, manda só o que falta.
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert_eq!(r.temps_cleaned, 1);
    assert_eq!(r.files_already_there, f.report.files_sent);
    assert_eq!(r.snapshots_on_copy, 2);
    let copy = open_copy(&cat, &d.id, &creds()).unwrap();
    assert!(copy.verify(VerifyLevel::Full).unwrap().is_ok());
    restore_from(&copy, &cat, &snaps[1], &env.base().join("r"));
}

#[test]
fn content_that_comes_back_different_is_reported_and_holds_back_the_commits() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let r = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::CorruptAt(7)),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.result, SendResult::Failed);
    assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
    assert_eq!(r.problems[0].code, "destination.verify_failed");
    assert_eq!(r.commits_sent, 0);
    assert_eq!(count_files(&copy_path(&env).join("commits")), 0);
    assert_eq!(
        cat.destination(&d.id)
            .unwrap()
            .unwrap()
            .last_code
            .as_deref(),
        Some("destination.verify_failed")
    );
    // Sem a falha, o próximo envio completa.
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

/// Objeto corrompido no repositório local: não é enviado, os commits
/// ficam retidos e o problema é contado.
#[test]
fn a_corrupted_local_file_is_not_sent() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let inv = panda_repository::inventory::inventory(&env.repo_path()).unwrap();
    let victim = &inv.objects[0];
    let mut bytes = std::fs::read(&victim.path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    std::fs::write(&victim.path, &bytes).unwrap();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Failed);
    assert_eq!(r.problems.len(), 1);
    assert_eq!(r.problems[0].code, "destination.local_corrupt");
    assert_eq!(r.problems[0].file, victim.rel);
    assert_eq!(r.commits_sent, 0);
    assert!(!copy_path(&env).join(victim.rel.replace('/', "\\")).exists());
}

#[test]
fn a_file_changed_on_the_copy_is_never_overwritten() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    let inv = panda_repository::inventory::inventory(&env.repo_path()).unwrap();
    let rel = inv.objects[0].rel.replace('/', "\\");
    let on_copy = copy_path(&env).join(&rel);
    // Mesmo tamanho, conteúdo trocado: a conferência sem senha relê e acha
    // (BLAKE3 do envelope), a completa também.
    let mut bytes = std::fs::read(&on_copy).unwrap();
    bytes[40] ^= 1;
    std::fs::write(&on_copy, &bytes).unwrap();
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert!(!quick.is_ok());
    assert_eq!(quick.corrupt, vec![inv.objects[0].rel.clone()]);
    let full = verify_copy(&cat, &d.id, Some(&creds())).unwrap();
    assert!(!full.is_ok());
    // Tamanho diferente: o envio acusa conflito, não sobrescreve e retém
    // os commits novos.
    bytes.push(0);
    std::fs::write(&on_copy, &bytes).unwrap();
    {
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
        let src = env.base().join("origem");
        std::fs::write(src.join("novo.txt"), b"novo").unwrap();
        create_snapshot_from_folder(&cat, &mut o.repo, &src, APP).unwrap();
    }
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Failed);
    assert!(
        r.problems.iter().any(|p| p.code == "destination.conflict"),
        "{:?}",
        r.problems
    );
    assert_eq!(r.commits_sent, 0);
    assert_eq!(r.snapshots_on_copy, 2);
    assert_eq!(std::fs::read(&on_copy).unwrap(), bytes, "nada sobrescrito");
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert_eq!(quick.size_mismatch, vec![inv.objects[0].rel.clone()]);
}

#[test]
fn another_repository_in_the_same_place_or_a_missing_folder_changes_nothing() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    // Outro disco na mesma letra: some a pasta...
    let away = env.base().join("guardada");
    std::fs::rename(copy_path(&env), &away).unwrap();
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(f.error.code(), "destination.root_missing", "{}", f.error);
    assert!(!copy_path(&env).exists(), "a pasta não é recriada no envio");
    // ...ou aparece outro repositório no mesmo caminho.
    let other_cat = Env::new();
    let oc = other_cat.catalog();
    init_repository_encrypted(&oc, &copy_path(&env), APP, PW.as_bytes(), KdfParams::FLOOR).unwrap();
    let before = files_under(&copy_path(&env));
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(
        f.error.code(),
        "destination.other_repository",
        "{}",
        f.error
    );
    assert_eq!(files_under(&copy_path(&env)), before, "nada alterado");
    assert_eq!(
        open_copy(&cat, &d.id, &creds()).unwrap_err().code(),
        "destination.other_repository"
    );
    // O disco certo volta: tudo segue.
    std::fs::remove_dir_all(copy_path(&env)).unwrap();
    std::fs::rename(&away, copy_path(&env)).unwrap();
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

#[test]
fn snapshots_that_exist_only_on_the_copy_are_kept() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    // Alguém faz backup direto na cópia (cadastro removido e refeito).
    remove_destination(&cat, &d.id).unwrap();
    let extra = {
        let mut o = open_repository_with(&cat, &copy_path(&env), &creds()).unwrap();
        let src = env.base().join("origem");
        create_snapshot_from_folder(&cat, &mut o.repo, &src, APP)
            .unwrap()
            .snapshot_id
    };
    // O catálogo passou a apontar para a cópia; volta ao original.
    drop(open_repository_with(&cat, &env.repo_path(), &creds()).unwrap());
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok);
    assert_eq!(r.snapshots_only_on_copy, vec![extra.clone()]);
    assert_eq!(r.snapshots_on_copy, 3);
    assert!(copy_path(&env).join("commits").join(&extra).is_file());
}

/// Processo auxiliar: morre no meio do envio (só age com as variáveis).
#[test]
#[ignore = "executado como processo filho por a_crash_during_the_send_never_leaves_a_false_snapshot"]
fn send_crash_child() {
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
fn a_crash_during_the_send_never_leaves_a_false_snapshot() {
    let exe = std::env::current_exe().unwrap();
    let (env, snaps) = env_with_snapshots();
    let total = {
        let inv = panda_repository::inventory::inventory(&env.repo_path()).unwrap();
        1 + inv.keys.len() + inv.objects.len() + inv.manifests.len() + inv.commits.len()
    };
    // Queda depois de cada gravação: cabeçalho, chaves, dados, 1º commit.
    for n in 1..total {
        let base = env.base().join(format!("caso-{n}"));
        std::fs::create_dir_all(base.join("catalog")).unwrap();
        let copy = base.join("copia");
        // Catálogo próprio do caso, que conhece o repositório.
        let cat = common::catalog_at(&base);
        drop(open_repository_with(&cat, &env.repo_path(), &creds()).unwrap());
        let d = add_destination(&cat, &env.repo_path(), &copy).unwrap();
        drop(cat);
        let out = Command::new(&exe)
            .args([
                "send_crash_child",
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
            Some(CRASH_EXIT_CODE),
            "caso {n}: o filho não caiu\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cat = common::catalog_at(&base);
        // Todo commit presente na cópia tem tudo de que precisa. Sem
        // commit, a cópia pode estar incompleta (ex.: faltando uma fatia de
        // chave), mas não tem snapshot nenhum.
        let commits = count_files(&copy.join("commits"));
        if commits > 0 {
            let c = open_copy(&cat, &d.id, &creds()).unwrap();
            let v = c.verify(VerifyLevel::Full).unwrap();
            assert!(v.is_ok(), "caso {n}: {v:?}");
            assert_eq!(v.snapshots.len(), commits);
        } else if copy.join("keys").join("password").is_file() {
            let quick = verify_copy(&cat, &d.id, None).unwrap();
            assert_eq!(quick.snapshots_on_copy, 0);
            assert!(!quick.not_yet_sent.is_empty(), "caso {n}");
        }
        // Retomada completa.
        let r = send(&cat, &d.id).unwrap();
        assert_eq!(r.result, SendResult::Ok, "caso {n}");
        assert_eq!(r.snapshots_on_copy, 2, "caso {n}");
        if n == total - 1 {
            let c = open_copy(&cat, &d.id, &creds()).unwrap();
            restore_from(&c, &cat, &snaps[0], &base.join("r"));
        }
    }
}

/// Pasta de rede de verdade (SMB pelo compartilhamento administrativo).
#[test]
fn a_network_copy_works_end_to_end() {
    if !admin_or_skip("a_network_copy_works_end_to_end") {
        return;
    }
    let (env, snaps) = env_with_snapshots();
    let cat = env.catalog();
    std::fs::create_dir(env.base().join("rede")).unwrap();
    let local = std::fs::canonicalize(env.base().join("rede")).unwrap();
    let s = local.to_string_lossy();
    let rest = s.trim_start_matches(r"\\?\");
    let (drive, path) = rest.split_once(':').unwrap();
    let unc = PathBuf::from(format!(r"\\localhost\{drive}${path}\copia"));
    let d = add_destination(&cat, &env.repo_path(), &unc).unwrap();
    assert_eq!(d.medium, "network");
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!(r.medium, "network");
    assert!(verify_copy(&cat, &d.id, Some(&creds())).unwrap().is_ok());
    let copy = open_copy(&cat, &d.id, &creds()).unwrap();
    let to = env.base().join("da-rede");
    restore_from(&copy, &cat, &snaps[1], &to);
    assert_eq!(std::fs::read(to.join("a.txt")).unwrap(), b"versao 2, maior");
    // O mesmo lugar visto pelo disco local é o mesmo destino.
    let local_view = local.join("copia");
    let e = add_destination(&cat, &env.repo_path(), &local_view).unwrap_err();
    assert_eq!(e.code(), "destination.already_registered", "{e}");
    // ...e não pode ser aberto como repositório por esse outro nome.
    let e = open_repository_with(&cat, &local_view, &creds()).unwrap_err();
    assert_eq!(e.code(), "engine.repository_is_a_copy", "{e}");
    let repos = cat.repositories().unwrap();
    assert_eq!(PathBuf::from(&repos[0].location), env.repo_path());
    // O próprio repositório (ou uma pasta dentro dele) pela rede não vira
    // destino.
    let repo_unc = unc_of(&env.repo_path());
    for p in [repo_unc.clone(), repo_unc.join("dentro")] {
        let e = add_destination(&cat, &env.repo_path(), &p).unwrap_err();
        assert_eq!(e.code(), "destination.overlaps_repository", "{p:?}: {e}");
    }
    assert!(!env.repo_path().join("dentro").exists());
    // Link simbólico acima da pasta apontando para a rede: é rede.
    let link = env.base().join("atalho");
    let st = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/D"])
        .arg(&link)
        .arg(unc_of(&env.base().join("rede")))
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stdout)
    );
    assert_eq!(
        panda_fs_windows::medium::medium_of(&link.join("outra")),
        panda_fs_windows::medium::Medium::Network
    );
}

/// Destino que o catálogo diz ser outro lugar, mas é o próprio
/// repositório pela rede (cadastro antigo, catálogo editado): o envio e a
/// conferência recusam, sem dizer "cópia completa".
#[test]
fn sending_to_the_repository_itself_under_another_name_is_refused() {
    if !admin_or_skip("sending_to_the_repository_itself_under_another_name_is_refused") {
        return;
    }
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let id = panda_repository::Repository::probe(&env.repo_path())
        .unwrap()
        .repository_id;
    let alias = unc_of(&env.repo_path());
    let d = cat
        .add_destination(&panda_catalog::NewDestination {
            repository_id: &id,
            kind: "folder",
            location: &alias.to_string_lossy(),
            medium: "network",
        })
        .unwrap();
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(
        f.error.code(),
        "destination.is_the_repository",
        "{}",
        f.error
    );
    let e = verify_copy(&cat, &d.id, None).unwrap_err();
    assert_eq!(e.code(), "destination.is_the_repository", "{e}");
    // O repositório pelo caminho registrado continua abrindo normalmente.
    drop(open_repository_with(&cat, &env.repo_path(), &creds()).unwrap());
}

/// `C:\x\y` → `\\localhost\C$\x\y`.
fn unc_of(local: &Path) -> PathBuf {
    let full = std::fs::canonicalize(local).unwrap();
    let s = full.to_string_lossy();
    let rest = s.trim_start_matches(r"\\?\");
    let (drive, path) = rest.split_once(':').unwrap();
    PathBuf::from(format!(r"\\localhost\{drive}${path}"))
}

#[test]
fn a_copy_given_as_the_repository_is_refused() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    // Argumentos trocados: a cópia (mesmo cabeçalho) como repositório e o
    // repositório como destino.
    let e = add_destination(&cat, &copy_path(&env), &env.repo_path()).unwrap_err();
    assert_eq!(e.code(), "destination.repository_location_mismatch", "{e}");
    let e = add_destination(&cat, &copy_path(&env), &env.base().join("outra")).unwrap_err();
    assert_eq!(e.code(), "destination.repository_location_mismatch", "{e}");
    assert_eq!(cat.destinations(None).unwrap().len(), 1);
    // Barra no fim: o mesmo lugar.
    let with_slash = PathBuf::from(format!("{}\\", copy_path(&env).display()));
    let e = add_destination(&cat, &env.repo_path(), &with_slash).unwrap_err();
    assert_eq!(e.code(), "destination.already_registered", "{e}");
    // Sem nada enviado ainda (sem cabeçalho), o catálogo pega pelo texto.
    let empty = env.base().join("vazia");
    add_destination(&cat, &env.repo_path(), &empty).unwrap();
    let with_slash = PathBuf::from(format!("{}\\", empty.display()));
    let e = add_destination(&cat, &env.repo_path(), &with_slash).unwrap_err();
    assert_eq!(e.code(), "catalog.duplicate", "{e}");
}

/// Dois envios ao mesmo destino: o segundo espera a reserva da cópia e
/// desiste sem gravar.
#[test]
fn a_destination_in_use_by_another_send_is_not_touched() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let held = panda_fs_windows::lock::acquire(
        &copy_path(&env).join(panda_repository::LOCK_FILE),
        std::time::Duration::from_secs(1),
    )
    .unwrap();
    let f = send(&cat, &d.id).unwrap_err();
    assert_eq!(f.error.code(), "destination.busy", "{}", f.error);
    assert_eq!(f.report.files_sent, 0);
    assert!(!copy_path(&env).join(panda_repository::HEADER_FILE).exists());
    drop(held);
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

#[test]
fn a_folder_with_user_files_in_tmp_is_not_a_destination() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let busy = env.base().join("ocupada");
    std::fs::create_dir_all(busy.join("tmp")).unwrap();
    std::fs::write(busy.join("tmp").join("planilha.xlsx"), b"do usuario").unwrap();
    let e = add_destination(&cat, &env.repo_path(), &busy).unwrap_err();
    assert_eq!(e.code(), "destination.not_empty", "{e}");
    assert!(busy.join("tmp").join("planilha.xlsx").is_file());
}

#[test]
fn a_header_that_fails_stops_the_send_before_anything_else() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let f = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::CorruptAt(1)),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(f.error.code(), "destination.header_failed", "{}", f.error);
    assert!(!copy_path(&env).join("keys").exists(), "nada mais gravado");
    assert!(!copy_path(&env).join("objects").exists());
    // A pasta continua aceita: o próximo envio completa.
    assert_eq!(send(&cat, &d.id).unwrap().result, SendResult::Ok);
}

#[test]
fn a_key_slot_that_fails_to_be_replaced_stops_the_send() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    send(&cat, &d.id).unwrap();
    {
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
        o.repo
            .change_password(PW2.as_bytes(), KdfParams::FLOOR)
            .unwrap();
    }
    // A conferência sem senha vê a chave desatualizada (pendente, não
    // problema).
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert_eq!(quick.keys_outdated, vec!["keys/password".to_owned()]);
    assert!(quick.is_ok());
    // A substituição volta diferente: o envio para (nada além dela).
    let f = send_with(
        &cat,
        &d.id,
        &SendOptions {
            fault: Some(PutFault::CorruptAt(1)),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(f.error.code(), "destination.verify_failed", "{}", f.error);
    assert_eq!(
        cat.destination(&d.id).unwrap().unwrap().last_result,
        Some(SendResult::Failed)
    );
    // A fatia antiga ficou íntegra: a cópia ainda abre com a senha antiga.
    drop(open_copy(&cat, &d.id, &creds()).unwrap());
    let r = send(&cat, &d.id).unwrap();
    assert_eq!((r.result, r.keys_replaced), (SendResult::Ok, 1));
    drop(open_copy(&cat, &d.id, &Credentials::password(PW2)).unwrap());
}

#[test]
fn foreign_or_renamed_files_in_data_folders_hold_back_the_commits() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    // Item estranho dentro de objects\.
    let odd = env.repo_path().join("objects").join("leia-me.txt");
    std::fs::write(&odd, b"x").unwrap();
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Failed);
    assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
    assert_eq!(r.problems[0].code, "destination.local_foreign");
    assert_eq!(r.commits_sent, 0);
    std::fs::remove_file(&odd).unwrap();
    // Manifest com nome de outro conteúdo (renomeado): não vai.
    let inv = panda_repository::inventory::inventory(&env.repo_path()).unwrap();
    let m = &inv.manifests[0];
    let renamed = m.path.with_file_name("f".repeat(64));
    std::fs::rename(&m.path, &renamed).unwrap();
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Failed);
    assert!(
        r.problems
            .iter()
            .any(|p| p.code == "destination.local_corrupt" && p.file.ends_with(&"f".repeat(64))),
        "{:?}",
        r.problems
    );
    assert_eq!(r.commits_sent, 0);
    assert_eq!(count_files(&copy_path(&env).join("commits")), 0);
}

/// Um backup publica um commit entre a listagem dos commits e a dos dados:
/// tudo de que os commits listados precisam está na listagem.
#[test]
fn a_backup_during_the_listing_never_leaves_a_commit_without_its_data() {
    let (env, _) = env_with_snapshots();
    let cat = env.catalog();
    let src = env.base().join("origem");
    let mut new_snapshot = None;
    let inv = panda_repository::inventory::inventory_observed(&env.repo_path(), || {
        let mut o = open_repository_with(&cat, &env.repo_path(), &creds()).unwrap();
        std::fs::write(src.join("durante.bin"), vec![5u8; 400_000]).unwrap();
        new_snapshot = Some(
            create_snapshot_from_folder(&cat, &mut o.repo, &src, APP)
                .unwrap()
                .snapshot_id,
        );
    })
    .unwrap();
    assert_eq!(
        inv.commits.len(),
        2,
        "o commit novo fica para o próximo envio"
    );
    // Cópia feita só com o que foi listado.
    let copy = copy_path(&env);
    for d in ["objects", "manifests", "commits", "journal", "tmp", "keys"] {
        std::fs::create_dir_all(copy.join(d)).unwrap();
    }
    for f in inv
        .header
        .iter()
        .chain(&inv.keys)
        .chain(&inv.objects)
        .chain(&inv.manifests)
        .chain(&inv.commits)
    {
        let to = copy.join(f.rel.replace('/', "\\"));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(&f.path, &to).unwrap();
    }
    let (repo, _) = panda_repository::Repository::open_with(&copy, &creds()).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.snapshots.len(), 2);
    assert!(new_snapshot.is_some());
}

/// Formato 4 (Fase 14c): pacotes e índice vão para a cópia; depois de um
/// reempacotamento no repositório, o envio leva os pacotes novos (a cópia
/// guarda também os antigos: só acrescenta), a conferência completa da
/// cópia passa (o mesmo envelope em dois pacotes não é reuso de nonce) e a
/// restauração da cópia é igual à do original.
#[test]
fn a_format_4_copy_follows_repacking_and_restores_identically() {
    let (env, snaps) = common::packed::env_with_snapshots(PW);
    let cat = env.catalog();
    let d = add_destination(&cat, &env.repo_path(), &copy_path(&env)).unwrap();
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert_eq!(r.commits_sent, 2);
    let packs_before = count_files(&copy_path(&env).join("packs"));
    assert!(packs_before >= 2 && count_files(&copy_path(&env).join("index")) >= 1);
    assert_eq!(count_files(&copy_path(&env).join("objects")), 0);
    let full = verify_copy(&cat, &d.id, Some(&creds())).unwrap();
    assert!(full.is_ok(), "{:?}", full.full);

    assert!(common::packed::forget_and_repack(&env, PW, &snaps[0]) > 0);
    let r = send(&cat, &d.id).unwrap();
    assert_eq!(r.result, SendResult::Ok, "{:?}", r.problems);
    assert!(r.files_sent >= 2, "pacote novo e índice novo: {r:?}");
    assert!(count_files(&copy_path(&env).join("packs")) > packs_before);
    let quick = verify_copy(&cat, &d.id, None).unwrap();
    assert!(quick.is_ok() && quick.not_yet_sent.is_empty(), "{quick:?}");
    let full = verify_copy(&cat, &d.id, Some(&creds())).unwrap();
    assert!(full.is_ok(), "{:?}", full.full);

    let copy = open_copy(&cat, &d.id, &creds()).unwrap();
    for (i, s) in snaps.iter().enumerate() {
        let from_copy = env.base().join(format!("da-copia-{i}"));
        restore_from(&copy, &cat, s, &from_copy);
        if i == 1 {
            drop_original_and_compare(&env, &cat, s, &from_copy, i);
        }
    }
}
