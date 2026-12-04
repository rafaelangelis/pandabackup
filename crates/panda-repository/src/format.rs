//! Registros do formato v1 (payloads JSON dentro do envelope).
//!
//! Todo registro é validado ao ser lido **e** antes de ser gravado. Campos
//! desconhecidos são recusados: qualquer mudança exige nova versão de
//! formato (CLAUDE.md, regra 13).

use crate::envelope::Id;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FORMAT_NAME: &str = "panda-backup-repository";
pub const STABILITY_EXPERIMENTAL: &str = "experimental-unencrypted";
/// Tamanho dos pedaços de conteúdo (segmentação fixa, sem CDC).
pub const SEGMENT_SIZE: u32 = 8 * 1024 * 1024;
pub const PRESERVATION_CONTENT_ONLY: &str = "content-only";

/// Limites de leitura (proteção contra arquivos adulterados/gigantes).
pub const MAX_HEADER_BYTES: u64 = 64 * 1024;
pub const MAX_RECORD_BYTES: u64 = 64 * 1024;
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_NAME_UNITS: usize = 255;
pub const MAX_PATH_DEPTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{record} inválido: {reason}")]
pub struct InvalidRecord {
    pub record: &'static str,
    pub reason: String,
}

fn invalid(record: &'static str, reason: impl Into<String>) -> InvalidRecord {
    InvalidRecord {
        record,
        reason: reason.into(),
    }
}

/// UUID na forma canônica (hífens, minúsculas).
pub fn is_canonical_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s)
        .map(|u| u.hyphenated().to_string() == s)
        .unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Algorithms {
    pub envelope_hash: String,
    pub object_id: String,
    pub content_hash: String,
    pub segmentation: String,
    pub segment_size: u32,
    pub codec: String,
    pub crypto: String,
}

impl Algorithms {
    pub fn v1() -> Self {
        Self {
            envelope_hash: "blake3-256".into(),
            object_id: "blake3-256-of-envelope".into(),
            content_hash: "blake3-256".into(),
            segmentation: "fixed".into(),
            segment_size: SEGMENT_SIZE,
            codec: "none".into(),
            crypto: "none".into(),
        }
    }
}

/// Arquivo `PANDA-REPOSITORY`. Gravado uma vez; nunca alterado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RepoHeader {
    pub format: String,
    pub format_version: u16,
    pub repository_id: String,
    pub created_at: String,
    pub created_by_app_version: String,
    pub stability: String,
    pub algorithms: Algorithms,
}

impl RepoHeader {
    pub fn validate(&self) -> Result<(), InvalidRecord> {
        const R: &str = "cabeçalho do repositório";
        if self.format != FORMAT_NAME {
            return Err(invalid(R, "não é um repositório do PANDA BACKUP"));
        }
        if self.format_version != crate::envelope::FORMAT_VERSION {
            return Err(invalid(
                R,
                format!("versão de formato {} não suportada", self.format_version),
            ));
        }
        if !is_canonical_uuid(&self.repository_id) {
            return Err(invalid(R, "identificador do repositório inválido"));
        }
        if self.stability != STABILITY_EXPERIMENTAL {
            return Err(invalid(R, "estabilidade desconhecida"));
        }
        if self.algorithms != Algorithms::v1() {
            return Err(invalid(R, "algoritmos não suportados por esta versão"));
        }
        Ok(())
    }
}

/// Um componente de caminho. Nomes do Windows são UTF-16 e podem conter
/// surrogates isolados (inválidos em UTF-8); esses são guardados como a
/// sequência exata de unidades UTF-16, para restauração sem perdas.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Name {
    Text(String),
    Wtf16(Wtf16Name),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wtf16Name {
    pub wtf16: Vec<u16>,
}

impl Name {
    /// Forma canônica a partir de unidades UTF-16: texto quando válido.
    pub fn from_utf16(units: &[u16]) -> Self {
        match String::from_utf16(units) {
            Ok(s) => Self::Text(s),
            Err(_) => Self::Wtf16(Wtf16Name {
                wtf16: units.to_vec(),
            }),
        }
    }

    pub fn from_os(name: &std::ffi::OsStr) -> Self {
        use std::os::windows::ffi::OsStrExt;
        let units: Vec<u16> = name.encode_wide().collect();
        Self::from_utf16(&units)
    }

    pub fn to_os(&self) -> std::ffi::OsString {
        use std::os::windows::ffi::OsStringExt;
        match self {
            Self::Text(s) => std::ffi::OsString::from(s),
            Self::Wtf16(w) => std::ffi::OsString::from_wide(&w.wtf16),
        }
    }

