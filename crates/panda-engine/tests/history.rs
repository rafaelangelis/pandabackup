//! Versões por arquivo e linha do tempo (aceite da Fase 5): recuperar a
//! versão escolhida sem alterar o original; exclusões não eliminam versões
//! antigas. Arquivos reais, snapshots reais, restaurações reais.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{APP, Env, catalog_at};
use panda_catalog::{Catalog, ChangeKind};
use panda_engine::history::{
    FileHistory, deleted_files, file_history, folder_timeline, resolve_source_path, restore_version,
};
use panda_engine::*;
use panda_fs_windows::identity::identity_of;
use panda_repository::Repository;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

struct Hist {
    env: Env,
    cat: Catalog,
    repo: Repository,
    src: PathBuf,
}

impl Hist {
    fn new() -> Self {
        let env = Env::new();
        let cat = env.catalog();
        init_repository(&cat, &env.repo_path(), APP).unwrap();
        let repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
        let src = env.base().join("origem");
        Self {
            env,
            cat,
            repo,
            src,
        }
    }

    fn write(&self, rel: &str, data: &[u8]) {
        let p = self.src.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(p, data).unwrap();
    }

    /// Backup completo da pasta (cada um vira um snapshot da mesma linha).
    fn snap(&mut self) -> String {
        create_snapshot_from_folder(&self.cat, &mut self.repo, &self.src, APP)
            .unwrap()
            .snapshot_id
    }

    fn history(&self, rel: &str) -> FileHistory {
        let r = resolve_source_path(&self.cat, self.repo.id(), &self.src.join(rel))
            .unwrap()
            .expect("caminho na linha do tempo");
        file_history(&self.cat, r).unwrap()
    }

    fn kinds(&self, rel: &str) -> Vec<ChangeKind> {
        self.history(rel)
            .entries
            .iter()
            .map(|e| e.row.change.change)
            .collect()
    }

    /// Restaura a versão `n` de `rel` numa pasta nova e devolve o arquivo.
    fn restore(&self, rel: &str, n: u32, dest: &str) -> PathBuf {
        let h = self.history(rel);
        let v = h.version(n).expect("versão existe");
        let dest = self.env.base().join(dest);
        restore_version(&self.cat, &self.repo, v, &dest).unwrap();
        let name = Path::new(&v.path).file_name().unwrap();
        dest.join(name)
    }
}

/// Conteúdo, data de modificação, atributos e ID: o "original intacto".
fn fingerprint(p: &Path) -> (Vec<u8>, u64, u32, u128) {
    let m = std::fs::symlink_metadata(p).unwrap();
    (
        std::fs::read(p).unwrap(),
        m.last_write_time(),
        m.file_attributes(),
        identity_of(p).unwrap().file_id,
    )
}

