//! Destino "pasta": suíte de conformidade em disco local e em pasta de
//! rede (`\\localhost\C$`, exige administrador: roda no CI), falhas de
//! conexão e de mídia injetadas, links plantados na cópia.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use panda_fs_windows::vss::test_support::admin_or_skip;
use panda_storage::folder::{PutFault, TEMP_SUFFIX};
use panda_storage::{FolderProvider, Key, Medium, PutOutcome, StorageError, StorageProvider};
use std::path::{Path, PathBuf};
use std::process::Command;

fn key(s: &str) -> Key {
    Key::new(s).unwrap()
}

fn temps(root: &Path) -> Vec<String> {
    match std::fs::read_dir(root.join("tmp")) {
        Ok(rd) => rd
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn local_folder_passes_the_conformance_suite() {
    let dir = tempfile::tempdir().unwrap();
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    assert_eq!(p.medium(), Medium::Fixed);
    panda_storage::conformance::run(&p, "tmp");
}

/// Mesma suíte numa pasta de rede de verdade (SMB, pelo compartilhamento
/// administrativo da própria máquina).
#[test]
fn network_folder_passes_the_conformance_suite() {
    if !admin_or_skip("network_folder_passes_the_conformance_suite") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let unc = unc_of(dir.path());
    let p = FolderProvider::new(&unc, "tmp").unwrap();
    assert_eq!(p.medium(), Medium::Network, "{unc:?}");
    panda_storage::conformance::run(&p, "tmp");
    // Gravado pela rede, visto no disco local igual.
    let k = key("via-rede/arquivo");
    p.put_new(&k, b"pela rede").unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("via-rede").join("arquivo")).unwrap(),
        b"pela rede"
    );
}

/// `C:\x\y` → `\\localhost\C$\x\y`.
pub fn unc_of(local: &Path) -> PathBuf {
    let full = std::fs::canonicalize(local).unwrap();
    let s = full.to_string_lossy();
    let rest = s.trim_start_matches(r"\\?\");
    let (drive, path) = rest.split_once(':').unwrap();
    PathBuf::from(format!(r"\\localhost\{drive}${path}"))
}

#[test]
fn interrupted_upload_leaves_only_a_temporary_that_is_cleaned_later() {
    let dir = tempfile::tempdir().unwrap();
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    let k = key("objects/ab/obj");
    p.set_fault(Some(PutFault::DisconnectAt(1)));
    match p.put_new(&k, &[1u8; 1000]) {
        Err(e @ StorageError::Unavailable(_)) => assert!(e.is_transient()),
        r => panic!("{r:?}"),
    }
    // Nada com o nome final; o temporário parcial ficou (como numa queda).
    assert_eq!(p.head(&k).unwrap(), None);
    let left = temps(dir.path());
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].ends_with(TEMP_SUFFIX));
    // Retomada: limpa o temporário e grava.
    p.set_fault(None);
    assert_eq!(p.clean_temp().unwrap(), 1);
    assert!(temps(dir.path()).is_empty());
    assert_eq!(p.put_new(&k, &[1u8; 1000]).unwrap(), PutOutcome::Created);
    assert_eq!(
        p.put_new(&k, &[1u8; 1000]).unwrap(),
        PutOutcome::AlreadyIdentical
    );
}

#[test]
fn content_that_comes_back_different_is_never_published() {
    let dir = tempfile::tempdir().unwrap();
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    let k = key("objects/ab/obj");
    p.set_fault(Some(PutFault::CorruptAt(1)));
    match p.put_new(&k, b"conteudo") {
        Err(StorageError::VerifyFailed(_)) => {}
        r => panic!("{r:?}"),
    }
    assert_eq!(
        p.head(&k).unwrap(),
        None,
        "conteúdo errado não pode ganhar o nome final"
    );
    assert!(temps(dir.path()).is_empty(), "temporário apagado");
    // Também na substituição de arquivo mutável: o anterior fica.
    let s = key("keys/password");
    p.set_fault(None);
    p.put_replace(&s, b"fatia-antiga").unwrap();
    p.set_fault(Some(PutFault::CorruptAt(1)));
    assert!(matches!(
        p.put_replace(&s, b"fatia-nova"),
        Err(StorageError::VerifyFailed(_))
    ));
    assert_eq!(p.get(&s, 100).unwrap(), b"fatia-antiga");
}

