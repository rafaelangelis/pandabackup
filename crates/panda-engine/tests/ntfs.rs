//! Manifest v4 (R24, ADR-032): permissões, fluxos alternativos e hard links
//! guardados no backup, reaproveitados no incremental e devolvidos na
//! restauração (permissões só com o pedido).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env};
use panda_engine::*;
use panda_fs_windows::identity::identity_of;
use panda_fs_windows::ntfs;
use panda_repository::format::{MANIFEST_V4, Manifest, PRESERVATION_V4};
use panda_repository::{Name, Repository, SkipReason, VerifyLevel};
use panda_restore::{RestoreReport, RestoreRequest};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn write(path: &Path, data: &[u8]) {
    std::fs::File::create(path)
        .unwrap()
        .write_all(data)
        .unwrap();
}

fn sddl(path: &Path) -> String {
    ntfs::security_sddl(&ntfs::open_for_metadata(path).unwrap()).unwrap()
}

fn links(path: &Path) -> u32 {
    ntfs::info(&ntfs::open_for_metadata(path).unwrap())
        .unwrap()
        .links
}

const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
/// Permissão explícita de leitura para Usuários (BU), além das herdadas.
const EXPLICIT: &str = "(A;;FR;;;BU)";

fn setup(env: &Env) -> PathBuf {
    let src = env.base().join("Documentos");
    std::fs::create_dir_all(src.join("Sub")).unwrap();
    let rel = src.join("relatório.txt");
    write(&rel, b"versao 1");
    write(&ntfs::stream_path(&rel, &units("Zone.Identifier")), ZONE);
    write(&src.join("original.txt"), b"mesmo arquivo");
    ntfs::create_hard_link(&src.join("outro nome.txt"), &src.join("original.txt")).unwrap();
    write(&src.join("privado.txt"), b"so para mim");
    ntfs::apply_security(&src.join("privado.txt"), &format!("D:{EXPLICIT}")).unwrap();
    write(&src.join("Sub").join("nota.txt"), b"nota");
    write(
        &ntfs::stream_path(&src.join("Sub"), &units("da pasta")),
        b"fluxo da pasta",
    );
    src
}

fn folder<'a>(
    src: &'a Path,
    base: Option<&'a Manifest>,
    none: &'a HashSet<Vec<Vec<u16>>>,
) -> FolderBackup<'a> {
    FolderBackup {
        folder: src,
        base,
        dirty: none,
        expected_root: Some(identity_of(src).unwrap()),
        only_if_changed: true,
        stop: None,
        vss: VssMode::Never,
        activity: None,
        scope: None,
    }
}

fn committed(r: FolderBackupResult) -> FolderSnapshotOutcome {
    match r {
        FolderBackupResult::Committed(o) => *o,
        other => panic!("esperava snapshot gravado: {other:?}"),
    }
}

fn restore(
    cat: &panda_catalog::Catalog,
    repo: &Repository,
    id: &str,
    dest: &Path,
    selection: Option<Vec<Name>>,
    permissions: bool,
) -> RestoreReport {
    restore_snapshot(
        cat,
        repo,
        &RestoreRequest {
            snapshot_id: id,
            destination: dest,
            selection,
            permissions,
        },
    )
    .unwrap()
}

fn entry<'m>(m: &'m Manifest, path: &[&str]) -> &'m panda_repository::Entry {
    m.entries
        .iter()
        .find(|e| e.path.iter().map(Name::display).collect::<Vec<_>>() == path)
        .unwrap()
}