    pub fn units(&self) -> Vec<u16> {
        match self {
            Self::Text(s) => s.encode_utf16().collect(),
            Self::Wtf16(w) => w.wtf16.clone(),
        }
    }

    /// Texto para exibição (surrogates isolados viram U+FFFD).
    pub fn display(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Wtf16(w) => String::from_utf16_lossy(&w.wtf16),
        }
    }

    /// Chave para detectar nomes que colidiriam no NTFS (que não diferencia
    /// maiúsculas de minúsculas na configuração padrão).
    pub fn collision_key(&self) -> Vec<u16> {
        match self {
            Self::Text(s) => s.to_lowercase().encode_utf16().collect(),
            Self::Wtf16(w) => w
                .wtf16
                .iter()
                .map(|&u| {
                    if (u16::from(b'A')..=u16::from(b'Z')).contains(&u) {
                        u + 32
                    } else {
                        u
                    }
                })
                .collect(),
        }
    }

    /// Recusa nomes que o Windows não aceitaria ou que permitiriam sair da
    /// pasta de destino numa restauração (`..`, separadores, `:` de stream).
    pub fn validate(&self) -> Result<(), String> {
        if let Self::Wtf16(w) = self
            && String::from_utf16(&w.wtf16).is_ok()
        {
            return Err("nome em forma não canônica".into());
        }
        let units = self.units();
        if units.is_empty() {
            return Err("nome vazio".into());
        }
        if units.len() > MAX_NAME_UNITS {
            return Err("nome longo demais".into());
        }
        let dot = u16::from(b'.');
        if units == [dot] || units == [dot, dot] {
            return Err("nome reservado (. ou ..)".into());
        }
        for &u in &units {
            if u < 0x20 || b"\\/:*?\"<>|".iter().any(|&c| u == u16::from(c)) {
                return Err("nome contém caractere não permitido".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Segment {
    pub object_id: String,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    pub path: Vec<Name>,
    pub kind: EntryKind,
    pub size: u64,
    /// BLAKE3-256 do conteúdo completo do arquivo original.
    pub content_hash: String,
    pub segments: Vec<Segment>,
}

impl Entry {
    pub fn display_path(&self) -> String {
        self.path
            .iter()
            .map(Name::display)
            .collect::<Vec<_>>()
            .join("\\")
    }

    pub fn object_ids(&self) -> impl Iterator<Item = Option<Id>> + '_ {
        self.segments.iter().map(|s| Id::parse(&s.object_id))
    }

    fn validate(&self, segment_size: u32) -> Result<(), String> {
        if self.path.is_empty() || self.path.len() > MAX_PATH_DEPTH {
            return Err("caminho vazio ou profundo demais".into());
        }
        for n in &self.path {
            n.validate()?;
        }
        if Id::parse(&self.content_hash).is_none() {
            return Err("hash de conteúdo inválido".into());
        }
        let mut total: u64 = 0;
        let count = self.segments.len();
        for (i, s) in self.segments.iter().enumerate() {
            if Id::parse(&s.object_id).is_none() {
                return Err("identificador de objeto inválido".into());
            }
            if s.len == 0 || s.len > segment_size {
                return Err("tamanho de pedaço inválido".into());
            }
            if i + 1 < count && s.len != segment_size {
                return Err("pedaço intermediário menor que o tamanho fixo".into());
            }
            total = total
                .checked_add(u64::from(s.len))
                .ok_or("soma dos pedaços estoura")?;
        }
        if total != self.size {
            return Err("soma dos pedaços difere do tamanho do arquivo".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    pub format_version: u16,
    pub repository_id: String,
    pub snapshot_id: String,
    pub created_at: String,
    /// O que é preservado na restauração. Fase 2: só conteúdo.
    pub preservation: String,
    pub entries: Vec<Entry>,
}

impl Manifest {
    pub fn validate(
        &self,
        repository_id: &str,
        snapshot_id: &str,
        segment_size: u32,
    ) -> Result<(), InvalidRecord> {
        const R: &str = "manifest";
        if self.format_version != crate::envelope::FORMAT_VERSION {
            return Err(invalid(R, "versão de formato não suportada"));
        }
        if self.repository_id != repository_id {
            return Err(invalid(R, "pertence a outro repositório"));
        }
        if self.snapshot_id != snapshot_id || !is_canonical_uuid(&self.snapshot_id) {
            return Err(invalid(R, "snapshot não confere"));
        }
        if self.preservation != PRESERVATION_CONTENT_ONLY {
            return Err(invalid(R, "política de preservação desconhecida"));
        }
        let mut seen = HashSet::new();
        for (i, e) in self.entries.iter().enumerate() {
            e.validate(segment_size)
                .map_err(|r| invalid(R, format!("entrada {i}: {r}")))?;
            let key: Vec<Vec<u16>> = e.path.iter().map(Name::collision_key).collect();
            if !seen.insert(key) {
                return Err(invalid(R, format!("entrada {i}: caminho repetido")));
            }
        }
        Ok(())
    }

    pub fn logical_bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }
}

/// Arquivo `commits/<snapshot>`. Sua existência (válida) é o que torna um
/// snapshot concluído.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CommitRecord {
    pub format_version: u16,
    pub repository_id: String,
    pub snapshot_id: String,
    pub manifest_id: String,
    pub started_at: String,
    pub committed_at: String,
    pub entry_count: u64,
    pub logical_bytes: u64,
    pub object_count: u64,
}

impl CommitRecord {
    pub fn validate(&self, repository_id: &str, snapshot_id: &str) -> Result<(), InvalidRecord> {
        const R: &str = "registro de commit";
        if self.format_version != crate::envelope::FORMAT_VERSION {
            return Err(invalid(R, "versão de formato não suportada"));
        }
        if self.repository_id != repository_id {
            return Err(invalid(R, "pertence a outro repositório"));
        }
        if self.snapshot_id != snapshot_id || !is_canonical_uuid(&self.snapshot_id) {
            return Err(invalid(R, "snapshot não confere com o nome do arquivo"));
        }
        if Id::parse(&self.manifest_id).is_none() {
            return Err(invalid(R, "identificador de manifest inválido"));
        }
        Ok(())
    }
}

/// Arquivo `journal/<snapshot>`: snapshot em andamento.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct JournalRecord {
    pub format_version: u16,
    pub repository_id: String,
    pub snapshot_id: String,
    pub started_at: String,
    pub app_version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_forms_are_canonical_and_lossless() {
        let n = Name::from_utf16(&"relatório.txt".encode_utf16().collect::<Vec<_>>());
        assert_eq!(n, Name::Text("relatório.txt".into()));
        let lone = vec![0x0061, 0xD800, 0x0062];
        let w = Name::from_utf16(&lone);
        assert!(matches!(w, Name::Wtf16(_)));
        assert_eq!(w.units(), lone);
        w.validate().unwrap();
        // JSON ida e volta preserva a forma.
        let json = serde_json::to_string(&vec![n.clone(), w.clone()]).unwrap();
        let back: Vec<Name> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, vec![n, w]);
        // Forma Wtf16 de texto válido não é canônica.
        let bad = Name::Wtf16(Wtf16Name {
            wtf16: "abc".encode_utf16().collect(),
        });
        assert!(bad.validate().is_err());
    }

    #[test]
    fn dangerous_names_are_rejected() {
        for bad in ["", ".", "..", "a\\b", "a/b", "a:b", "nul\0", "x?y", "tab\t"] {
            assert!(Name::Text(bad.into()).validate().is_err(), "{bad:?}");
        }
        assert!(Name::Text("x".repeat(256)).validate().is_err());
        Name::Text("x".repeat(255)).validate().unwrap();
        Name::Text("日本語 ✓ ação.txt".into()).validate().unwrap();
    }

    #[test]
    fn collision_key_ignores_case() {
        assert_eq!(
            Name::Text("Ação.TXT".into()).collision_key(),
            Name::Text("aÇÃo.txt".into()).collision_key()
        );
    }

    fn entry(size: u64, lens: &[u32]) -> Entry {
        Entry {
            path: vec![Name::Text("a".into())],
            kind: EntryKind::File,
            size,
            content_hash: "0".repeat(64),
            segments: lens
                .iter()
                .map(|&len| Segment {
                    object_id: "1".repeat(64),
                    len,
                })
                .collect(),
        }
    }

    #[test]
    fn entry_segment_rules() {
        entry(0, &[]).validate(10).unwrap();
        entry(25, &[10, 10, 5]).validate(10).unwrap();
        assert!(entry(25, &[10, 5, 10]).validate(10).is_err());
        assert!(entry(26, &[10, 10, 5]).validate(10).is_err());
        assert!(entry(11, &[11]).validate(10).is_err());
        assert!(entry(0, &[0]).validate(10).is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let json = r#"{"objectId":"aa","len":1,"extra":true}"#;
        assert!(serde_json::from_str::<Segment>(json).is_err());
    }
}