/// Servidor que confirma o que não gravou: o nome final aparece com outro
/// tamanho depois de publicado. Acusado, nunca contado como gravado.
#[test]
fn a_published_file_that_comes_back_truncated_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    p.set_fault(Some(PutFault::ShrinkAfterPublish(1)));
    match p.put_new(&key("objects/ab/obj"), b"conteudo") {
        Err(e @ StorageError::VerifyFailed(_)) => assert_eq!(e.code(), "destination.verify_failed"),
        r => panic!("{r:?}"),
    }
}

/// Junção no lugar de `tmp`: a limpeza dos temporários não sai da cópia.
#[test]
fn temp_cleanup_never_follows_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join(format!("x{TEMP_SUFFIX}"));
    std::fs::write(&victim, b"de outra pessoa").unwrap();
    let st = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(dir.path().join("tmp"))
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(st.status.success());
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    assert!(matches!(p.clean_temp(), Err(StorageError::ReparsePoint(_))));
    assert!(victim.is_file(), "nada apagado fora da cópia");
    // E a raiz lista a junção (quem confere se a pasta está vazia a vê).
    let (_, dirs) = p.list_root().unwrap();
    assert_eq!(dirs, vec!["tmp".to_owned()]);
}

#[test]
fn missing_folder_and_missing_drive_are_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let gone = FolderProvider::new(dir.path().join("sumiu"), "tmp").unwrap();
    assert!(matches!(gone.check(), Err(StorageError::RootMissing)));
    // Pasta-mãe inexistente: não cria o caminho inteiro.
    let deep = FolderProvider::new(dir.path().join("a").join("b"), "tmp").unwrap();
    assert!(deep.create_root().is_err());
    assert!(!dir.path().join("a").exists());
    gone.create_root().unwrap();
    gone.check().unwrap();
    let free = ('D'..='Z')
        .rev()
        .map(|c| format!("{c}:\\"))
        .find(|r| panda_fs_windows::medium::medium_of(Path::new(r)) == Medium::Unavailable);
    let Some(root) = free else {
        eprintln!("nenhuma letra de unidade livre; parte do teste sem objeto");
        return;
    };
    let p = FolderProvider::new(Path::new(&root).join("backup"), "tmp").unwrap();
    match p.check() {
        Err(e @ StorageError::Unavailable(_)) => {
            assert_eq!(e.code(), "destination.unavailable");
            assert!(e.is_transient());
        }
        r => panic!("{r:?}"),
    }
}

/// Uma junção plantada dentro da cópia desviaria gravações para fora dela.
#[test]
fn links_planted_in_the_copy_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path().join("copia");
    std::fs::create_dir(&root).unwrap();
    let st = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(root.join("objects"))
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stdout)
    );
    let p = FolderProvider::new(&root, "tmp").unwrap();
    match p.put_new(&key("objects/ab/obj"), b"x") {
        Err(e @ StorageError::ReparsePoint(_)) => assert_eq!(e.code(), "destination.reparse_point"),
        r => panic!("{r:?}"),
    }
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        0,
        "nada gravado fora"
    );
    // A própria raiz como junção também é recusada.
    let link = dir.path().join("raiz-link");
    let st = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(st.status.success());
    let p = FolderProvider::new(&link, "tmp").unwrap();
    assert!(matches!(p.check(), Err(StorageError::ReparsePoint(_))));
}

/// Outro arquivo aparece com o nome final logo antes da publicação (corrida
/// com outro envio): conflito, nada sobrescrito, temporário apagado.
#[test]
fn a_file_that_appears_just_before_publishing_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let p = FolderProvider::new(dir.path(), "tmp").unwrap();
    p.set_fault(Some(PutFault::PlantBeforePublish(1)));
    match p.put_new(&key("objects/ab/obj"), b"conteudo") {
        Err(e @ StorageError::Conflict(_)) => assert_eq!(e.code(), "destination.conflict"),
        r => panic!("{r:?}"),
    }
    assert_eq!(
        p.get(&key("objects/ab/obj"), 100).unwrap(),
        b"conteudo\xff".to_vec()
    );
    assert!(p.list(&key("tmp")).unwrap().is_empty());
}
