//! Backup de pasta com cópia de sombra (VSS, Fase 8).
//!
//! Os testes que criam cópia de sombra exigem administrador: sem ele,
//! conferem o caminho sem VSS (o que o usuário comum vê) e avisam no
//! stderr; com `PANDA_REQUIRE_ADMIN_TESTS=1` (CI), falham sem administrador.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::*;
use panda_fs_windows::vss::is_elevated;
use panda_fs_windows::vss::test_support::{admin_or_skip, serial};
use panda_repository::{SkipReason, VerifyLevel};
use panda_restore::RestoreRequest;
use std::collections::HashSet;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Abre sem compartilhar nada, como um banco de dados aberto.
fn lock(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

fn source(env: &Env) -> PathBuf {
    let src = env.base().join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("banco.db"), b"dados do banco no instante da copia").unwrap();
    std::fs::write(src.join("sub").join("nota.txt"), b"nota").unwrap();
    std::fs::write(src.join("vazio.txt"), b"").unwrap();
    src
}

fn req<'a>(src: &'a Path, empty: &'a HashSet<Vec<Vec<u16>>>, vss: VssMode) -> FolderBackup<'a> {
    FolderBackup {
        vss,
        ..FolderBackup::full(src, empty)
    }
}

fn committed(r: FolderBackupResult) -> FolderSnapshotOutcome {
    match r {
        FolderBackupResult::Committed(o) => *o,
        FolderBackupResult::Unchanged { .. } => panic!("esperava snapshot gravado"),
    }
}

fn restore(
    cat: &panda_catalog::Catalog,
    repo: &panda_repository::Repository,
    id: &str,
    dest: &Path,
) {
    restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: id,
            destination: dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
}

#[test]
fn never_is_the_engine_default_and_records_nothing() {
    let env = Env::new();
    let cat = env.catalog();
    let src = source(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let empty = HashSet::new();
    assert_eq!(FolderBackup::full(&src, &empty).vss, VssMode::Never);
    let out = create_snapshot_from_folder(&cat, &mut repo, &src, APP).unwrap();
    assert_eq!(out.vss, VssReport::default());
    let events = cat.recent_audit_events(50).unwrap();
    assert!(!events.iter().any(|e| e.kind == "snapshot.vss"));
}

#[test]
fn auto_uses_the_shadow_copy_or_says_why_not() {
    let _serial = serial();
    let env = Env::new();
    let cat = env.catalog();
    let src = source(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let held = lock(&src.join("banco.db"));
    let empty = HashSet::new();
    let out =
        committed(backup_folder(&cat, &mut repo, &req(&src, &empty, VssMode::Auto), APP).unwrap());
    let event = cat
        .recent_audit_events(50)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "snapshot.vss")
        .expect("uso do VSS registrado na auditoria");
    assert!(event.detail.as_deref().unwrap().contains(&out.snapshot_id));
    if is_elevated() {
        assert!(out.vss.used, "{:?}", out.vss);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        assert_eq!(out.files, 3);
    } else {
        // Sem administrador: backup normal, motivo registrado, arquivo em
        // uso listado (nunca omitido).
        assert!(!out.vss.used);
        assert_eq!(out.vss.not_used_code, Some("vss.not_elevated"));
        assert!(
            out.vss
                .not_used_reason
                .as_deref()
                .unwrap()
                .contains("administrador")
        );
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].reason, SkipReason::InUse);
        assert_eq!(out.files, 2);
        assert!(
            event
                .detail
                .as_deref()
                .unwrap()
                .contains("vss.not_elevated")
        );
    }
    drop(held);
}