fn set_hidden(p: &Path, hidden: bool) {
    let out = std::process::Command::new("attrib")
        .arg(if hidden { "+h" } else { "-h" })
        .arg(p)
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn each_version_restores_exactly_and_the_original_is_untouched() {
    let mut h = Hist::new();
    h.write("relatório.txt", b"versao 1");
    h.write("outro.txt", b"fica igual");
    h.snap();
    h.write("relatório.txt", b"versao 2, maior");
    h.snap();
    set_hidden(&h.src.join("relatório.txt"), true);
    h.snap();
    set_hidden(&h.src.join("relatório.txt"), false);
    h.write("relatório.txt", b"versao 3");
    let last = h.snap();
    // Snapshot sem mudança nenhuma não gera entrada.
    h.snap();

    assert_eq!(
        h.kinds("relatório.txt"),
        // Mostrar de novo + alterar no mesmo intervalo = um "alterado".
        [
            ChangeKind::Added,
            ChangeKind::Modified,
            ChangeKind::Metadata,
            ChangeKind::Modified
        ]
    );
    let hist = h.history("relatório.txt");
    assert!(hist.exists_now);
    assert_eq!(hist.versions().count(), 4);
    assert!(hist.entries.iter().all(|e| e.restorable));
    assert_eq!(hist.version(4).unwrap().row.snapshot_id, last);
    // Arquivo sem mudança: só a entrada de quando apareceu.
    assert_eq!(h.kinds("outro.txt"), [ChangeKind::Added]);
    // Busca sem diferenciar maiúsculas.
    assert_eq!(h.kinds("RELATÓRIO.TXT").len(), 4);

    let original = h.src.join("relatório.txt");
    let before = fingerprint(&original);
    for (n, dest, want) in [
        (1, "r1", &b"versao 1"[..]),
        (2, "r2", b"versao 2, maior"),
        (3, "r3", b"versao 2, maior"),
        (4, "r4", b"versao 3"),
    ] {
        let got = h.restore("relatório.txt", n, dest);
        assert_eq!(std::fs::read(&got).unwrap(), want, "versão {n}");
        // Só o arquivo pedido, com o nome dele.
        assert_eq!(std::fs::read_dir(got.parent().unwrap()).unwrap().count(), 1);
    }
    // A versão 3 restaura também o atributo daquela época.
    let r3 = h.env.base().join("r3").join("relatório.txt");
    assert_ne!(std::fs::metadata(&r3).unwrap().file_attributes() & 0x2, 0);
    assert_eq!(fingerprint(&original), before, "original intacto");
}

#[test]
fn deleting_keeps_old_versions_and_recreating_continues_the_line() {
    let mut h = Hist::new();
    h.write("a.txt", b"a1");
    h.write(r"sub\b.txt", b"b");
    h.write(r"sub\fundo\c.txt", b"c");
    h.snap();
    h.write("a.txt", b"a2");
    h.snap();
    std::fs::remove_file(h.src.join("a.txt")).unwrap();
    std::fs::remove_dir_all(h.src.join("sub")).unwrap();
    let deleted_in = h.snap();

    let hist = h.history("a.txt");
    assert!(!hist.exists_now);
    assert_eq!(
        hist.entries
            .iter()
            .map(|e| e.row.change.change)
            .collect::<Vec<_>>(),
        [ChangeKind::Added, ChangeKind::Modified, ChangeKind::Deleted]
    );
    let root = resolve_source_path(&h.cat, h.repo.id(), &h.src)
        .unwrap()
        .unwrap();
    let del = deleted_files(&h.cat, &root).unwrap();
    let names: Vec<&str> = del.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(names, ["a.txt", r"sub\b.txt", r"sub\fundo\c.txt"]);
    assert!(del.iter().all(|d| d.deleted_in_snapshot == deleted_in));
    let a = &del[0];
    assert!(a.last_version.as_ref().unwrap().restorable);
    // As versões antigas continuam restauráveis depois da exclusão.
    assert_eq!(std::fs::read(h.restore("a.txt", 1, "r1")).unwrap(), b"a1");
    assert_eq!(std::fs::read(h.restore("a.txt", 2, "r2")).unwrap(), b"a2");
    assert_eq!(
        std::fs::read(h.restore(r"sub\fundo\c.txt", 1, "rc")).unwrap(),
        b"c"
    );
    // Só dentro de uma subpasta (que nem existe mais).
    let sub = resolve_source_path(&h.cat, h.repo.id(), &h.src.join("sub"))
        .unwrap()
        .unwrap();
    assert_eq!(deleted_files(&h.cat, &sub).unwrap().len(), 2);

    // Recriado: mesma linha, versão nova; não aparece mais como excluído.
    h.write("a.txt", b"a3");
    h.snap();
    let hist = h.history("a.txt");
    assert!(hist.exists_now);
    assert_eq!(
        hist.entries
            .iter()
            .map(|e| (e.row.change.change, e.number))
            .collect::<Vec<_>>(),
        [
            (ChangeKind::Added, Some(1)),
            (ChangeKind::Modified, Some(2)),
            (ChangeKind::Deleted, None),
            (ChangeKind::Added, Some(3))
        ]
    );
    assert_eq!(std::fs::read(h.restore("a.txt", 3, "r3")).unwrap(), b"a3");
    assert_eq!(deleted_files(&h.cat, &root).unwrap().len(), 2);
}

#[test]
fn renames_and_moves_are_followed_by_file_id() {
    let mut h = Hist::new();
    h.write("doc.txt", b"rascunho");
    h.write(r"pasta\dentro.txt", b"d");
    h.snap();
    std::fs::rename(h.src.join("doc.txt"), h.src.join("relatório final.txt")).unwrap();
    h.snap();
    // Novo nome: a história inclui o nome antigo.
    let hist = h.history("relatório final.txt");
    let got: Vec<_> = hist
        .entries
        .iter()
        .map(|e| {
            (
                e.row.change.change,
                e.path.as_str(),
                e.other_path.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (ChangeKind::Added, "doc.txt", None),
            (ChangeKind::Renamed, "relatório final.txt", Some("doc.txt"))
        ]
    );
    // A versão 1 volta com o nome que tinha.
    let r = h.restore("relatório final.txt", 1, "r1");
    assert_eq!(r.file_name().unwrap(), "doc.txt");
    assert_eq!(std::fs::read(r).unwrap(), b"rascunho");
    // Nome antigo: saiu para outro lugar, não foi excluído.
    let old = h.history("doc.txt");
    assert!(!old.exists_now);
    assert_eq!(
        old.entries
            .iter()
            .map(|e| e.row.change.change)
            .collect::<Vec<_>>(),
        [ChangeKind::Added, ChangeKind::MovedOut]
    );
    let root = resolve_source_path(&h.cat, h.repo.id(), &h.src)
        .unwrap()
        .unwrap();
    assert!(deleted_files(&h.cat, &root).unwrap().is_empty());

    // Mover para outra pasta e depois renomear a pasta: segue o arquivo.
    std::fs::rename(
        h.src.join("relatório final.txt"),
        h.src.join(r"pasta\relatório final.txt"),
    )
    .unwrap();
    h.snap();
    std::fs::rename(h.src.join("pasta"), h.src.join("Arquivo 2026")).unwrap();
    h.snap();
    let hist = h.history(r"Arquivo 2026\relatório final.txt");
    let paths: Vec<_> = hist.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "doc.txt",
            "relatório final.txt",
            r"pasta\relatório final.txt",
            r"Arquivo 2026\relatório final.txt"
        ]
    );
    // Renomear a pasta leva junto o que está dentro.
    assert_eq!(
        h.kinds(r"Arquivo 2026\dentro.txt"),
        [ChangeKind::Added, ChangeKind::Renamed]
    );
    assert!(deleted_files(&h.cat, &root).unwrap().is_empty());
}