#[test]
fn permissions_streams_and_hard_links_are_kept_and_restored() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    let mut repo = init_repository(&cat, &env.repo_path(), APP)
        .map(|_| open_repository(&cat, &env.repo_path()).unwrap().repo)
        .unwrap();
    let none = HashSet::new();
    let first = committed(backup_folder(&cat, &mut repo, &folder(&src, None, &none), APP).unwrap());
    assert!(first.skipped.is_empty(), "{:?}", first.skipped);
    let m = repo.read_snapshot(&first.snapshot_id).unwrap().1;
    assert_eq!(m.format_version, MANIFEST_V4);
    assert_eq!(m.preservation, PRESERVATION_V4);
    // Fluxos guardados, de arquivo e de pasta.
    let r = entry(&m, &["relatório.txt"]);
    assert_eq!(r.streams.len(), 1);
    assert_eq!(r.streams[0].name.display(), "Zone.Identifier");
    assert_eq!(r.streams[0].size, ZONE.len() as u64);
    assert_eq!(entry(&m, &["Sub"]).streams.len(), 1);
    // Hard link: o segundo nome aponta para o primeiro (ordem alfabética).
    let link = entry(&m, &["outro nome.txt"]);
    assert_eq!(
        link.hard_link.as_ref().map(|p| p[0].display()),
        Some("original.txt".to_owned())
    );
    assert!(entry(&m, &["original.txt"]).hard_link.is_none());
    // Permissões: todo item tem; a tabela não repete (o arquivo com a
    // permissão explícita tem uma própria).
    assert!(m.entries.iter().all(|e| e.security.is_some()));
    assert!(m.security_descriptors.len() < m.entries.len());
    let own = entry(&m, &["privado.txt"]).security.unwrap() as usize;
    assert!(m.security_descriptors[own].contains(EXPLICIT));
    assert!(times_changed(&m));

    // Restauração padrão: fluxos e hard link, permissões NÃO aplicadas.
    let dest = env.base().join("restaurado");
    let rep = restore(&cat, &repo, &first.snapshot_id, &dest, None, false);
    assert!(
        rep.metadata_warnings.is_empty(),
        "{:?}",
        rep.metadata_warnings
    );
    assert_eq!((rep.streams, rep.hard_links), (2, 1));
    assert!(rep.permissions_available);
    assert_eq!(rep.permissions_applied, 0);
    assert_eq!(
        std::fs::read(ntfs::stream_path(
            &dest.join("relatório.txt"),
            &units("Zone.Identifier")
        ))
        .unwrap(),
        ZONE
    );
    assert_eq!(
        std::fs::read(ntfs::stream_path(&dest.join("Sub"), &units("da pasta"))).unwrap(),
        b"fluxo da pasta"
    );
    assert_eq!(links(&dest.join("original.txt")), 2);
    assert_eq!(
        std::fs::read(dest.join("outro nome.txt")).unwrap(),
        b"mesmo arquivo"
    );
    assert!(!sddl(&dest.join("privado.txt")).contains(EXPLICIT));
    // Datas aplicadas depois dos fluxos (gravar um fluxo muda a data).
    let mtime = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(
        mtime(&dest.join("relatório.txt")),
        mtime(&src.join("relatório.txt"))
    );

    // Com o pedido: a permissão explícita volta; as herdadas vêm do destino.
    let dest2 = env.base().join("com permissoes");
    let rep = restore(&cat, &repo, &first.snapshot_id, &dest2, None, true);
    assert!(
        rep.metadata_warnings.is_empty(),
        "{:?}",
        rep.metadata_warnings
    );
    // Todos os itens menos o hard link (divide as permissões com o alvo).
    assert_eq!(rep.permissions_applied, m.entries.len() as u64 - 1);
    assert!(sddl(&dest2.join("privado.txt")).contains(EXPLICIT));

    // Só o segundo nome do hard link: vira um arquivo comum, completo.
    let dest3 = env.base().join("so o link");
    let rep = restore(
        &cat,
        &repo,
        &first.snapshot_id,
        &dest3,
        Some(vec![Name::Text("outro nome.txt".into())]),
        false,
    );
    assert_eq!((rep.files, rep.hard_links), (1, 0));
    assert_eq!(
        std::fs::read(dest3.join("outro nome.txt")).unwrap(),
        b"mesmo arquivo"
    );
    assert_eq!(links(&dest3.join("outro nome.txt")), 1);

    // Verificação completa confere os fluxos; nada do snapshot é órfão.
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    let plan = repo.gc_simulate().unwrap();
    assert!(plan.orphan_objects.is_empty(), "{:?}", plan.orphan_objects);

    // Objeto de um fluxo estragado: a verificação completa acusa, com o
    // nome do fluxo; a restauração recusa (nada publicado).
    let seg = &entry(&m, &["Sub"]).streams[0].segments[0];
    let obj = repo
        .paths()
        .object(panda_repository::Id::parse(&seg.object_id).unwrap());
    let mut bytes = std::fs::read(&obj).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    std::fs::write(&obj, bytes).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(!v.is_ok());
    assert!(format!("{v:?}").contains("da pasta"), "{v:?}");
    let dest4 = env.base().join("corrompido");
    assert!(
        restore_snapshot(
            &cat,
            &repo,
            &RestoreRequest {
                snapshot_id: &first.snapshot_id,
                destination: &dest4,
                selection: None,
                permissions: false,
            },
        )
        .is_err()
    );
    assert!(!dest4.exists());
}