#[test]
fn always_without_shadow_copy_writes_nothing() {
    if is_elevated() {
        return; // com administrador a cópia é possível (testes abaixo)
    }
    let env = Env::new();
    let cat = env.catalog();
    let src = source(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let empty = HashSet::new();
    let err = backup_folder(&cat, &mut repo, &req(&src, &empty, VssMode::Always), APP).unwrap_err();
    assert_eq!(err.code(), "vss.not_elevated");
    assert!(err.to_string().contains("nada foi gravado"));
    assert!(list_snapshots(&cat, &repo).unwrap().is_empty());
    assert!(repo.snapshots(VerifyLevel::Quick).unwrap().is_empty());
}

#[test]
fn locked_file_is_copied_from_the_shadow_and_restored_identical() {
    if !admin_or_skip("locked_file_is_copied_from_the_shadow") {
        return;
    }
    let _serial = serial();
    let env = Env::new();
    let cat = env.catalog();
    let src = source(&env);
    // O repositório fica DENTRO da pasta de origem: dentro da cópia de
    // sombra ele também tem de ser reconhecido e pulado.
    let repo_path = src.join("repo-dentro");
    init_repository(&cat, &repo_path, APP).unwrap();
    let mut repo = open_repository(&cat, &repo_path).unwrap().repo;
    let mut held = lock(&src.join("banco.db"));
    let empty = HashSet::new();
    let out = committed(
        backup_folder(&cat, &mut repo, &req(&src, &empty, VssMode::Always), APP).unwrap(),
    );
    assert!(out.vss.used);
    for w in &out.vss.writer_problems {
        eprintln!("writer com problema: {w}");
    }
    assert_eq!(out.files, 3, "{:?}", out.skipped);
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    assert_eq!(out.skipped[0].reason, SkipReason::Repository);
    assert_eq!(out.skipped[0].path, "repo-dentro");
    // Caminho gravado é o da pasta original, não o da cópia.
    assert_eq!(out.source, src.display().to_string());

    // Escrito depois do backup: não está no snapshot.
    use std::io::Write;
    held.write_all(b"DEPOIS").unwrap();
    drop(held);
    let dest = env.base().join("restaurado");
    restore(&cat, &repo, &out.snapshot_id, &dest);
    assert_eq!(
        std::fs::read(dest.join("banco.db")).unwrap(),
        b"dados do banco no instante da copia"
    );
    assert_eq!(
        std::fs::read(dest.join("sub").join("nota.txt")).unwrap(),
        b"nota"
    );
    assert_eq!(std::fs::read(dest.join("vazio.txt")).unwrap(), b"");
    assert!(!dest.join("repo-dentro").exists());
    let report = repo.verify(VerifyLevel::Full).unwrap();
    assert!(report.is_ok(), "{report:?}");
    let event = cat
        .recent_audit_events(50)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "snapshot.vss")
        .unwrap();
    assert!(event.detail.unwrap().contains("lido de cópia de sombra"));
}

/// O Windows apaga da cópia os arquivos de `FilesNotToSnapshot`. A
/// pasta do Windows Update (`%windir%\SoftwareDistribution`, regra "WUA")
/// está na lista padrão: uma subpasta de teste lá dentro (criada e apagada
/// pelo teste, exige administrador) não aparece na cópia.
#[test]
fn files_the_windows_excludes_from_the_shadow_are_not_lost() {
    if !admin_or_skip("files_the_windows_excludes_from_the_shadow") {
        return;
    }
    let rule = Command::new("reg")
        .args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\BackupRestore\FilesNotToSnapshot",
            "/v",
            "WUA",
        ])
        .output()
        .unwrap();
    if !rule.status.success() {
        eprintln!("regra WUA ausente em FilesNotToSnapshot; teste sem objeto nesta máquina");
        return;
    }
    let _serial = serial();
    let windir = std::env::var_os("windir").unwrap();
    let parent = Path::new(&windir).join("SoftwareDistribution");
    let src = tempfile::Builder::new()
        .prefix("panda-backup-teste-")
        .tempdir_in(&parent)
        .unwrap();
    std::fs::write(src.path().join("solto.txt"), b"solto").unwrap();
    std::fs::write(src.path().join("preso.dat"), b"preso").unwrap();
    let held = lock(&src.path().join("preso.dat"));
    let env = Env::new();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let empty = HashSet::new();
    let out = committed(
        backup_folder(
            &cat,
            &mut repo,
            &req(src.path(), &empty, VssMode::Always),
            APP,
        )
        .unwrap(),
    );
    assert!(out.vss.used);
    // Fora da cópia: o arquivo solto foi lido da pasta original; o preso
    // (em uso) ficou registrado com o motivo, nunca sumiu.
    assert_eq!(out.files, 1, "{:?}", out.skipped);
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    let s = &out.skipped[0];
    assert_eq!(s.path, "preso.dat");
    assert_eq!(s.reason, SkipReason::InUse);
    assert!(
        s.detail
            .as_deref()
            .unwrap()
            .contains("fora da cópia de sombra"),
        "{s:?}"
    );
    assert!(!s.vss_would_help());
    drop(held);
    let dest = env.base().join("r");
    restore(&cat, &repo, &out.snapshot_id, &dest);
    assert_eq!(std::fs::read(dest.join("solto.txt")).unwrap(), b"solto");
}