#[test]
fn saving_through_a_temporary_file_is_the_same_file() {
    // Word/Excel: gravam um temporário e trocam pelo original (o ID muda).
    let mut h = Hist::new();
    h.write("planilha.xlsx", b"v1");
    h.snap();
    let id1 = identity_of(&h.src.join("planilha.xlsx")).unwrap();
    h.write("~tmp123.tmp", b"v2");
    std::fs::rename(h.src.join("~tmp123.tmp"), h.src.join("planilha.xlsx")).unwrap();
    assert_ne!(identity_of(&h.src.join("planilha.xlsx")).unwrap(), id1);
    h.snap();
    assert_eq!(
        h.kinds("planilha.xlsx"),
        [ChangeKind::Added, ChangeKind::Modified]
    );
    let root = resolve_source_path(&h.cat, h.repo.id(), &h.src)
        .unwrap()
        .unwrap();
    assert!(deleted_files(&h.cat, &root).unwrap().is_empty());
}

#[test]
fn a_file_that_cannot_be_copied_is_not_deleted() {
    let mut h = Hist::new();
    h.write("aberto.db", b"dados");
    h.snap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(h.src.join("aberto.db"))
        .unwrap();
    // Backup completo (sem snapshot-base): não dá para ler e não há versão
    // anterior no próprio snapshot.
    h.snap();
    let hist = h.history("aberto.db");
    let last = hist.entries.last().unwrap();
    assert_eq!(last.row.change.change, ChangeKind::NotCopied);
    assert_eq!(last.row.change.reason.as_deref(), Some("inUse"));
    let root = resolve_source_path(&h.cat, h.repo.id(), &h.src)
        .unwrap()
        .unwrap();
    assert!(deleted_files(&h.cat, &root).unwrap().is_empty());
    // A versão de antes continua restaurável.
    assert_eq!(
        std::fs::read(h.restore("aberto.db", 1, "r1")).unwrap(),
        b"dados"
    );
    drop(lock);
    h.snap();
    // Voltou igual: não é "criado" nem versão nova.
    assert!(h.history("aberto.db").exists_now);
    assert_eq!(
        h.kinds("aberto.db"),
        [
            ChangeKind::Added,
            ChangeKind::NotCopied,
            ChangeKind::Returned
        ]
    );
    assert_eq!(h.history("aberto.db").versions().count(), 1);

    // Travado de novo e alterado antes de voltar: "conteúdo alterado".
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(h.src.join("aberto.db"))
        .unwrap();
    h.snap();
    drop(lock);
    h.write("aberto.db", b"dados novos");
    h.snap();
    assert_eq!(
        h.kinds("aberto.db"),
        [
            ChangeKind::Added,
            ChangeKind::NotCopied,
            ChangeKind::Returned,
            ChangeKind::NotCopied,
            ChangeKind::Modified
        ]
    );
    assert_eq!(
        std::fs::read(h.restore("aberto.db", 2, "r2")).unwrap(),
        b"dados novos"
    );

    // Excluído enquanto não era copiado e depois criado de novo: "criado".
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(h.src.join("aberto.db"))
        .unwrap();
    h.snap();
    drop(lock);
    std::fs::remove_file(h.src.join("aberto.db")).unwrap();
    h.snap();
    assert!(!h.history("aberto.db").exists_now);
    let del = deleted_files(&h.cat, &root).unwrap();
    assert_eq!(del.len(), 1, "excluído enquanto não era copiado");
    assert_eq!(
        std::fs::read(h.restore("aberto.db", 2, "r2b")).unwrap(),
        b"dados novos",
        "a última versão continua restaurável"
    );
    h.write("aberto.db", b"outro");
    h.snap();
    assert_eq!(
        h.kinds("aberto.db")[5..],
        [
            ChangeKind::NotCopied,
            ChangeKind::Deleted,
            ChangeKind::Added
        ]
    );
}

