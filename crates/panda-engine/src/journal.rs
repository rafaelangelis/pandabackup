//! O que um ciclo do monitor precisa relistar, pelo USN Journal (Fase
//! "USN + R24", parte B, ADR-033).
//!
//! O journal diz **quais arquivos e pastas mudaram** desde uma posição
//! (sem nomes: só IDs). O snapshot anterior (manifest v3+) guarda o ID de
//! cada item; juntando os dois, sai a lista de pastas a relistar e de
//! itens a reler. O resto da árvore é reaproveitado do snapshot anterior
//! sem tocar no disco.
//!
//! Regras de segurança (nunca concluir "nada mudou" na dúvida):
//! - sem journal, journal recriado, registros descartados, registros
//!   demais, snapshot anterior sem IDs ou sem posição gravada →
//!   [`FullReason`]: conferência completa, como antes desta fase;
//! - registro cuja pasta-mãe não é da árvore nem leva a ela pelos próprios
//!   registros (pasta criada depois) é de fora da pasta monitorada;
//! - itens não copiados no snapshot anterior têm a pasta relistada sempre
//!   (nova tentativa).

use panda_fs_windows::usn::{self, Journal, ReadEnd};
use panda_repository::Name;
use panda_repository::format::{self, Manifest};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Registros lidos por ciclo, no máximo (além disso: conferência completa).
pub const DEFAULT_MAX_RECORDS: u64 = 2_000_000;

/// Profundidade máxima ao subir pelas pastas criadas depois do snapshot.
const MAX_CHAIN: usize = 4096;

type Key = Vec<Vec<u16>>;

/// Posição no journal até onde as mudanças já estão num snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalCursor {
    pub journal_id: u64,
    pub next_usn: i64,
}

/// Pastas a relistar e itens a reler (chaves sem maiúsculas).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// Pastas cujo conteúdo (lista de itens) pode ter mudado.
    pub dirs: HashSet<Key>,
    /// Itens que podem ter mudado mesmo com tamanho e datas iguais.
    pub items: HashSet<Key>,
}

impl Scope {
    /// Inclui um caminho avisado pelo vigia: o item é relido e a pasta dele
    /// relistada (o item pode ser novo). Uma pasta avisada como "alterada"
    /// não é relistada por isso: o que entra ou sai dela tem aviso próprio.
    pub fn add_watched(&mut self, key: &[Vec<u16>]) {
        if let Some((_, parent)) = key.split_last() {
            self.dirs.insert(parent.to_vec());
        }
        self.items.insert(key.to_vec());
    }
}

/// Por que o ciclo confere a pasta inteira.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullReason {
    /// Volume sem journal utilizável (FAT, rede, journal desligado).
    NoJournal(&'static str),
    /// Primeira vez, ou o snapshot anterior mudou (nova posição a partir
    /// desta conferência).
    NoCursor,
    /// O journal foi apagado e criado de novo.
    JournalReplaced,
    /// O Windows já descartou registros desde a última posição.
    RecordsLost,
    TooManyRecords,
    /// Snapshot anterior sem IDs de pastas (manifest antigo).
    BaseWithoutIds,
    /// Conferência periódica (rede de segurança) ou pedida.
    Periodic,
    /// Leitura pela cópia de sombra (VSS): percorre tudo.
    ShadowCopy,
    /// A pasta voltou depois de sumir (o disco pode ter sido mexido em
    /// outro computador, fora deste journal).
    Reconnected,
    ReadFailed(String),
}

impl FullReason {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoJournal(r) => r,
            Self::NoCursor => "no_cursor",
            Self::JournalReplaced => "journal_replaced",
            Self::RecordsLost => "records_lost",
            Self::TooManyRecords => "too_many_records",
            Self::BaseWithoutIds => "base_without_ids",
            Self::Periodic => "periodic",
            Self::ShadowCopy => "shadow_copy",
            Self::Reconnected => "reconnected",
            Self::ReadFailed(_) => "read_failed",
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::NoJournal(_) => "o disco não tem o registro de mudanças do Windows".into(),
            Self::NoCursor => "primeira conferência desde o último backup".into(),
            Self::JournalReplaced => "o registro de mudanças do Windows foi recriado".into(),
            Self::RecordsLost => {
                "o Windows já descartou parte do registro de mudanças desde a última vez".into()
            }
            Self::TooManyRecords => "mudanças demais no disco desde a última vez".into(),
            Self::BaseWithoutIds => "o backup anterior não tem os IDs das pastas".into(),
            Self::Periodic => "conferência completa periódica".into(),
            Self::ShadowCopy => "leitura pela cópia de sombra".into(),
            Self::Reconnected => "a pasta voltou depois de ficar indisponível".into(),
            Self::ReadFailed(e) => format!("o registro de mudanças não pôde ser lido: {e}"),
        }
    }
}

