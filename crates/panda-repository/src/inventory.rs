//! Inventário dos arquivos de um repositório para copiá-lo para um destino
//! (Fase 9), e conferência de integridade **sem chave**.
//!
//! A cópia leva só o que forma o repositório: cabeçalho, chaves, objetos,
//! manifests e registros de commit. `journal\`, `tmp\` e `repo.lock` são
//! estado local de gravação e não vão.
//!
//! Ordem segura sem lock e sem chave: os registros de commit são listados
//! **antes** de objetos e manifests. Como um commit só é publicado depois
//! dos arquivos de que depende, tudo de que um commit listado precisa já
//! está na listagem feita depois dele — a não ser que uma coleta de lixo
//! (Fase 10) o remova entre as duas listagens: aí a coleta apagou o
//! commit **primeiro**, e o envio não consegue lê-lo
//! (`destination.local_unreadable`), então ele não vai para a cópia sem os
//! dados. Commits publicados depois da listagem ficam para o próximo envio.

use crate::envelope::{self, Kind};
use crate::pack::{INDEX_DIR, PACKS_DIR};
use crate::{
    COMMITS_DIR, HEADER_FILE, KEY_FILE, KEYS_DIR, KEYSET_FILE, MANIFESTS_DIR, OBJECTS_DIR,
    PASSWORD_FILE, RECOVERY_FILE, RepoError, RepoHeader, format,
};
use std::path::{Path, PathBuf};

/// Classe de arquivo do repositório.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileClass {
    Header,
    /// Formato 2: chave do identificador de pedaço.
    IndexKey,
    /// Formato 3: chaves cifradas pela chave mestra (substituível: rotação).
    Keyset,
    /// Formato 3: chave mestra cifrada pela senha (substituível: troca).
    PasswordSlot,
    /// Formato 3: chave mestra cifrada pela chave de recuperação.
    RecoverySlot,
    Object,
    Manifest,
    Commit,
    /// Formato 4: pacote de pedaços (nome = BLAKE3 do arquivo).
    Pack,
    /// Formato 4: arquivo de `index\` (nome = BLAKE3 do envelope).
    Index,
}

impl FileClass {
    /// Substituível no lugar (as fatias de chave). Todo o resto é imutável:
    /// nunca sobrescrito na cópia.
    pub fn is_mutable(self) -> bool {
        matches!(self, Self::Keyset | Self::PasswordSlot | Self::RecoverySlot)
    }

    fn kind(self) -> Kind {
        match self {
            Self::Header => Kind::RepoHeader,
            Self::IndexKey => Kind::IndexKey,
            Self::Keyset => Kind::Keyset,
            Self::PasswordSlot => Kind::PasswordSlot,
            Self::RecoverySlot => Kind::RecoverySlot,
            Self::Object | Self::Pack => Kind::Object,
            Self::Manifest => Kind::Manifest,
            Self::Commit => Kind::Commit,
            Self::Index => Kind::RepoIndex,
        }
    }

    /// Maior tamanho aceito ao ler o arquivo inteiro.
    pub fn limit(self) -> u64 {
        match self {
            Self::Header => format::MAX_HEADER_BYTES,
            Self::IndexKey | Self::Keyset | Self::PasswordSlot | Self::RecoverySlot => {
                crate::MAX_KEY_FILE_BYTES
            }
            // Pedaço máximo (8 MiB, formatos 2/3) ou segmento do formato 1
            // (8 MiB), mais o envelope; folga para o envelope cifrado.
            Self::Object => 16 * 1024 * 1024,
            Self::Manifest => format::MAX_MANIFEST_BYTES,
            Self::Commit => format::MAX_RECORD_BYTES,
            Self::Pack => crate::pack::MAX_PACK_BYTES,
            Self::Index => crate::pack::MAX_INDEX_FILE_BYTES,
        }
    }
}

/// Um arquivo do repositório.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    pub class: FileClass,
    /// Caminho relativo com `/` (ex.: `objects/ab/ab12…`).
    pub rel: String,
    pub path: PathBuf,
    pub size: u64,
}

/// Arquivos do repositório, na ordem em que devem ser enviados.
#[derive(Debug, Clone, Default)]
pub struct Inventory {
    /// Cabeçalho (sempre o primeiro na cópia).
    pub header: Option<RepoFile>,
    /// Chaves (formatos 2 e 3).
    pub keys: Vec<RepoFile>,
    pub objects: Vec<RepoFile>,
    pub manifests: Vec<RepoFile>,
    /// Registros de commit listados **antes** de objetos e manifests.
    pub commits: Vec<RepoFile>,
    /// Formato 4: pacotes e arquivos de `index\`.
    pub packs: Vec<RepoFile>,
    pub index: Vec<RepoFile>,
    /// Itens que não são do repositório (nome fora do padrão, pasta onde
    /// deveria haver arquivo, link). Não são copiados; quem chama avisa.
    pub foreign: Vec<String>,
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_snapshot_id(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|u| u.hyphenated().to_string() == s)
}