#[test]
fn rebuilding_gives_the_same_labels_for_files_that_came_back() {
    let mut h = Hist::new();
    h.write("a.db", b"1");
    h.snap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(h.src.join("a.db"))
        .unwrap();
    h.snap();
    drop(lock);
    h.snap();
    let before = index_of(&h.cat, h.repo.id());
    h.cat.clear_history(h.repo.id()).unwrap();
    index_history(&h.cat, &h.repo).unwrap();
    assert_eq!(index_of(&h.cat, h.repo.id()), before);
    assert_eq!(
        h.kinds("a.db"),
        [
            ChangeKind::Added,
            ChangeKind::NotCopied,
            ChangeKind::Returned
        ]
    );
}

#[test]
fn versions_of_a_degraded_snapshot_are_not_restorable() {
    let mut h = Hist::new();
    h.write("a.txt", b"primeira");
    h.snap();
    h.write("a.txt", b"segunda, so neste snapshot");
    let s2 = h.snap();
    // Some o objeto exclusivo da segunda versão.
    let m = h.repo.read_snapshot(&s2).unwrap().1;
    let seg = &m.entries.iter().find(|e| !e.is_dir()).unwrap().segments[0];
    let id = panda_repository::Id::parse(&seg.object_id).unwrap();
    let base = h.env.base().to_path_buf();
    drop(h.repo);
    std::fs::remove_file(panda_repository::RepoPaths::new(base.join("repo")).object(id)).unwrap();
    h.repo = open_repository(&h.cat, &base.join("repo")).unwrap().repo;

    let hist = h.history("a.txt");
    assert!(hist.version(1).unwrap().restorable);
    let v2 = hist.version(2).unwrap();
    assert!(!v2.restorable);
    let dest = base.join("r2");
    assert!(restore_version(&h.cat, &h.repo, v2, &dest).is_err());
    assert!(!dest.exists());
    assert_eq!(
        std::fs::read(h.restore("a.txt", 1, "r1")).unwrap(),
        b"primeira"
    );
}