/// Texto do motivo gravado no catálogo ([`FullReason::code`]).
pub fn reason_text(code: &str) -> &'static str {
    match code {
        "no_cursor" => "primeira conferência desde o último backup",
        "journal_replaced" => "o registro de mudanças do Windows foi recriado",
        "records_lost" => "o Windows já descartou parte do registro de mudanças",
        "too_many_records" => "mudanças demais no disco desde a última vez",
        "base_without_ids" => "o backup anterior não tem os IDs das pastas",
        "periodic" => "conferência completa periódica",
        "shadow_copy" => "leitura pela cópia de sombra",
        "reconnected" => "a pasta voltou depois de ficar indisponível",
        "read_failed" => "o registro de mudanças não pôde ser lido",
        _ => "o disco não tem o registro de mudanças do Windows",
    }
}

/// Resultado da consulta ao journal antes de um ciclo.
#[derive(Debug, Clone)]
pub struct Plan {
    /// `Ok`: o que relistar; `Err`: conferir tudo.
    pub scope: Result<Scope, FullReason>,
    /// Posição a gravar depois que o ciclo terminar bem (lida **antes** da
    /// pasta: o que mudar durante o ciclo fica para o próximo).
    pub next: Option<JournalCursor>,
    /// Registros lidos.
    pub records: u64,
}

impl Plan {
    fn full(reason: FullReason, next: Option<JournalCursor>) -> Self {
        Self {
            scope: Err(reason),
            next,
            records: 0,
        }
    }
}

fn parse_id(s: Option<&str>) -> Option<u128> {
    s.and_then(|s| u128::from_str_radix(s, 16).ok())
}

/// Consulta o journal do volume de `root` e monta o [`Plan`]. `base` é o
/// snapshot anterior e `cursor` a posição gravada junto com ele.
pub fn plan(
    root: &Path,
    root_id: u128,
    base: Option<&Manifest>,
    cursor: Option<JournalCursor>,
    max_records: u64,
) -> Plan {
    let info = match usn::query(root) {
        Ok(Journal::Active(i)) => i,
        Ok(Journal::Absent(r)) => return Plan::full(FullReason::NoJournal(r), None),
        Err(e) => return Plan::full(FullReason::ReadFailed(e.to_string()), None),
    };
    let next = Some(JournalCursor {
        journal_id: info.journal_id,
        next_usn: info.next_usn,
    });
    let (Some(base), Some(cursor)) = (base, cursor) else {
        return Plan::full(FullReason::NoCursor, next);
    };
    if cursor.journal_id != info.journal_id || cursor.next_usn > info.next_usn {
        return Plan::full(FullReason::JournalReplaced, next);
    }
    if cursor.next_usn < info.first_usn {
        return Plan::full(FullReason::RecordsLost, next);
    }
    let Some(tree) = Tree::from_manifest(base, root_id) else {
        return Plan::full(FullReason::BaseWithoutIds, next);
    };
    let mut seen = Seen::default();
    let mut records = 0u64;
    let end = usn::read(
        root,
        info.journal_id,
        cursor.next_usn,
        info.next_usn,
        max_records,
        &mut |c| {
            records += 1;
            seen.parents.insert(c.parent_id);
            seen.items.insert(c.file_id);
            if c.is_dir() {
                seen.dir_parent.insert(c.file_id, c.parent_id);
            }
        },
    );
    match end {
        Ok(ReadEnd::Done) => {}
        Ok(ReadEnd::RecordsLost) => return Plan::full(FullReason::RecordsLost, next),
        Ok(ReadEnd::JournalGone(r)) => return Plan::full(FullReason::NoJournal(r), None),
        Ok(ReadEnd::TooMany) => return Plan::full(FullReason::TooManyRecords, next),
        Err(e) => return Plan::full(FullReason::ReadFailed(e.to_string()), next),
    }
    Plan {
        scope: Ok(tree.scope(&seen)),
        next,
        records,
    }
}

/// O que os registros lidos mencionam.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// Pastas-mães de itens que mudaram.
    pub parents: HashSet<u128>,
    /// Itens que mudaram.
    pub items: HashSet<u128>,
    /// Pasta → pasta-mãe, pelos registros (pastas criadas ou movidas
    /// depois do snapshot anterior).
    pub dir_parent: HashMap<u128, u128>,
}

/// IDs da árvore do snapshot anterior.
pub(crate) struct Tree {
    dirs: HashMap<u128, Key>,
    /// Um arquivo com vários nomes (hard links) tem várias chaves.
    files: HashMap<u128, Vec<Key>>,
    /// Pastas a relistar sempre (itens não copiados, arquivos sem ID).
    always: HashSet<Key>,
}