/// `Always` com administrador num caminho de rede (`\\localhost\C$`):
/// volume sem suporte, nada gravado.
#[test]
fn always_on_a_network_path_writes_nothing() {
    if !admin_or_skip("always_on_a_network_path") {
        return;
    }
    let env = Env::new();
    let src = source(&env);
    let local = std::fs::canonicalize(&src).unwrap();
    let local = local.to_string_lossy();
    let rest = local.trim_start_matches(r"\\?\");
    let (drive, path) = rest.split_once(':').unwrap();
    let unc = PathBuf::from(format!(r"\\localhost\{drive}${path}"));
    if std::fs::metadata(&unc).is_err() {
        eprintln!(
            "compartilhamento administrativo {unc:?} indisponível; teste sem objeto nesta máquina"
        );
        return;
    }
    let _serial = serial();
    let cat = env.catalog();
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let empty = HashSet::new();
    let err = backup_folder(&cat, &mut repo, &req(&unc, &empty, VssMode::Always), APP).unwrap_err();
    assert_eq!(err.code(), "vss.unsupported_volume", "{err}");
    assert!(list_snapshots(&cat, &repo).unwrap().is_empty());
    assert!(repo.snapshots(VerifyLevel::Quick).unwrap().is_empty());
    // Automático: segue sem cópia e diz por quê.
    let out =
        committed(backup_folder(&cat, &mut repo, &req(&unc, &empty, VssMode::Auto), APP).unwrap());
    assert!(!out.vss.used);
    assert_eq!(out.vss.not_used_code, Some("vss.unsupported_volume"));
}

#[test]
fn incremental_through_the_shadow_reuses_unchanged_files() {
    if !admin_or_skip("incremental_through_the_shadow") {
        return;
    }
    let _serial = serial();
    let env = Env::new();
    let cat = env.catalog();
    let src = source(&env);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let empty = HashSet::new();
    // Primeiro sem VSS, depois com: os mesmos caminhos, datas e tamanhos.
    let first =
        committed(backup_folder(&cat, &mut repo, &req(&src, &empty, VssMode::Never), APP).unwrap());
    let (_, base) = repo.read_snapshot(&first.snapshot_id).unwrap();
    std::fs::write(src.join("novo.txt"), b"novo").unwrap();
    let identity = panda_fs_windows::identity::identity_of(&src).unwrap();
    let inc = FolderBackup {
        base: Some(&base),
        expected_root: Some(identity),
        only_if_changed: true,
        ..req(&src, &empty, VssMode::Always)
    };
    let second = committed(backup_folder(&cat, &mut repo, &inc, APP).unwrap());
    assert!(second.vss.used);
    assert_eq!(second.files, 4);
    assert_eq!(
        second.unchanged_files, 3,
        "arquivos iguais devem ser aproveitados"
    );
    let (_, m) = repo.read_snapshot(&second.snapshot_id).unwrap();
    assert_eq!(m.source_identity, base.source_identity);
    // Sem mudanças e com VSS: nada gravado.
    let (_, base2) = repo.read_snapshot(&second.snapshot_id).unwrap();
    let again = FolderBackup {
        base: Some(&base2),
        ..inc
    };
    match backup_folder(&cat, &mut repo, &again, APP).unwrap() {
        FolderBackupResult::Unchanged { vss, files, .. } => {
            assert!(vss.used);
            assert_eq!(files, 4);
        }
        FolderBackupResult::Committed(_) => panic!("nada mudou; não devia gravar"),
    }
}
