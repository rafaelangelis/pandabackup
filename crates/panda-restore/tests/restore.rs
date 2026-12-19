//! Restauração: ida e volta, seleção, recusas, corrupção e falhas.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use panda_repository::{EntryMeta, FaultAction, Repository, SkipReason, VerifyLevel};
use panda_restore::*;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

fn req<'a>(id: &'a str, dest: &'a Path) -> RestoreRequest<'a> {
    RestoreRequest {
        snapshot_id: id,
        destination: dest,
        selection: None,
        permissions: false,
    }
}

fn attrs(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().file_attributes() & 0x7
}

#[test]
fn phase_2_repository_v1_still_lists_verifies_and_restores() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_fixture(&root);
    let (repo, _) = Repository::open(&root).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.snapshots.len(), 1);
    assert_eq!(v.snapshots[0].manifest_version, Some(1));
    assert_eq!(v.snapshots[0].content_bytes_verified, 21 + 10_240);

    let id = v.snapshots[0].snapshot_id.clone();
    let dest = dir.path().join("restaurado");
    let r = restore(&repo, &req(&id, &dest)).unwrap();
    assert_eq!(r.manifest_version, 1);
    assert_eq!((r.files, r.directories), (3, 0));
    assert_eq!(r.bytes_verified, 21 + 10_240);
    assert!(r.not_in_backup.is_empty() && r.metadata_warnings.is_empty());
    assert_eq!(
        std::fs::read(dest.join("relatório.txt")).unwrap(),
        "conteúdo da Fase 2\r\n".as_bytes()
    );
    assert_eq!(std::fs::read(dest.join("vazio.bin")).unwrap(), b"");
    let expected: Vec<u8> = (0..40).flat_map(|_| 0u8..=255).collect();
    assert_eq!(std::fs::read(dest.join("日本語 ✓.dat")).unwrap(), expected);
}

#[test]
fn v2_snapshot_roundtrips_content_folders_dates_and_attributes() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sample_snapshot(&mut repo);
    let dest = dir.path().join("restaurado");
    let r = restore(&repo, &req(&id, &dest)).unwrap();
    assert_eq!((r.files, r.directories), (3, 3));
    assert_eq!(r.bytes_verified, 4 + 9 * 1024 * 1024 + 5);
    assert!(r.metadata_warnings.is_empty(), "{:?}", r.metadata_warnings);
    let skipped: Vec<_> = r.not_in_backup.iter().map(|s| s.reason).collect();
    assert_eq!(skipped, vec![SkipReason::Link, SkipReason::InUse]);

    assert_eq!(std::fs::read(dest.join(r"docs\a.txt")).unwrap(), b"alfa");
    assert_eq!(
        std::fs::read(dest.join(r"docs\sub\grande.bin")).unwrap(),
        pattern(9 * 1024 * 1024 + 5, 3)
    );
    assert_eq!(std::fs::read(dest.join("raiz.txt")).unwrap(), b"");
    assert!(dest.join("vazia").is_dir());
    assert_eq!(std::fs::read_dir(dest.join("vazia")).unwrap().count(), 0);

    let m = std::fs::metadata(dest.join(r"docs\a.txt")).unwrap();
    assert_eq!(m.last_write_time(), T_FILE.modified);
    assert_eq!(m.creation_time(), T_FILE.created);
    let m = std::fs::metadata(dest.join("docs")).unwrap();
    assert_eq!(
        m.last_write_time(),
        T_DIR.modified,
        "data da pasta aplicada por último"
    );
    assert_eq!(m.creation_time(), T_DIR.created);
    assert_eq!(attrs(&dest.join(r"docs\a.txt")), 0x1);
    assert_eq!(attrs(&dest.join("docs")), 0x2);
    assert_eq!(attrs(&dest.join("raiz.txt")), 0);

    // Nenhuma pasta parcial sobrou.
    assert!(partial_folders_near(&dest).is_empty());
    clear_readonly(&dest);
}