impl Tree {
    /// `None` se alguma pasta do snapshot não tem ID (não dá para saber
    /// quando ela muda).
    pub(crate) fn from_manifest(m: &Manifest, root_id: u128) -> Option<Self> {
        let mut dirs = HashMap::new();
        let mut files: HashMap<u128, Vec<Key>> = HashMap::new();
        let mut always = HashSet::new();
        dirs.insert(root_id, Vec::new());
        for e in &m.entries {
            let key = format::path_key(&e.path);
            let id = parse_id(e.file_id.as_deref());
            match (e.is_dir(), id) {
                (true, Some(id)) => {
                    dirs.insert(id, key);
                }
                (true, None) => return None,
                (false, Some(id)) => files.entry(id).or_default().push(key),
                (false, None) => {
                    always.insert(key[..key.len() - 1].to_vec());
                }
            }
        }
        for s in &m.skipped {
            let key = format::path_key(&s.path);
            if let Some((_, parent)) = key.split_last() {
                always.insert(parent.to_vec());
            }
        }
        Some(Self {
            dirs,
            files,
            always,
        })
    }

    /// Pasta da árvore onde `id` está (ele mesmo, se for pasta da árvore),
    /// subindo pelas pastas criadas depois do snapshot.
    fn anchor(&self, mut id: u128, seen: &Seen) -> Option<&Key> {
        for _ in 0..MAX_CHAIN {
            if let Some(k) = self.dirs.get(&id) {
                return Some(k);
            }
            id = *seen.dir_parent.get(&id)?;
        }
        None
    }

    pub(crate) fn scope(&self, seen: &Seen) -> Scope {
        let mut scope = Scope {
            dirs: self.always.clone(),
            items: HashSet::new(),
        };
        for p in &seen.parents {
            if let Some(k) = self.anchor(*p, seen) {
                scope.dirs.insert(k.clone());
            }
        }
        for id in &seen.items {
            if let Some(keys) = self.files.get(id) {
                scope.items.extend(keys.iter().cloned());
            }
            if let Some(k) = self.dirs.get(id) {
                scope.items.insert(k.clone());
            }
        }
        scope
    }
}

/// Chaves de todos os ancestrais (inclusive a raiz `[]`) de cada chave.
pub(crate) fn ancestors<'a>(keys: impl Iterator<Item = &'a Key>) -> HashSet<Key> {
    let mut out = HashSet::new();
    for k in keys {
        for n in 0..k.len() {
            out.insert(k[..n].to_vec());
        }
    }
    out
}

/// Caminho de uma chave a partir dos nomes do manifest.
pub(crate) fn join(root: &Path, names: &[Name]) -> std::path::PathBuf {
    let mut p = root.to_path_buf();
    for n in names {
        p.push(n.to_os());
    }
    p
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn k(parts: &[&str]) -> Key {
        parts
            .iter()
            .map(|p| Name::Text((*p).to_owned()).collision_key())
            .collect()
    }

    fn tree() -> Tree {
        let mut dirs = HashMap::new();
        dirs.insert(1, k(&[]));
        dirs.insert(2, k(&["a"]));
        dirs.insert(3, k(&["a", "b"]));
        let mut files = HashMap::new();
        files.insert(10, vec![k(&["a", "x.txt"]), k(&["a", "b", "y.txt"])]);
        Tree {
            dirs,
            files,
            always: HashSet::new(),
        }
    }

    #[test]
    fn records_map_to_folders_of_the_tree_and_outside_ones_are_ignored() {
        let t = tree();
        let mut seen = Seen::default();
        // Arquivo da árvore mudou (dois nomes: hard link).
        seen.parents.insert(2);
        seen.items.insert(10);
        // Fora da pasta monitorada.
        seen.parents.insert(999);
        seen.items.insert(998);
        let s = t.scope(&seen);
        assert_eq!(s.dirs, HashSet::from([k(&["a"])]));
        assert_eq!(
            s.items,
            HashSet::from([k(&["a", "x.txt"]), k(&["a", "b", "y.txt"])])
        );
    }

    #[test]
    fn folders_created_after_the_snapshot_lead_to_their_ancestor_in_the_tree() {
        let t = tree();
        let mut seen = Seen::default();
        // a\b\nova (50) e a\b\nova\funda (51) criadas depois; arquivo em
        // funda mudou.
        seen.dir_parent.insert(50, 3);
        seen.dir_parent.insert(51, 50);
        seen.parents.insert(51);
        // Pasta criada fora da árvore, com filho.
        seen.dir_parent.insert(70, 999);
        seen.parents.insert(70);
        // Ciclo nos registros não trava.
        seen.dir_parent.insert(80, 81);
        seen.dir_parent.insert(81, 80);
        seen.parents.insert(80);
        let s = t.scope(&seen);
        assert_eq!(s.dirs, HashSet::from([k(&["a", "b"])]));
    }

    #[test]
    fn ancestors_include_the_root() {
        let keys = [k(&["a", "b", "c"]), k(&["z"])];
        let got = ancestors(keys.iter());
        assert_eq!(got, HashSet::from([k(&[]), k(&["a"]), k(&["a", "b"])]));
    }

    #[test]
    fn watched_paths_relist_their_folder() {
        let mut s = Scope::default();
        s.add_watched(&k(&["a", "novo.txt"]));
        assert_eq!(s.dirs, HashSet::from([k(&["a"])]));
        assert!(s.items.contains(&k(&["a", "novo.txt"])));
    }
}