/// Snapshot, caminho, mudança, outro caminho e conteúdo.
type IndexRow = (String, String, String, Option<String>, Option<String>);

/// Tudo o que o índice diz, numa forma comparável.
fn index_of(cat: &Catalog, repo_id: &str) -> Vec<IndexRow> {
    let mut out = Vec::new();
    for l in cat.history_lines(repo_id).unwrap() {
        for r in cat
            .changes_under(repo_id, &l.line, &[], None, None, u32::MAX)
            .unwrap()
        {
            out.push((
                r.snapshot_id.clone(),
                r.change.path_text(),
                r.change.change.as_str().to_owned(),
                r.change.other_path_text(),
                r.change.content_hash.clone(),
            ));
        }
    }
    out.sort();
    out
}

#[test]
fn the_index_is_rebuilt_identically_from_the_repository() {
    let mut h = Hist::new();
    h.write("a.txt", b"1");
    h.write(r"p\b.txt", b"b");
    h.snap();
    h.write("a.txt", b"22");
    std::fs::rename(h.src.join(r"p\b.txt"), h.src.join("b-movido.txt")).unwrap();
    h.snap();
    std::fs::remove_file(h.src.join("a.txt")).unwrap();
    h.snap();
    // Uma segunda pasta no mesmo repositório: outra linha.
    let outra = h.env.base().join("outra");
    std::fs::create_dir(&outra).unwrap();
    std::fs::write(outra.join("x.txt"), b"x").unwrap();
    create_snapshot_from_folder(&h.cat, &mut h.repo, &outra, APP).unwrap();
    let original = index_of(&h.cat, h.repo.id());
    assert_eq!(h.cat.history_lines(h.repo.id()).unwrap().len(), 2);
    assert!(original.len() >= 8, "{original:?}");

    // Índice apagado (como numa queda antes de indexar): refeito igual.
    h.cat.clear_history(h.repo.id()).unwrap();
    let r = index_history(&h.cat, &h.repo).unwrap();
    assert_eq!(r.indexed, 4);
    assert_eq!(index_of(&h.cat, h.repo.id()), original);

    // Catálogo novo, só com o repositório: mesmas mudanças.
    let repo_path = h.env.repo_path();
    let repo_id = h.repo.id().to_owned();
    drop(h.repo);
    let other = h.env.base().join("outro-catalogo");
    std::fs::create_dir(other.join("..").join("outro-catalogo")).ok();
    std::fs::create_dir_all(other.join("catalog")).unwrap();
    let cat2 = catalog_at(&other);
    let opened = open_repository(&cat2, &repo_path).unwrap();
    assert_eq!(opened.history.indexed, 4);
    assert_eq!(index_of(&cat2, &repo_id), original);
    // Sem o caminho completo (só o catálogo o tinha), a pasta ainda é
    // achada pela identidade dela.
    let r = resolve_source_path(&cat2, &repo_id, &h.src.join("b-movido.txt"))
        .unwrap()
        .unwrap();
    assert_eq!(r.line.source_path, None);
    let hist = file_history(&cat2, r).unwrap();
    assert_eq!(hist.versions().count(), 2);
}