/// Classe de um arquivo pelo caminho relativo (`/`), com as mesmas regras
/// de nome do [`inventory`]: para conferir uma cópia remota sem o disco
/// local. `None`: não é arquivo do repositório (ex.: a reserva, um item
/// estranho).
pub fn classify(rel: &str) -> Option<FileClass> {
    let parts: Vec<&str> = rel.split('/').collect();
    match parts.as_slice() {
        [HEADER_FILE] => Some(FileClass::Header),
        [KEY_FILE] => Some(FileClass::IndexKey),
        [KEYS_DIR, KEYSET_FILE] => Some(FileClass::Keyset),
        [KEYS_DIR, PASSWORD_FILE] => Some(FileClass::PasswordSlot),
        [KEYS_DIR, RECOVERY_FILE] => Some(FileClass::RecoverySlot),
        [MANIFESTS_DIR, n] if is_hex(n, 64) => Some(FileClass::Manifest),
        [COMMITS_DIR, n] if is_snapshot_id(n) => Some(FileClass::Commit),
        [OBJECTS_DIR, d, n] if is_hex(d, 2) && is_hex(n, 64) && n.starts_with(d) => {
            Some(FileClass::Object)
        }
        [PACKS_DIR, d, n] if is_hex(d, 2) && is_hex(n, 64) && n.starts_with(d) => {
            Some(FileClass::Pack)
        }
        [INDEX_DIR, n] if is_hex(n, 64) => Some(FileClass::Index),
        _ => None,
    }
}

/// Lista o repositório em `root` sem abri-lo (sem lock, sem chave).
pub fn inventory(root: &Path) -> Result<Inventory, RepoError> {
    inventory_observed(root, || {})
}

/// Como [`inventory`], chamando `between` depois de listar os commits e
/// antes de listar o resto (testes: um backup publicando nesse intervalo).
#[doc(hidden)]
pub fn inventory_observed(root: &Path, between: impl FnOnce()) -> Result<Inventory, RepoError> {
    crate::refuse_reparse(root)?;
    let mut inv = Inventory::default();
    let header = root.join(HEADER_FILE);
    if let Some(f) = file_at(&header, FileClass::Header, HEADER_FILE)? {
        inv.header = Some(f);
    } else {
        return Err(RepoError::NotARepository);
    }
    // Commits primeiro (ver documentação do módulo).
    inv.commits = list_flat(
        root,
        COMMITS_DIR,
        FileClass::Commit,
        is_snapshot_id,
        &mut inv.foreign,
    )?;
    between();
    if let Some(f) = file_at(&root.join(KEY_FILE), FileClass::IndexKey, KEY_FILE)? {
        inv.keys.push(f);
    }
    for (name, class) in [
        (KEYSET_FILE, FileClass::Keyset),
        (PASSWORD_FILE, FileClass::PasswordSlot),
        (RECOVERY_FILE, FileClass::RecoverySlot),
    ] {
        let rel = format!("{KEYS_DIR}/{name}");
        if let Some(f) = file_at(&root.join(KEYS_DIR).join(name), class, &rel)? {
            inv.keys.push(f);
        }
    }
    inv.manifests = list_flat(
        root,
        MANIFESTS_DIR,
        FileClass::Manifest,
        |n| is_hex(n, 64),
        &mut inv.foreign,
    )?;
    let objects_dir = root.join(OBJECTS_DIR);
    crate::refuse_reparse(&objects_dir)?;
    for e in crate::read_dir(&objects_dir)? {
        let name = e.file_name().to_string_lossy().into_owned();
        let ft = e.file_type().map_err(|e| RepoError::io("ler objects", e))?;
        if !(ft.is_dir() && !ft.is_symlink() && is_hex(&name, 2)) {
            inv.foreign.push(format!("{OBJECTS_DIR}/{name}"));
            continue;
        }
        let sub = format!("{OBJECTS_DIR}/{name}");
        let prefix = name.clone();
        let files = list_flat(
            root,
            &sub,
            FileClass::Object,
            |n| is_hex(n, 64) && n.starts_with(&prefix),
            &mut inv.foreign,
        )?;
        inv.objects.extend(files);
    }
    inv.objects.sort_by(|a, b| a.rel.cmp(&b.rel));
    // Formato 4 (as pastas só existem nele).
    if root.join(INDEX_DIR).is_dir() {
        inv.index = list_flat(
            root,
            INDEX_DIR,
            FileClass::Index,
            |n| is_hex(n, 64),
            &mut inv.foreign,
        )?;
    }
    let packs_dir = root.join(PACKS_DIR);
    if packs_dir.is_dir() {
        crate::refuse_reparse(&packs_dir)?;
        for e in crate::read_dir(&packs_dir)? {
            let name = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type().map_err(|e| RepoError::io("ler packs", e))?;
            if !(ft.is_dir() && !ft.is_symlink() && is_hex(&name, 2)) {
                inv.foreign.push(format!("{PACKS_DIR}/{name}"));
                continue;
            }
            let prefix = name.clone();
            inv.packs.extend(list_flat(
                root,
                &format!("{PACKS_DIR}/{name}"),
                FileClass::Pack,
                |n| is_hex(n, 64) && n.starts_with(&prefix),
                &mut inv.foreign,
            )?);
        }
        inv.packs.sort_by(|a, b| a.rel.cmp(&b.rel));
    }
    Ok(inv)
}