#[test]
fn selection_restores_a_folder_or_a_file_with_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sample_snapshot(&mut repo);

    let dest = dir.path().join("so-sub");
    let r = restore(
        &repo,
        &RestoreRequest {
            selection: Some(names(&["DOCS", "sub"])),
            permissions: false,
            ..req(&id, &dest)
        },
    )
    .unwrap();
    assert_eq!((r.files, r.directories), (1, 1));
    assert!(dest.join(r"sub\grande.bin").is_file());
    assert!(!dest.join("a.txt").exists());

    let dest = dir.path().join("so-arquivo");
    let r = restore(
        &repo,
        &RestoreRequest {
            selection: Some(names(&["docs", "a.txt"])),
            permissions: false,
            ..req(&id, &dest)
        },
    )
    .unwrap();
    assert_eq!((r.files, r.directories), (1, 0));
    assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"alfa");
    // Só os itens não copiados de dentro da seleção são listados.
    assert!(r.not_in_backup.is_empty());
    clear_readonly(&dest);

    let dest = dir.path().join("nada");
    let err = restore(
        &repo,
        &RestoreRequest {
            selection: Some(names(&["inexistente"])),
            permissions: false,
            ..req(&id, &dest)
        },
    )
    .unwrap_err();
    assert_eq!(err.error.code(), "restore.not_in_snapshot");
    assert!(err.partial_folder.is_none());
    assert!(!dest.exists());
}

#[test]
fn destination_is_never_overwritten_and_bad_destinations_create_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sample_snapshot(&mut repo);

    // Existe (mesmo vazia).
    let existing = dir.path().join("existe");
    std::fs::create_dir(&existing).unwrap();
    let err = restore(&repo, &req(&id, &existing)).unwrap_err();
    assert_eq!(err.error.code(), "restore.destination_exists");
    assert_eq!(std::fs::read_dir(&existing).unwrap().count(), 0);
    // Arquivo com o nome do destino.
    let file = dir.path().join("arquivo");
    std::fs::write(&file, b"meu").unwrap();
    assert_eq!(
        restore(&repo, &req(&id, &file)).unwrap_err().error.code(),
        "restore.destination_exists"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"meu");
    // Pasta de cima inexistente.
    let deep = dir.path().join(r"nao\existe");
    assert_eq!(
        restore(&repo, &req(&id, &deep)).unwrap_err().error.code(),
        "restore.destination_parent_missing"
    );
    // Dentro do repositório.
    let inside = root.join("restaurado");
    assert_eq!(
        restore(&repo, &req(&id, &inside)).unwrap_err().error.code(),
        "restore.destination_inside_repository"
    );
    assert!(!inside.exists());
    // Snapshot inexistente.
    let dest = dir.path().join("novo");
    assert_eq!(
        restore(&repo, &req("00000000-0000-4000-8000-000000000000", &dest))
            .unwrap_err()
            .error
            .code(),
        "repo.snapshot_not_found"
    );
    let partials: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(PARTIAL_SUFFIX))
        .collect();
    assert!(partials.is_empty(), "{partials:?}");
}

fn object_of(repo: &Repository, id: &str, path: &[&str]) -> std::path::PathBuf {
    let (_, m) = repo.read_snapshot(id).unwrap();
    let e = m.entries.iter().find(|e| e.path == names(path)).unwrap();
    repo.paths()
        .object(panda_repository::Id::parse(&e.segments[0].object_id).unwrap())
}

#[test]
fn degraded_snapshot_is_refused_before_creating_anything() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sample_snapshot(&mut repo);
    std::fs::remove_file(object_of(&repo, &id, &["docs", "a.txt"])).unwrap();
    let dest = dir.path().join("restaurado");
    let err = restore(&repo, &req(&id, &dest)).unwrap_err();
    assert_eq!(err.error.code(), "restore.snapshot_degraded");
    assert!(err.partial_folder.is_none());
    assert!(!dest.exists());
    assert!(partial_folders_near(&dest).is_empty());
}

#[test]
fn corruption_found_while_restoring_never_publishes_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = sample_snapshot(&mut repo);
    // Mesmo tamanho: a conferência rápida não vê; a restauração vê.
    let obj = object_of(&repo, &id, &["docs", "sub", "grande.bin"]);
    let mut b = std::fs::read(&obj).unwrap();
    b[1000] ^= 0x40;
    std::fs::write(&obj, b).unwrap();

    let dest = dir.path().join("restaurado");
    let err = restore(&repo, &req(&id, &dest)).unwrap_err();
    assert_eq!(err.error.code(), "repo.object_corrupt");
    assert!(!dest.exists(), "destino não pode aparecer");
    let partial = err.partial_folder.unwrap();
    assert!(partial.is_dir(), "pasta parcial fica para o usuário");
    assert_eq!(partial_folders_near(&dest), vec![partial.clone()]);
    // O que já tinha sido gravado na parcial está certo.
    assert_eq!(std::fs::read(partial.join(r"docs\a.txt")).unwrap(), b"alfa");
    clear_readonly(&partial);
}