#[test]
fn a_snapshot_older_than_the_index_triggers_a_full_rebuild() {
    let mut h = Hist::new();
    h.write("a.txt", b"1");
    h.snap();
    h.write("a.txt", b"2");
    h.snap();
    h.write("b.txt", b"b");
    h.snap();
    let original = index_of(&h.cat, h.repo.id());
    let repo_id = h.repo.id().to_owned();
    let repo_path = h.env.repo_path();
    let first = h.cat.history_snapshots(&repo_id).unwrap()[0].id.clone();
    drop(h.repo);

    // Um catálogo novo que, na primeira vez, só enxerga os snapshots 2 e 3
    // (o registro de commit do 1º está fora do lugar, como numa cópia
    // parcial do repositório). O 2º vira o começo da linha: "criado".
    let paths = panda_repository::RepoPaths::new(repo_path.clone());
    let parked = h.env.base().join("commit-1");
    std::fs::rename(paths.commit(&first), &parked).unwrap();
    let other = h.env.base().join("outro");
    std::fs::create_dir_all(other.join("catalog")).unwrap();
    let cat2 = catalog_at(&other);
    let o = open_repository(&cat2, &repo_path).unwrap();
    assert_eq!(o.history.indexed, 2);
    assert!(!o.history.rebuilt);
    assert_ne!(index_of(&cat2, &repo_id), original);
    drop(o);

    // O 1º reaparece: é mais antigo que o já indexado, então o índice é
    // refeito inteiro, na ordem certa, e fica igual ao original.
    std::fs::rename(&parked, paths.commit(&first)).unwrap();
    let o = open_repository(&cat2, &repo_path).unwrap();
    assert!(o.history.rebuilt);
    assert_eq!(o.history.indexed, 3);
    assert_eq!(index_of(&cat2, &repo_id), original);
    let r = index_history(&cat2, &o.repo).unwrap();
    assert_eq!(r, IndexReport::default(), "nada a fazer na segunda vez");
}