fn file_at(path: &Path, class: FileClass, rel: &str) -> Result<Option<RepoFile>, RepoError> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(Some(RepoFile {
            class,
            rel: rel.to_owned(),
            path: path.to_path_buf(),
            size: m.len(),
        })),
        Ok(_) => Err(RepoError::Fs(panda_fs_windows::FsError::ReparsePoint)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(RepoError::io("ler arquivo do repositório", e)),
    }
}

/// Arquivos de `root/dir` com nome aceito por `valid`; o resto vai para
/// `foreign`.
fn list_flat(
    root: &Path,
    dir: &str,
    class: FileClass,
    valid: impl Fn(&str) -> bool,
    foreign: &mut Vec<String>,
) -> Result<Vec<RepoFile>, RepoError> {
    let mut path = root.to_path_buf();
    for seg in dir.split('/') {
        path.push(seg);
    }
    crate::refuse_reparse(&path)?;
    let mut out = Vec::new();
    for e in crate::read_dir(&path)? {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = format!("{dir}/{name}");
        let m = std::fs::symlink_metadata(e.path())
            .map_err(|e| RepoError::io("ler pasta do repositório", e))?;
        if !(m.is_file() && !m.file_type().is_symlink() && valid(&name)) {
            foreign.push(rel);
            continue;
        }
        out.push(RepoFile {
            class,
            rel,
            path: e.path(),
            size: m.len(),
        });
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

/// Confere estrutura e BLAKE3 do envelope de um arquivo, **sem chave**:
/// detecta corrupção e truncamento antes de enviar (não autentica autoria;
/// isso é a verificação completa, com a chave). O nome é conferido contra
/// o conteúdo onde ele é o hash do envelope: manifests (todos os formatos)
/// e objetos do formato 1. Objetos dos formatos 2 e 3 têm nome HMAC (exige
/// a chave): só a verificação completa confere.
pub fn check_file(header: &RepoHeader, file: &RepoFile, bytes: &[u8]) -> Result<(), RepoError> {
    let kind = file.class.kind();
    if file.class == FileClass::Pack {
        let name = file.rel.rsplit('/').next().unwrap_or_default();
        return crate::pack::check_pack_bytes(name, bytes);
    }
    let encrypted = header.is_encrypted()
        && matches!(
            file.class,
            FileClass::Object | FileClass::Manifest | FileClass::Commit | FileClass::Index
        );
    if encrypted {
        let view = envelope::parse_encrypted(kind, bytes)?;
        if matches!(file.class, FileClass::Manifest | FileClass::Index)
            && !file.rel.ends_with(&view.id.to_hex())
        {
            return Err(RepoError::ObjectCorrupt(format!(
                "{}: nome não confere com o conteúdo",
                file.rel
            )));
        }
    } else {
        let (_, id) = envelope::open(kind, bytes)?;
        let named_by_hash = matches!(file.class, FileClass::Manifest)
            || (matches!(file.class, FileClass::Object) && header.format_version == 1);
        if named_by_hash && !file.rel.ends_with(&id.to_hex()) {
            return Err(RepoError::ObjectCorrupt(format!(
                "{}: nome não confere com o conteúdo",
                file.rel
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_are_classified_with_the_local_name_rules() {
        let h = "ab".to_owned() + &"0".repeat(62);
        let snap = "0f9e8d7c-6b5a-4f3e-9d2c-1b0a9f8e7d6c";
        for (rel, class) in [
            (HEADER_FILE.to_owned(), Some(FileClass::Header)),
            (KEY_FILE.to_owned(), Some(FileClass::IndexKey)),
            ("keys/keyset".to_owned(), Some(FileClass::Keyset)),
            ("keys/password".to_owned(), Some(FileClass::PasswordSlot)),
            ("keys/recovery".to_owned(), Some(FileClass::RecoverySlot)),
            (format!("manifests/{h}"), Some(FileClass::Manifest)),
            (format!("commits/{snap}"), Some(FileClass::Commit)),
            (format!("objects/ab/{h}"), Some(FileClass::Object)),
            (format!("packs/ab/{h}"), Some(FileClass::Pack)),
            (format!("index/{h}"), Some(FileClass::Index)),
            (format!("packs/cd/{h}"), None),
            (format!("index/ab/{h}"), None),
            // Fora do padrão.
            (format!("objects/cd/{h}"), None),
            (format!("objects/AB/{h}"), None),
            (format!("objects/ab/{}", h.to_uppercase()), None),
            (format!("manifests/{}", &h[1..]), None),
            (format!("commits/{}", snap.to_uppercase()), None),
            (format!("commits/{snap}.tmp"), None),
            ("keys/outra".to_owned(), None),
            ("repo.lock".to_owned(), None),
            (format!("tmp/{h}"), None),
            (format!("x/{HEADER_FILE}"), None),
            (format!("objects/ab/{h}/x"), None),
            (String::new(), None),
        ] {
            assert_eq!(classify(&rel), class, "{rel}");
        }
    }
}