#[test]
fn injected_failure_at_each_point_publishes_only_complete_restores() {
    for point in RestorePoint::ALL {
        let dir = tempfile::tempdir().unwrap();
        let root = new_repo(dir.path());
        let (mut repo, _) = Repository::open(&root).unwrap();
        let id = sample_snapshot(&mut repo);
        let dest = dir.path().join("restaurado");
        // No segundo arquivo, com o primeiro já gravado.
        let skip = u32::from(point == RestorePoint::FileWritten);
        let err = restore_with_fault(
            &repo,
            &req(&id, &dest),
            RestoreFault {
                point,
                skip,
                action: FaultAction::Error,
            },
        )
        .unwrap_err();
        assert_eq!(err.error.code(), "restore.fault_injected", "{point:?}");
        if point == RestorePoint::Published {
            assert!(dest.is_dir(), "{point:?}: já publicado");
            assert!(err.partial_folder.is_none(), "{point:?}");
        } else {
            assert!(!dest.exists(), "{point:?}: destino incompleto publicado");
            assert!(err.partial_folder.unwrap().is_dir(), "{point:?}");
        }
        // O repositório não foi tocado e uma nova restauração funciona.
        assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok(), "{point:?}");
        let dest2 = dir.path().join("de-novo");
        restore(&repo, &req(&id, &dest2)).unwrap();
        clear_readonly(dir.path());
    }
}

#[test]
fn unicode_long_names_and_long_paths_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = common::uuid_v4();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    // 6 níveis de pastas com nomes longos: caminho final > 260 caracteres.
    let mut path = Vec::new();
    for i in 0..6 {
        path.push(panda_repository::Name::Text(format!(
            "{i}-{}",
            "ç".repeat(60)
        )));
        w.add_directory(path.clone(), EntryMeta::basic(None, None, None))
            .unwrap();
    }
    let long_name = format!("{}.txt", "x".repeat(251));
    let tricky = [
        long_name.as_str(),
        "emoji 🐼✓.txt",
        "日本語のファイル.txt",
        "e\u{301}acute-combinado.txt",
        "espaço inicial e final .txt",
    ];
    for (i, n) in tricky.iter().enumerate() {
        let mut p = path.clone();
        p.push(panda_repository::Name::Text((*n).into()));
        w.add_file(p, &mut format!("conteúdo {i}").as_bytes())
            .unwrap();
    }
    // Surrogate isolado (válido no NTFS, inválido em UTF-8).
    let mut p = path.clone();
    p.push(panda_repository::Name::from_utf16(&[0x61, 0xD800, 0x62]));
    w.add_file(p, &mut &b"wtf16"[..]).unwrap();
    w.commit().unwrap();

    let dest = dir.path().join("restaurado");
    let r = restore(&repo, &req(&id, &dest)).unwrap();
    assert_eq!((r.files, r.directories), (6, 6));
    let mut deep = dest.clone();
    for n in &path {
        deep.push(n.to_os());
    }
    assert!(deep.as_os_str().len() > 400);
    for (i, n) in tricky.iter().enumerate() {
        assert_eq!(
            std::fs::read(deep.join(n)).unwrap(),
            format!("conteúdo {i}").as_bytes(),
            "{n}"
        );
    }
    let lone = panda_repository::Name::from_utf16(&[0x61, 0xD800, 0x62]).to_os();
    assert_eq!(std::fs::read(deep.join(lone)).unwrap(), b"wtf16");
}