fn times_changed(m: &Manifest) -> bool {
    m.entries
        .iter()
        .all(|e| e.times.is_some_and(|t| t.changed.is_some()))
}

#[test]
fn incremental_reuses_and_notices_permission_and_stream_changes() {
    let env = Env::new();
    let cat = env.catalog();
    let src = setup(&env);
    let mut repo = init_repository(&cat, &env.repo_path(), APP)
        .map(|_| open_repository(&cat, &env.repo_path()).unwrap().repo)
        .unwrap();
    let none = HashSet::new();
    let first = committed(backup_folder(&cat, &mut repo, &folder(&src, None, &none), APP).unwrap());
    let base = repo.read_snapshot(&first.snapshot_id).unwrap().1;

    // Nada mudou: nada gravado.
    match backup_folder(&cat, &mut repo, &folder(&src, Some(&base), &none), APP).unwrap() {
        FolderBackupResult::Unchanged { files, .. } => assert_eq!(files, 5),
        other => panic!("{other:?}"),
    }

    // Só a permissão mudou (a data de modificação não muda): o backup
    // percebe, grava a permissão nova e não relê o conteúdo.
    std::thread::sleep(std::time::Duration::from_millis(20));
    ntfs::apply_security(&src.join("original.txt"), "D:(A;;FR;;;BU)").unwrap();
    let second =
        committed(backup_folder(&cat, &mut repo, &folder(&src, Some(&base), &none), APP).unwrap());
    assert_eq!(second.unchanged_files, 5, "conteúdo reaproveitado");
    assert_eq!(second.commit.bytes_read, 0, "nada relido");
    let m2 = repo.read_snapshot(&second.snapshot_id).unwrap().1;
    let sd = entry(&m2, &["original.txt"]).security.unwrap() as usize;
    assert!(m2.security_descriptors[sd].contains(EXPLICIT));
    // O hard link vê a mesma permissão (é o mesmo arquivo).
    let sd_link = entry(&m2, &["outro nome.txt"]).security.unwrap() as usize;
    assert_eq!(
        m2.security_descriptors[sd],
        m2.security_descriptors[sd_link]
    );

    // Fluxo novo (muda a data de modificação): o conteúdo é relido e
    // reaproveitado no repositório; o fluxo novo entra.
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(
        &ntfs::stream_path(&src.join("Sub").join("nota.txt"), &units("Zone.Identifier")),
        ZONE,
    );
    let third =
        committed(backup_folder(&cat, &mut repo, &folder(&src, Some(&m2), &none), APP).unwrap());
    let m3 = repo.read_snapshot(&third.snapshot_id).unwrap().1;
    assert_eq!(entry(&m3, &["Sub", "nota.txt"]).streams.len(), 1);
    assert_eq!(
        entry(&m3, &["Sub", "nota.txt"]).content_hash,
        entry(&m2, &["Sub", "nota.txt"]).content_hash
    );
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
}

#[test]
fn a_stream_the_format_cannot_keep_is_recorded_not_dropped_silently() {
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem");
    std::fs::create_dir_all(&src).unwrap();
    let f = src.join("a.txt");
    write(&f, b"conteudo");
    // Nome de fluxo que o NTFS aceita mas o formato recusa ("*").
    std::fs::write(ntfs::stream_path(&f, &units("a*b")), b"x").unwrap();
    let mut repo = init_repository(&cat, &env.repo_path(), APP)
        .map(|_| open_repository(&cat, &env.repo_path()).unwrap().repo)
        .unwrap();
    let none = HashSet::new();
    let out = committed(backup_folder(&cat, &mut repo, &folder(&src, None, &none), APP).unwrap());
    assert_eq!(out.files, 1, "o conteúdo foi copiado");
    assert_eq!(out.skipped.len(), 1);
    assert_eq!(out.skipped[0].reason, SkipReason::MetadataUnreadable);
    assert!(out.skipped[0].detail.as_deref().unwrap().contains("a*b"));
    let dest = env.base().join("r");
    let rep = restore(&cat, &repo, &out.snapshot_id, &dest, None, false);
    assert_eq!(rep.metadata_missing.len(), 1);
    assert!(rep.previous_version.is_empty() && rep.not_in_backup.is_empty());
    assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"conteudo");
}