#[test]
fn snapshots_from_earlier_phases_are_indexed() {
    // Repositório gravado pelo binário da Fase 2 (manifest v1, arquivos soltos).
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("panda-restore")
        .join("tests")
        .join("fixtures")
        .join("repo-v1-fase2");
    let env = Env::new();
    let dest = env.base().join("repo-v1");
    copy_dir(&fixture, &dest);
    std::fs::create_dir_all(dest.join("journal")).unwrap();
    std::fs::create_dir_all(dest.join("tmp")).unwrap();
    let cat = env.catalog();
    let opened = open_repository(&cat, &dest).unwrap();
    assert_eq!(opened.history.indexed, 1);
    let lines = cat.history_lines(opened.repo.id()).unwrap();
    assert_eq!(lines.len(), 1);
    let rows = cat
        .changes_under(opened.repo.id(), &lines[0].line, &[], None, None, 100)
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.change.change == ChangeKind::Added));

    // Fase 3 (manifest v2, sem IDs, catálogo novo sem o caminho): os dois
    // snapshots da mesma pasta são ligados pelo nome dela.
    let fixture = fixture.with_file_name("repo-v2-fase3");
    let dest = env.base().join("repo-v2");
    copy_dir(&fixture, &dest);
    std::fs::create_dir_all(dest.join("journal")).unwrap();
    std::fs::create_dir_all(dest.join("tmp")).unwrap();
    let opened = open_repository(&cat, &dest).unwrap();
    assert_eq!(opened.history.indexed, 2);
    let lines = cat.history_lines(opened.repo.id()).unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].snapshots, 2);
    assert_eq!(lines[0].source_label.as_deref(), Some("Documentos"));
    let second = "d852b9b8-1574-4647-a04d-2487bdb0ee8b";
    let mut got: Vec<_> = cat
        .changes_under(opened.repo.id(), &lines[0].line, &[], None, None, 100)
        .unwrap()
        .into_iter()
        .filter(|r| r.snapshot_id == second)
        .map(|r| (r.change.path_text(), r.change.change))
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        [
            ("novo.txt".to_owned(), ChangeKind::Added),
            ("relatório.txt".to_owned(), ChangeKind::Modified),
            ("日本語 ✓.txt".to_owned(), ChangeKind::Deleted)
        ]
    );
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn folder_timeline_lists_changes_inside_the_folder_in_order() {
    let mut h = Hist::new();
    h.write(r"Fotos\a.jpg", b"a");
    h.write(r"Fotos2\x.jpg", b"x");
    h.write("solto.txt", b"s");
    h.snap();
    h.write(r"Fotos\b.jpg", b"b");
    std::fs::remove_file(h.src.join(r"Fotos\a.jpg")).unwrap();
    h.write("solto.txt", b"s2");
    h.snap();
    let r = resolve_source_path(&h.cat, h.repo.id(), &h.src.join("Fotos"))
        .unwrap()
        .unwrap();
    let t = folder_timeline(&h.cat, r, None, None, 100).unwrap();
    let got: Vec<_> = t
        .changes
        .iter()
        .map(|c| (c.path.as_str(), c.row.change.change))
        .collect();
    assert_eq!(
        got,
        [
            ("Fotos", ChangeKind::Added),
            (r"Fotos\a.jpg", ChangeKind::Added),
            (r"Fotos\a.jpg", ChangeKind::Deleted),
            (r"Fotos\b.jpg", ChangeKind::Added)
        ]
    );
    assert!(!t.truncated);
    let r = resolve_source_path(&h.cat, h.repo.id(), &h.src)
        .unwrap()
        .unwrap();
    let t = folder_timeline(&h.cat, r.clone(), None, None, 3).unwrap();
    assert_eq!(t.changes.len(), 3);
    assert!(t.truncated);
    // Intervalo: só o segundo snapshot.
    let s = h.cat.history_snapshots(h.repo.id()).unwrap();
    let since = s[1].committed_at.clone().unwrap();
    let t = folder_timeline(&h.cat, r, Some(&since), None, 100).unwrap();
    assert_eq!(t.changes.len(), 3);
    // Caminho fora de qualquer origem.
    assert!(
        resolve_source_path(&h.cat, h.repo.id(), &h.env.base().join("fora"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_folder_recreated_in_the_same_place_is_another_line_and_is_reported() {
    let mut h = Hist::new();
    h.write("a.txt", b"pasta antiga");
    let old = h.snap();
    std::fs::remove_dir_all(&h.src).unwrap();
    std::fs::create_dir(&h.src).unwrap();
    h.write("a.txt", b"pasta nova");
    h.snap();
    // Mostra a pasta atual e avisa da antiga, que continua guardada.
    let r = resolve_source_path(&h.cat, h.repo.id(), &h.src.join("a.txt"))
        .unwrap()
        .unwrap();
    assert_eq!(r.other_lines.len(), 1);
    assert_eq!(r.other_lines[0].snapshots, 1);
    let hist = file_history(&h.cat, r).unwrap();
    assert_eq!(hist.versions().count(), 1);
    assert_eq!(
        std::fs::read(h.restore("a.txt", 1, "r")).unwrap(),
        b"pasta nova"
    );
    let dest = h.env.base().join("antiga");
    restore_snapshot(
        &h.cat,
        &h.repo,
        &panda_restore::RestoreRequest {
            snapshot_id: &old,
            destination: &dest,
            selection: None,
            permissions: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"pasta antiga");
}