#[test]
fn phase_12_repository_v3_still_verifies_and_restores_content_only() {
    // Gravado pelo binário da Fase 12c2 (commit bfaff1e, manifest v3, formato
    // 3 cifrado) de uma pasta COM fluxo alternativo, hard link e permissão
    // explícita: o v3 guardava só conteúdo, datas e atributos, e é isso que
    // volta (R24, ADR-032). Ver tests/fixtures/README.md.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_named_fixture("repo-v3-fase12", &root);
    let creds = panda_repository::Credentials::password("senha-fixture-fase12");
    let (repo, _) = Repository::open_with(&root, &creds).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.snapshots.len(), 1);
    assert_eq!(v.snapshots[0].manifest_version, Some(3));
    let id = "fbda6eb3-7cb8-46bd-a916-4fa6d7acecef";
    for permissions in [false, true] {
        let dest = dir.path().join(format!("r-{permissions}"));
        let r = restore(
            &repo,
            &RestoreRequest {
                permissions,
                ..req(id, &dest)
            },
        )
        .unwrap();
        assert_eq!(r.manifest_version, 3);
        assert_eq!((r.files, r.directories), (5, 1));
        assert_eq!((r.streams, r.hard_links, r.permissions_applied), (0, 0, 0));
        assert!(!r.permissions_available);
        assert!(r.metadata_warnings.is_empty(), "{:?}", r.metadata_warnings);
        assert_eq!(
            std::fs::read(dest.join("relatório.txt")).unwrap(),
            "versão da Fase 12\r\n".as_bytes()
        );
        // Sem o fluxo e sem o hard link: o v3 não os guardava.
        assert!(std::fs::metadata(dest.join("relatório.txt:Zone.Identifier")).is_err());
        let h = panda_fs_windows::ntfs::open_for_metadata(&dest.join("link.txt")).unwrap();
        assert_eq!(panda_fs_windows::ntfs::info(&h).unwrap().links, 1);
        assert_eq!(
            std::fs::read(dest.join("link.txt")).unwrap(),
            b"mesmo arquivo"
        );
        assert_eq!(
            std::fs::read(dest.join("Sub").join("nota.txt")).unwrap(),
            b"nota"
        );
    }
}

#[test]
fn phase_14c_repository_v4_with_packs_still_verifies_and_restores() {
    // Gravado pelo binário da Fase 14c (formato 4: pedaços em pacotes,
    // manifest v4) com dois snapshots de uma pasta com fluxo alternativo,
    // nome Unicode, 30 arquivos pequenos e um de 300 000 bytes. Ver
    // tests/fixtures/README.md.
    packed_fixture(
        "repo-v4-fase14c",
        "senha-fixture-fase14c",
        4,
        "aec18d94-4030-497b-9a50-0c50c07644e9",
        "e4479014-382e-4906-9297-0315abd816f4",
    );
}

#[test]
fn r140_repository_v5_with_padme_still_verifies_and_restores() {
    // Gravado pelo binário do R140 (formato 5: tabela da chave e Padmé)
    // com as mesmas duas versões da pasta do `repo-v4-fase14c`. Ver
    // tests/fixtures/README.md.
    packed_fixture(
        "repo-v5-r140",
        "senha-fixture-r140",
        5,
        "52334754-c93b-4144-8591-75aab1d60a39",
        "8edfb734-1535-4828-b2a4-646490d386a7",
    );
}

/// Repositório de exemplo com pacotes (formatos 4 e 5) e as duas versões
/// da pasta `Documentos` da Fase 14c.
fn packed_fixture(name: &str, password: &str, format: u16, first: &str, second: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_named_fixture(name, &root);
    let creds = panda_repository::Credentials::password(password);
    let (repo, _) = Repository::open_with(&root, &creds).unwrap();
    assert_eq!(repo.format_version(), format);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(
        (v.snapshots.len(), v.stored_packs, v.index_files),
        (2, 2, 2)
    );
    assert!(v.snapshots.iter().all(|s| s.manifest_version == Some(4)));
    let audit = repo.nonce_audit().unwrap();
    assert!(audit.duplicates.is_empty() && audit.unreadable.is_empty());
    // BLAKE3 do `dados.bin` original (300 000 bytes pseudoaleatórios).
    let big = "407d4ca3b1394a22a9c0fe5047521998fc5b2ed65c12e60166b2488d8e9911d6";
    for (id, report) in [
        (first, "versão 1 da Fase 14c\r\n"),
        (second, "versão 2 da Fase 14c, maior\r\n"),
    ] {
        let dest = dir.path().join(id);
        let r = restore(&repo, &req(id, &dest)).unwrap();
        assert_eq!(r.manifest_version, 4);
        assert_eq!(
            std::fs::read(dest.join("relatório.txt")).unwrap(),
            report.as_bytes()
        );
        // O fluxo só existia no 1º: o arquivo foi regravado (substituído)
        // antes do 2º.
        let stream = std::fs::read(dest.join("relatório.txt:Zone.Identifier"));
        if id == first {
            assert_eq!(stream.unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        } else {
            assert!(stream.is_err());
        }
        let data = std::fs::read(dest.join("dados.bin")).unwrap();
        assert_eq!(
            (
                data.len(),
                blake3::hash(&data).to_hex().to_string().as_str()
            ),
            (300_000, big)
        );
        assert_eq!(
            std::fs::read(dest.join("Sub").join("nota.txt")).unwrap(),
            b"nota"
        );
        for i in 0..30 {
            assert_eq!(
                std::fs::read(dest.join("Sub").join(format!("p{i:02}.txt"))).unwrap(),
                format!("pequeno {i} ").repeat(i + 1).as_bytes()
            );
        }
        let japanese = dest.join("日本語 ✓.txt");
        let new = dest.join("novo.txt");
        if id == first {
            assert_eq!(std::fs::read(&japanese).unwrap(), "japonês".as_bytes());
            assert!(!new.exists());
        } else {
            assert!(!japanese.exists());
            assert_eq!(std::fs::read(&new).unwrap(), b"novo");
        }
    }
}

#[test]
fn phase_3_repository_v2_still_lists_verifies_and_restores() {
    // Gravado pelo binário da Fase 3 (commit 694e664): dois snapshots da
    // mesma pasta, com subpasta, pasta vazia, nomes Unicode e uma junction
    // (não copiada). Ver tests/fixtures/README.md.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_named_fixture("repo-v2-fase3", &root);
    let (repo, _) = Repository::open(&root).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.snapshots.len(), 2);
    assert!(v.snapshots.iter().all(|s| s.manifest_version == Some(2)));
    let first = "ba9564e7-cf16-4689-ae73-53eba4d72e69";
    let second = "d852b9b8-1574-4647-a04d-2487bdb0ee8b";
    let foto: Vec<u8> = (0..4).flat_map(|_| 0u8..=255).collect();

    let dest = dir.path().join("r1");
    let r = restore(&repo, &req(first, &dest)).unwrap();
    assert_eq!(r.manifest_version, 2);
    assert_eq!((r.files, r.directories), (3, 2));
    assert_eq!(r.not_in_backup.len(), 1);
    assert_eq!(r.not_in_backup[0].reason, SkipReason::Link);
    assert!(r.metadata_warnings.is_empty());
    assert_eq!(
        std::fs::read(dest.join("relatório.txt")).unwrap(),
        "versão 1\r\n".as_bytes()
    );
    assert_eq!(
        std::fs::read(dest.join("Fotos 2024").join("foto.bin")).unwrap(),
        foto
    );
    assert_eq!(
        std::fs::read(dest.join("日本語 ✓.txt")).unwrap(),
        "japonês".as_bytes()
    );
    assert!(dest.join("vazia").is_dir());
    assert!(!dest.join("atalho").exists());

    let dest = dir.path().join("r2");
    let r = restore(&repo, &req(second, &dest)).unwrap();
    assert_eq!((r.files, r.directories), (3, 2));
    assert_eq!(
        std::fs::read(dest.join("relatório.txt")).unwrap(),
        "versão 2 da Fase 3\r\n".as_bytes()
    );
    assert_eq!(std::fs::read(dest.join("novo.txt")).unwrap(), b"novo");
    assert!(!dest.join("日本語 ✓.txt").exists());
}

/// Nomes que o Windows trata de forma especial fora da forma `\\?\`
/// (dispositivos, ponto ou espaço no fim): restaurados como arquivos com
/// esse nome, sem travar no console nem sumir no "NUL" (revisão 13c).
#[test]
fn reserved_device_names_and_trailing_dots_are_plain_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = new_repo(dir.path());
    let (mut repo, _) = Repository::open(&root).unwrap();
    let id = common::uuid_v4();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    let names = ["CON", "nul.txt", "COM1", "aux", "fim.", "fim ", "x"];
    for (i, n) in names.iter().enumerate() {
        w.add_file(
            vec![panda_repository::Name::Text((*n).into())],
            &mut format!("conteúdo {i}").as_bytes(),
        )
        .unwrap();
    }
    w.commit().unwrap();
    let dest = dir.path().join("restaurado");
    let r = restore(&repo, &req(&id, &dest)).unwrap();
    assert_eq!(r.files, names.len() as u64);
    let verbatim = std::path::PathBuf::from(format!(r"\\?\{}", dest.display()));
    for (i, n) in names.iter().enumerate() {
        assert_eq!(
            std::fs::read(verbatim.join(n)).unwrap(),
            format!("conteúdo {i}").as_bytes(),
            "{n}"
        );
    }
}
