//! Registros do formato v1 (payloads JSON dentro do envelope).
//!
//! Todo registro é validado ao ser lido **e** antes de ser gravado. Campos
//! desconhecidos são recusados: qualquer mudança exige nova versão de
//! formato (CLAUDE.md, regra 13).
//!
//! Versões do manifest (REPOSITORY_FORMAT.md §10):
//! - **1** (Fase 2): só arquivos, só conteúdo. Continua sendo lida.
//! - **2** (Fase 3): pastas, datas, atributos básicos, nome da pasta de
//!   origem e lista de itens não copiados. Continua sendo lida.
//! - **3** (Fase 5): v2 + identidade da pasta de origem (volume + ID) e ID
//!   de cada arquivo/pasta, para a linha do tempo reconhecer renomeações.
//!   É a versão gravada agora.

use crate::envelope::Id;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const FORMAT_NAME: &str = "panda-backup-repository";
/// Formato 1 (Fases 2–5): pedaços fixos de 8 MiB, id = BLAKE3 do envelope.
pub const REPO_FORMAT_V1: u16 = 1;
/// Formato 2 (Fase 6): pedaços por conteúdo (FastCDC 2020), id =
/// HMAC-SHA-256 do pedaço com a chave do repositório.
pub const REPO_FORMAT_V2: u16 = 2;
/// Formato 3 (Fase 7): formato 2 + compressão Zstandard + criptografia
/// (XChaCha20-Poly1305) de objetos, manifests, commits e journal; chaves
/// sob senha e chave de recuperação.
pub const REPO_FORMAT_V3: u16 = 3;
/// Formato 4 (Fase 14b, ADR-040): formato 3 com os pedaços guardados em
/// pacotes (`packs\`) e o mapa pedaço → pacote em `index\`
/// (REPOSITORY_FORMAT.md §15). Cifra de cada pedaço igual à do formato 3.
pub const REPO_FORMAT_V4: u16 = 4;
/// Formato 5 (R140, ADR-044): formato 4 com a tabela GEAR inteira derivada
/// da chave (sem semente de 64 bits) e os objetos preenchidos até o
/// tamanho Padmé dentro da cifra (REPOSITORY_FORMAT.md §16).
pub const REPO_FORMAT_V5: u16 = 5;
/// Formato dos repositórios novos criados pela CLI.
pub const REPO_FORMAT_LATEST: u16 = REPO_FORMAT_V5;
/// Parâmetros padrão do formato 2 (escolhidos pela prova de conceito da
/// Fase 6; REPOSITORY_FORMAT.md §11).
pub const DEFAULT_CHUNK_MIN: u32 = 256 * 1024;
pub const DEFAULT_CHUNK_AVG: u32 = 1024 * 1024;
pub const DEFAULT_CHUNK_MAX: u32 = 4 * 1024 * 1024;
const CDC_ALGORITHM: &str = "fastcdc-2020";
const CDC_SEED: &str = "hmac-sha256-of-index-key";
/// Formato 5: tabela GEAR inteira de HMAC da chave (`cdc-gear/v2`).
const CDC_GEAR_V5: &str = "hmac-sha256-gear-table-of-index-key";
const OBJECT_ID_V2: &str = "hmac-sha256-of-chunk";
const KEY_PROTECTION_NONE: &str = "none";
pub const STABILITY_EXPERIMENTAL: &str = "experimental-unencrypted";
/// Formato 3: cifrado, mas ainda sem revisão de segurança independente
/// (ROADMAP, bloqueio da Fase 7).
pub const STABILITY_ENCRYPTED: &str = "experimental-encrypted";
const CODEC_V3: &str = "zstd-3-if-smaller";
/// Formato 5: objetos preenchidos até o tamanho Padmé antes de cifrar.
const CODEC_V5: &str = "zstd-3-if-smaller-padme-objects";
const CRYPTO_V3: &str = "xchacha20poly1305";
/// Formato 4: formato dos pacotes e tamanho em que um pacote é fechado.
pub const PACK_FORMAT: &str = "panda-pack-v1";
pub const PACK_TARGET_SIZE: u32 = 16 * 1024 * 1024;
/// Tamanho dos pedaços de conteúdo (segmentação fixa, sem CDC).
pub const SEGMENT_SIZE: u32 = 8 * 1024 * 1024;
pub const PRESERVATION_CONTENT_ONLY: &str = "content-only";
/// Conteúdo + datas de criação/modificação + atributos de [`ATTRIBUTE_MASK`].
pub const PRESERVATION_V2: &str = "content-times-basic-attributes";
/// Manifest v4 (R24, ADR-032): também dono, grupo e DACL (SDDL), fluxos
/// alternativos de dados, hard links dentro do snapshot e data de mudança.
pub const PRESERVATION_V4: &str = "content-times-attributes-security-streams-hardlinks";

/// Versões de manifest que esta build lê.
pub const MANIFEST_V1: u16 = 1;
pub const MANIFEST_V2: u16 = 2;
pub const MANIFEST_V3: u16 = 3;
pub const MANIFEST_V4: u16 = 4;
/// Versão de manifest que esta build grava.
pub const MANIFEST_VERSION: u16 = MANIFEST_V4;

/// O manifest desta versão é lido por esta build?
pub const fn manifest_version_supported(v: u16) -> bool {
    v == MANIFEST_V1 || v == MANIFEST_V2 || v == MANIFEST_V3 || v == MANIFEST_V4
}

/// Política de preservação esperada para cada versão de manifest.
pub const fn preservation_for(v: u16) -> &'static str {
    match v {
        MANIFEST_V1 => PRESERVATION_CONTENT_ONLY,
        MANIFEST_V2 | MANIFEST_V3 => PRESERVATION_V2,
        _ => PRESERVATION_V4,
    }
}

/// Limite de um descritor de segurança em SDDL (manifest v4).
pub const MAX_SDDL_BYTES: usize = 64 * 1024;
/// Limite de fluxos alternativos por arquivo ou pasta (manifest v4).
pub const MAX_STREAMS: usize = 256;

/// SDDL aceito no manifest: ASCII imprimível (espaço incluído: as ACEs
/// condicionais do Controle de Acesso Dinâmico têm expressões com espaços),
/// até [`MAX_SDDL_BYTES`]. A forma completa é conferida pelo Windows na
/// restauração. Fora disso, o backup registra `metadataUnreadable`.
pub fn sddl_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_SDDL_BYTES && s.bytes().all(|b| (b' '..=b'~').contains(&b))
}

/// ID de arquivo/pasta no volume (128 bits) em hexadecimal minúsculo.
pub fn file_id_text(id: u128) -> String {
    format!("{id:032x}")
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `<volume 16 hex>:<id 32 hex>` (mesma forma do catálogo).
pub fn is_source_identity(s: &str) -> bool {
    s.split_once(':')
        .is_some_and(|(v, f)| is_lower_hex(v, 16) && is_lower_hex(f, 32))
}

/// Atributos guardados e restaurados: somente leitura, oculto e sistema.
pub const ATTRIBUTE_MASK: u32 = 0x1 | 0x2 | 0x4;
/// Limite do texto de detalhe de um item não copiado.
pub const MAX_SKIP_DETAIL_CHARS: usize = 256;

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
    /// Formato 2: divisão por conteúdo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunking: Option<Chunking>,
    /// Formato 2: chave do identificador de pedaço.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_key: Option<IndexKeyInfo>,
    /// Formato 3: hierarquia de chaves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<KeysInfo>,
    /// Formato 4: pedaços em pacotes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packing: Option<PackingInfo>,
}

/// Pacotes do formato 4 (REPOSITORY_FORMAT §15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PackingInfo {
    pub format: String,
    /// Um pacote é fechado ao passar deste tamanho (um pedaço maior vai
    /// sozinho num pacote).
    pub target_size: u32,
}

impl PackingInfo {
    fn v4() -> Self {
        Self {
            format: PACK_FORMAT.into(),
            target_size: PACK_TARGET_SIZE,
        }
    }
}

/// Hierarquia de chaves do formato 3 (REPOSITORY_FORMAT §12). Os valores
/// identificam os algoritmos; nenhum segredo fica no cabeçalho.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeysInfo {
    /// Senha → KEK (parâmetros no arquivo da senha).
    pub kdf: String,
    /// Subchaves por finalidade.
    pub subkeys: String,
    /// Formato do conjunto de chaves.
    pub keyset: String,
    /// Chave de recuperação.
    pub recovery: String,
}

impl KeysInfo {
    fn v3() -> Self {
        Self {
            kdf: "argon2id-v19".into(),
            subkeys: "hkdf-sha256".into(),
            keyset: "panda-keyset-v1".into(),
            recovery: "required".into(),
        }
    }
}

/// Divisão por conteúdo (formato 2). Fixa por repositório.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Chunking {
    /// `fastcdc-2020` (crate `fastcdc` 5.0.0, normalização nível 1).
    pub algorithm: String,
    pub normalization: u8,
    pub min_size: u32,
    pub avg_size: u32,
    pub max_size: u32,
    /// Origem da semente da tabela GEAR (`hmac-sha256-of-index-key`).
    pub gear_seed: String,
}

/// Chave do identificador de pedaço (formato 2). A chave fica no arquivo
/// [`crate::KEY_FILE`]; aqui só um valor de conferência.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct IndexKeyInfo {
    /// HMAC-SHA-256(chave, domínio de conferência), 64 hex. Não revela a
    /// chave; recusa um arquivo de chave de outro repositório.
    pub check: String,
    /// `none` na Fase 6 (chave em texto claro dentro do repositório); a
    /// Fase 7 a protege com a senha.
    pub protection: String,
}

/// Regra de tamanho dos pedaços de um arquivo, conforme o formato.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentRule {
    /// Formato 1: todos com o tamanho fixo, menos o último (1..=tamanho).
    Fixed(u32),
    /// Formato 2: todos entre mínimo e máximo, menos o último (1..=máximo).
    Cdc { min: u32, max: u32 },
}

impl SegmentRule {
    /// Maior pedaço aceito.
    pub fn max(self) -> u32 {
        match self {
            Self::Fixed(n) => n,
            Self::Cdc { max, .. } => max,
        }
    }

    fn check(self, i: usize, count: usize, len: u32) -> Result<(), String> {
        if len == 0 || len > self.max() {
            return Err("tamanho de pedaço inválido".into());
        }
        let last = i + 1 == count;
        match self {
            Self::Fixed(n) if !last && len != n => {
                Err("pedaço intermediário menor que o tamanho fixo".into())
            }
            Self::Cdc { min, .. } if !last && len < min => {
                Err("pedaço intermediário menor que o mínimo".into())
            }
            _ => Ok(()),
        }
    }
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
            chunking: None,
            index_key: None,
            keys: None,
            packing: None,
        }
    }

    /// Formato 2 com os tamanhos e o valor de conferência da chave dados.
    pub fn v2(min: u32, avg: u32, max: u32, key_check: String) -> Self {
        Self {
            envelope_hash: "blake3-256".into(),
            object_id: OBJECT_ID_V2.into(),
            content_hash: "blake3-256".into(),
            segmentation: CDC_ALGORITHM.into(),
            segment_size: max,
            codec: "none".into(),
            crypto: "none".into(),
            chunking: Some(Chunking {
                algorithm: CDC_ALGORITHM.into(),
                normalization: 1,
                min_size: min,
                avg_size: avg,
                max_size: max,
                gear_seed: CDC_SEED.into(),
            }),
            index_key: Some(IndexKeyInfo {
                check: key_check,
                protection: KEY_PROTECTION_NONE.into(),
            }),
            keys: None,
            packing: None,
        }
    }

    /// Formato 3: como o 2, com compressão e criptografia; a chave de
    /// índice fica no keyset cifrado (sem `index.key`).
    pub fn v3(min: u32, avg: u32, max: u32) -> Self {
        let mut a = Self::v2(min, avg, max, String::new());
        a.codec = CODEC_V3.into();
        a.crypto = CRYPTO_V3.into();
        a.index_key = None;
        a.keys = Some(KeysInfo::v3());
        a
    }

    /// Formato 4: como o 3, com os pedaços em pacotes.
    pub fn v4(min: u32, avg: u32, max: u32) -> Self {
        let mut a = Self::v3(min, avg, max);
        a.packing = Some(PackingInfo::v4());
        a
    }

    /// Formato 5: como o 4, com a tabela GEAR da chave e o preenchimento.
    pub fn v5(min: u32, avg: u32, max: u32) -> Self {
        let mut a = Self::v4(min, avg, max);
        a.codec = CODEC_V5.into();
        if let Some(c) = a.chunking.as_mut() {
            c.gear_seed = CDC_GEAR_V5.into();
        }
        a
    }

    /// Regra dos pedaços (algoritmos já validados).
    pub fn segment_rule(&self) -> SegmentRule {
        match &self.chunking {
            None => SegmentRule::Fixed(self.segment_size),
            Some(c) => SegmentRule::Cdc {
                min: c.min_size,
                max: c.max_size,
            },
        }
    }

    /// Tamanhos da divisão por conteúdo (formato 2).
    pub fn chunk_params(&self) -> Option<crate::chunker::ChunkParams> {
        self.chunking.as_ref().map(|c| crate::chunker::ChunkParams {
            min: c.min_size,
            avg: c.avg_size,
            max: c.max_size,
        })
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
        if ![
            REPO_FORMAT_V1,
            REPO_FORMAT_V2,
            REPO_FORMAT_V3,
            REPO_FORMAT_V4,
            REPO_FORMAT_V5,
        ]
        .contains(&self.format_version)
        {
            return Err(invalid(
                R,
                format!("versão de formato {} não suportada", self.format_version),
            ));
        }
        if !is_canonical_uuid(&self.repository_id) {
            return Err(invalid(R, "identificador do repositório inválido"));
        }
        let stability = if self.is_encrypted() {
            STABILITY_ENCRYPTED
        } else {
            STABILITY_EXPERIMENTAL
        };
        if self.stability != stability {
            return Err(invalid(R, "estabilidade desconhecida"));
        }
        let a = &self.algorithms;
        let ok = if self.format_version == REPO_FORMAT_V1 {
            *a == Algorithms::v1()
        } else if self.is_encrypted() {
            match a.chunk_params() {
                Some(p) => {
                    p.validate()
                        .map_err(|r| invalid(R, format!("divisão em pedaços: {r}")))?;
                    if self.format_version == REPO_FORMAT_V5 {
                        *a == Algorithms::v5(p.min, p.avg, p.max)
                    } else if self.is_packed() {
                        *a == Algorithms::v4(p.min, p.avg, p.max)
                    } else {
                        *a == Algorithms::v3(p.min, p.avg, p.max)
                    }
                }
                None => false,
            }
        } else {
            match (&a.chunking, &a.index_key, a.chunk_params()) {
                (Some(c), Some(k), Some(p)) => {
                    p.validate()
                        .map_err(|r| invalid(R, format!("divisão em pedaços: {r}")))?;
                    *a == Algorithms::v2(p.min, p.avg, p.max, k.check.clone())
                        && c.max_size == a.segment_size
                        && is_lower_hex(&k.check, 64)
                }
                _ => false,
            }
        };
        if !ok {
            return Err(invalid(R, "algoritmos não suportados por esta versão"));
        }
        Ok(())
    }

    /// Formatos 3, 4 e 5: conteúdo e metadados cifrados.
    pub fn is_encrypted(&self) -> bool {
        matches!(
            self.format_version,
            REPO_FORMAT_V3 | REPO_FORMAT_V4 | REPO_FORMAT_V5
        )
    }

    /// Formatos 4 e 5: pedaços em pacotes.
    pub fn is_packed(&self) -> bool {
        matches!(self.format_version, REPO_FORMAT_V4 | REPO_FORMAT_V5)
    }

    /// Formato 5 (R140): tabela GEAR da chave e objetos com preenchimento
    /// Padmé.
    pub fn is_padded(&self) -> bool {
        self.format_version == REPO_FORMAT_V5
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
    /// Manifest v2.
    Directory,
}

/// Datas do Windows (FILETIME: intervalos de 100 ns desde 1601-01-01 UTC),
/// guardadas sem conversão para não perder precisão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Times {
    pub created: u64,
    pub modified: u64,
    /// Manifest v4: data da última mudança do registro do NTFS (muda com
    /// permissões, fluxos, atributos e nomes, mesmo sem mudar a de
    /// modificação).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<u64>,
}

impl Times {
    /// Mesmas datas de criação e de modificação (a de mudança não conta).
    pub fn same_content_times(&self, other: &Times) -> bool {
        self.created == other.created && self.modified == other.modified
    }
}

/// Por que um item da origem não foi copiado (manifest v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkipReason {
    /// Link simbólico, junction ou ponto de montagem (não seguido).
    Link,
    /// Arquivo/pasta que só existe na nuvem (ler baixaria pela rede).
    CloudOnly,
    /// Bloqueado por outro programa (VSS: Fase 8).
    InUse,
    AccessDenied,
    /// Mudou enquanto era lido; o conteúdo lido não foi guardado.
    ChangedDuringRead,
    /// Nome que não pode ser restaurado com segurança.
    InvalidName,
    /// Outro item da mesma pasta tem o mesmo nome sem diferenciar maiúsculas.
    NameCollision,
    /// Caminho mais profundo que o limite do formato.
    TooDeep,
    /// Sumiu entre a listagem e a leitura.
    Vanished,
    /// A própria pasta do repositório (dentro da origem).
    Repository,
    /// Tipo que não é arquivo nem pasta.
    Unsupported,
    ReadError,
    /// Manifest v4: o conteúdo **foi** copiado, mas permissões ou fluxos
    /// alternativos não puderam ser lidos (o item está em `entries`).
    MetadataUnreadable,
}

impl SkipReason {
    pub const ALL: [Self; 13] = [
        Self::Link,
        Self::CloudOnly,
        Self::InUse,
        Self::AccessDenied,
        Self::ChangedDuringRead,
        Self::InvalidName,
        Self::NameCollision,
        Self::TooDeep,
        Self::Vanished,
        Self::Repository,
        Self::Unsupported,
        Self::ReadError,
        Self::MetadataUnreadable,
    ];

    /// Nome estável (o mesmo do manifest).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::CloudOnly => "cloudOnly",
            Self::InUse => "inUse",
            Self::AccessDenied => "accessDenied",
            Self::ChangedDuringRead => "changedDuringRead",
            Self::InvalidName => "invalidName",
            Self::NameCollision => "nameCollision",
            Self::TooDeep => "tooDeep",
            Self::Vanished => "vanished",
            Self::Repository => "repository",
            Self::Unsupported => "unsupported",
            Self::ReadError => "readError",
            Self::MetadataUnreadable => "metadataUnreadable",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// Texto para o usuário.
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Link => "link simbólico ou junction (não seguido)",
            Self::CloudOnly => "só existe na nuvem (não foi baixado)",
            Self::InUse => "em uso por outro programa",
            Self::AccessDenied => "acesso negado",
            Self::ChangedDuringRead => "mudou durante a leitura",
            Self::InvalidName => "nome não suportado",
            Self::NameCollision => "nome repetido (só difere em maiúsculas)",
            Self::TooDeep => "caminho profundo demais",
            Self::Vanished => "foi apagado durante o backup",
            Self::Repository => "é o próprio repositório de backup",
            Self::Unsupported => "tipo de item não suportado",
            Self::ReadError => "erro de leitura",
            Self::MetadataUnreadable => {
                "permissões ou fluxos alternativos não lidos (o conteúdo foi copiado)"
            }
        }
    }
}

/// Item encontrado na origem e **não** copiado. Nunca é restaurado; existe
/// para que nada seja descartado em silêncio (CLAUDE.md, regra 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Skipped {
    pub path: Vec<Name>,
    pub reason: SkipReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Skipped {
    pub fn display_path(&self) -> String {
        display_path(&self.path)
    }

    fn validate(&self) -> Result<(), String> {
        if self.path.is_empty() || self.path.len() > MAX_PATH_DEPTH + 1 {
            return Err("caminho vazio ou profundo demais".into());
        }
        for n in &self.path {
            // Nomes inválidos são justamente um motivo de não copiar; só a
            // forma canônica e o tamanho são exigidos.
            if let Name::Wtf16(w) = n
                && String::from_utf16(&w.wtf16).is_ok()
            {
                return Err("nome em forma não canônica".into());
            }
            if n.units().is_empty() || n.units().len() > 32_767 {
                return Err("nome vazio ou longo demais".into());
            }
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.chars().count() > MAX_SKIP_DETAIL_CHARS)
        {
            return Err("detalhe longo demais".into());
        }
        Ok(())
    }
}

pub fn display_path(path: &[Name]) -> String {
    path.iter()
        .map(Name::display)
        .collect::<Vec<_>>()
        .join("\\")
}

/// Chave de colisão de um caminho inteiro.
pub fn path_key(path: &[Name]) -> Vec<Vec<u16>> {
    path.iter().map(Name::collision_key).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Segment {
    pub object_id: String,
    pub len: u32,
}

/// Manifest v4: fluxo alternativo de dados de um arquivo ou pasta
/// (`arquivo:nome`), guardado como qualquer conteúdo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StreamEntry {
    /// Nome sem `:` e sem o tipo (`Zone.Identifier`).
    pub name: Name,
    pub size: u64,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
}

impl StreamEntry {
    fn validate(&self, rule: SegmentRule) -> Result<(), String> {
        self.name.validate().map_err(|r| format!("fluxo: {r}"))?;
        check_content(self.content_hash.as_str(), &self.segments, self.size, rule)
            .map_err(|r| format!("fluxo {}: {r}", self.name.display()))
    }
}

/// Hash, pedaços e tamanho coerentes (arquivo ou fluxo).
fn check_content(
    hash: &str,
    segments: &[Segment],
    size: u64,
    rule: SegmentRule,
) -> Result<(), String> {
    if Id::parse(hash).is_none() {
        return Err("hash de conteúdo inválido".into());
    }
    let mut total: u64 = 0;
    let count = segments.len();
    for (i, s) in segments.iter().enumerate() {
        if Id::parse(&s.object_id).is_none() {
            return Err("identificador de objeto inválido".into());
        }
        rule.check(i, count, s.len)?;
        total = total
            .checked_add(u64::from(s.len))
            .ok_or("soma dos pedaços estoura")?;
    }
    if total != size {
        return Err("soma dos pedaços difere do tamanho".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    pub path: Vec<Name>,
    pub kind: EntryKind,
    /// Tamanho do arquivo; 0 para pastas.
    pub size: u64,
    /// BLAKE3-256 do conteúdo completo do arquivo original. Ausente em pastas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
    /// Manifest v2; ausente quando não pôde ser lido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<Times>,
    /// Manifest v2: só os bits de [`ATTRIBUTE_MASK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<u32>,
    /// Manifest v3: ID do arquivo/pasta no volume da origem
    /// ([`file_id_text`]); ausente quando não pôde ser lido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    /// Manifest v4: índice em [`Manifest::security_descriptors`] (dono,
    /// grupo e DACL); ausente quando não pôde ser lido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<u32>,
    /// Manifest v4: fluxos alternativos de dados.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streams: Vec<StreamEntry>,
    /// Manifest v4: outro nome do mesmo arquivo (hard link) que vem antes
    /// no manifest. A entrada continua completa (restaurada sozinha, vira
    /// um arquivo comum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_link: Option<Vec<Name>>,
}

impl Entry {
    pub fn display_path(&self) -> String {
        display_path(&self.path)
    }

    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }

    pub fn object_ids(&self) -> impl Iterator<Item = Option<Id>> + '_ {
        self.all_segments().map(|s| Id::parse(&s.object_id))
    }

    /// Pedaços do conteúdo **e** dos fluxos alternativos: tudo o que a
    /// entrada referencia no repositório (verificação, coleta, cópias).
    pub fn all_segments(&self) -> impl Iterator<Item = &Segment> + '_ {
        self.segments
            .iter()
            .chain(self.streams.iter().flat_map(|s| s.segments.iter()))
    }

    fn validate(&self, rule: SegmentRule, version: u16) -> Result<(), String> {
        if self.path.is_empty() || self.path.len() > MAX_PATH_DEPTH {
            return Err("caminho vazio ou profundo demais".into());
        }
        for n in &self.path {
            n.validate()?;
        }
        if version == MANIFEST_V1
            && (self.kind != EntryKind::File || self.times.is_some() || self.attributes.is_some())
        {
            return Err("campo não existe na versão 1".into());
        }
        if let Some(id) = &self.file_id {
            if version < MANIFEST_V3 {
                return Err("ID de arquivo não existe antes da versão 3".into());
            }
            if !is_lower_hex(id, 32) {
                return Err("ID de arquivo inválido".into());
            }
        }
        if self.attributes.is_some_and(|a| a & !ATTRIBUTE_MASK != 0) {
            return Err("atributos fora do conjunto suportado".into());
        }
        let v4_fields = self.security.is_some()
            || !self.streams.is_empty()
            || self.hard_link.is_some()
            || self.times.is_some_and(|t| t.changed.is_some());
        if v4_fields && version < MANIFEST_V4 {
            return Err(
                "permissões, fluxos, hard link e data de mudança só existem na versão 4".into(),
            );
        }
        if self.streams.len() > MAX_STREAMS {
            return Err("fluxos alternativos demais".into());
        }
        let mut stream_names = HashSet::new();
        for s in &self.streams {
            s.validate(rule)?;
            if !stream_names.insert(s.name.collision_key()) {
                return Err("fluxo repetido".into());
            }
        }
        if self.kind == EntryKind::Directory {
            if self.size != 0 || !self.segments.is_empty() || self.content_hash.is_some() {
                return Err("pasta com conteúdo".into());
            }
            if self.hard_link.is_some() {
                return Err("pasta não tem hard link".into());
            }
            return Ok(());
        }
        let hash = self.content_hash.as_deref().unwrap_or_default();
        check_content(hash, &self.segments, self.size, rule)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    /// Versão do manifest ([`MANIFEST_V1`] ou [`MANIFEST_V2`]).
    pub format_version: u16,
    pub repository_id: String,
    pub snapshot_id: String,
    pub created_at: String,
    /// O que é preservado na restauração.
    pub preservation: String,
    /// Manifest v4: descritores de segurança (SDDL) usados pelas entradas,
    /// cada um uma vez (muitas pastas repetem as mesmas permissões).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub security_descriptors: Vec<String>,
    /// Manifest v2: nome da pasta de origem (o caminho completo fica só no
    /// catálogo cifrado).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<Name>,
    /// Manifest v3: identidade da pasta de origem (volume + ID,
    /// [`is_source_identity`]). Liga snapshots da mesma pasta mesmo que o
    /// caminho ou a letra da unidade mudem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_identity: Option<String>,
    /// A partir da v2, as pastas vêm antes do que está dentro delas.
    pub entries: Vec<Entry>,
    /// Manifest v2: itens da origem que não foram copiados.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
}

impl Manifest {
    pub fn validate(
        &self,
        repository_id: &str,
        snapshot_id: &str,
        rule: SegmentRule,
    ) -> Result<(), InvalidRecord> {
        const R: &str = "manifest";
        let v = self.format_version;
        if !manifest_version_supported(v) {
            return Err(invalid(R, format!("versão {v} não suportada")));
        }
        if self.repository_id != repository_id {
            return Err(invalid(R, "pertence a outro repositório"));
        }
        if self.snapshot_id != snapshot_id || !is_canonical_uuid(&self.snapshot_id) {
            return Err(invalid(R, "snapshot não confere"));
        }
        if self.preservation != preservation_for(v) {
            return Err(invalid(R, "política de preservação desconhecida"));
        }
        if v == MANIFEST_V1 && (self.source_label.is_some() || !self.skipped.is_empty()) {
            return Err(invalid(R, "campo não existe na versão 1"));
        }
        if let Some(sid) = &self.source_identity {
            if v < MANIFEST_V3 {
                return Err(invalid(
                    R,
                    "identidade da origem não existe antes da versão 3",
                ));
            }
            if !is_source_identity(sid) {
                return Err(invalid(R, "identidade da origem inválida"));
            }
        }
        if let Some(label) = &self.source_label {
            label
                .validate()
                .map_err(|r| invalid(R, format!("nome da origem: {r}")))?;
        }
        if !self.security_descriptors.is_empty() && v < MANIFEST_V4 {
            return Err(invalid(R, "permissões só existem na versão 4"));
        }
        if self.security_descriptors.iter().any(|s| !sddl_ok(s)) {
            return Err(invalid(R, "descritor de segurança inválido"));
        }
        let descriptors = self.security_descriptors.len();
        // Arquivos já vistos (caminho sem maiúsculas → hash e tamanho), para
        // conferir os hard links.
        let mut files: HashMap<Vec<Vec<u16>>, (&str, u64)> = HashMap::new();
        // Caminho (sem maiúsculas) → é pasta?
        let mut seen: HashMap<Vec<Vec<u16>>, bool> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            e.validate(rule, v)
                .map_err(|r| invalid(R, format!("entrada {i}: {r}")))?;
            if e.security.is_some_and(|s| s as usize >= descriptors) {
                return Err(invalid(R, format!("entrada {i}: permissões inexistentes")));
            }
            if let Some(target) = &e.hard_link {
                let ok = target.iter().all(|n| n.validate().is_ok())
                    && files.get(&path_key(target)).is_some_and(|&(h, size)| {
                        Some(h) == e.content_hash.as_deref() && size == e.size
                    });
                if !ok {
                    return Err(invalid(
                        R,
                        format!(
                            "entrada {i}: hard link para um arquivo que não vem antes ou tem outro conteúdo"
                        ),
                    ));
                }
            }
            let key = path_key(&e.path);
            if v >= MANIFEST_V2 && key.len() > 1 && seen.get(&key[..key.len() - 1]) != Some(&true) {
                return Err(invalid(
                    R,
                    format!("entrada {i}: a pasta que a contém não vem antes"),
                ));
            }
            if !e.is_dir() {
                files.insert(
                    key.clone(),
                    (e.content_hash.as_deref().unwrap_or_default(), e.size),
                );
            }
            if seen.insert(key, e.is_dir()).is_some() {
                return Err(invalid(R, format!("entrada {i}: caminho repetido")));
            }
        }
        for (i, s) in self.skipped.iter().enumerate() {
            s.validate()
                .map_err(|r| invalid(R, format!("item não copiado {i}: {r}")))?;
            if s.reason == SkipReason::MetadataUnreadable && v < MANIFEST_V4 {
                return Err(invalid(
                    R,
                    format!("item não copiado {i}: motivo da versão 4"),
                ));
            }
        }
        Ok(())
    }

    pub fn file_count(&self) -> u64 {
        self.entries.iter().filter(|e| !e.is_dir()).count() as u64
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

    const FIXED10: SegmentRule = SegmentRule::Fixed(10);

    fn entry(size: u64, lens: &[u32]) -> Entry {
        Entry {
            path: vec![Name::Text("a".into())],
            kind: EntryKind::File,
            size,
            content_hash: Some("0".repeat(64)),
            segments: lens
                .iter()
                .map(|&len| Segment {
                    object_id: "1".repeat(64),
                    len,
                })
                .collect(),
            times: None,
            attributes: None,
            file_id: None,
            security: None,
            streams: Vec::new(),
            hard_link: None,
        }
    }

    fn dir(path: &[&str]) -> Entry {
        Entry {
            path: path.iter().map(|p| Name::Text((*p).into())).collect(),
            kind: EntryKind::Directory,
            size: 0,
            content_hash: None,
            segments: Vec::new(),
            times: Some(Times {
                created: 1,
                modified: 2,
                changed: None,
            }),
            attributes: Some(0),
            file_id: None,
            security: None,
            streams: Vec::new(),
            hard_link: None,
        }
    }

    const REPO: &str = "11111111-1111-4111-8111-111111111111";
    const SNAP: &str = "22222222-2222-4222-8222-222222222222";

    fn manifest(version: u16, entries: Vec<Entry>) -> Manifest {
        Manifest {
            format_version: version,
            repository_id: REPO.into(),
            snapshot_id: SNAP.into(),
            created_at: "t".into(),
            security_descriptors: Vec::new(),
            preservation: preservation_for(version).into(),
            source_label: None,
            source_identity: None,
            entries,
            skipped: Vec::new(),
        }
    }

    #[test]
    fn entry_segment_rules() {
        entry(0, &[]).validate(FIXED10, MANIFEST_V2).unwrap();
        entry(25, &[10, 10, 5])
            .validate(FIXED10, MANIFEST_V2)
            .unwrap();
        assert!(
            entry(25, &[10, 5, 10])
                .validate(FIXED10, MANIFEST_V2)
                .is_err()
        );
        assert!(
            entry(26, &[10, 10, 5])
                .validate(FIXED10, MANIFEST_V2)
                .is_err()
        );
        assert!(entry(11, &[11]).validate(FIXED10, MANIFEST_V2).is_err());
        assert!(entry(0, &[0]).validate(FIXED10, MANIFEST_V2).is_err());
        let mut no_hash = entry(0, &[]);
        no_hash.content_hash = None;
        assert!(no_hash.validate(FIXED10, MANIFEST_V2).is_err());
        let mut bad_attr = entry(0, &[]);
        bad_attr.attributes = Some(0x20);
        assert!(bad_attr.validate(FIXED10, MANIFEST_V2).is_err());
    }

    fn named(name: &str, hash: char) -> Entry {
        Entry {
            path: vec![Name::Text(name.into())],
            content_hash: Some(hash.to_string().repeat(64)),
            ..entry(5, &[5])
        }
    }

    fn stream(name: &str, size: u64, lens: &[u32]) -> StreamEntry {
        StreamEntry {
            name: Name::Text(name.into()),
            size,
            content_hash: "3".repeat(64),
            segments: lens
                .iter()
                .map(|&len| Segment {
                    object_id: "4".repeat(64),
                    len,
                })
                .collect(),
        }
    }

    #[test]
    fn version_4_fields_and_their_limits() {
        let ok = |m: &Manifest| m.validate(REPO, SNAP, FIXED10);
        // Um manifest v4 completo passa.
        let mut a = named("a", '1');
        a.security = Some(0);
        a.streams = vec![stream("Zone.Identifier", 26, &[10, 10, 6])];
        a.times = Some(Times {
            created: 1,
            modified: 2,
            changed: Some(3),
        });
        let mut b = named("b", '1');
        b.hard_link = Some(vec![Name::Text("A".into())]);
        b.security = Some(0);
        let mut m = manifest(MANIFEST_V4, vec![a.clone(), b.clone()]);
        m.security_descriptors = vec!["O:BAG:SYD:(A;;FA;;;SY)".into()];
        m.skipped.push(Skipped {
            path: vec![Name::Text("c".into())],
            reason: SkipReason::MetadataUnreadable,
            detail: Some("permissões".into()),
        });
        ok(&m).unwrap();
        assert_eq!(m.entries[0].all_segments().count(), 4);

        // Nada disso existe antes da versão 4.
        for v in [MANIFEST_V2, MANIFEST_V3] {
            assert!(a.validate(FIXED10, v).is_err());
            assert!(b.validate(FIXED10, v).is_err());
            let mut m3 = m.clone();
            m3.format_version = v;
            m3.preservation = preservation_for(v).into();
            assert!(ok(&m3).is_err(), "versão {v}");
            let mut only_skip = manifest(v, vec![]);
            only_skip.skipped = m.skipped.clone();
            assert!(ok(&only_skip).is_err(), "motivo novo na versão {v}");
            let mut only_table = manifest(v, vec![]);
            only_table.security_descriptors = m.security_descriptors.clone();
            assert!(ok(&only_table).is_err(), "tabela na versão {v}");
            let mut changed = manifest(v, vec![named("x", '1')]);
            changed.entries[0].times = a.times;
            assert!(ok(&changed).is_err(), "data de mudança na versão {v}");
        }
        // A preservação tem de ser a da versão.
        let mut wrong = m.clone();
        wrong.preservation = PRESERVATION_V2.into();
        assert!(ok(&wrong).is_err());

        // Permissões: índice fora da tabela e descritores ruins.
        let mut conditional = m.clone();
        conditional.security_descriptors =
            vec![r#"D:(XA;;FX;;;S-1-1-0;(@User.Title == "PM"))"#.into()];
        ok(&conditional).unwrap();
        let mut out = m.clone();
        out.entries[0].security = Some(1);
        assert!(ok(&out).is_err());
        for bad in [
            String::new(),
            "O:BA\nD:".into(),
            "D:(A;;FA;;;Usuário)".into(),
            "D:".repeat(MAX_SDDL_BYTES),
        ] {
            let mut t = m.clone();
            t.security_descriptors = vec![bad.clone()];
            assert!(ok(&t).is_err(), "{bad:.20}");
        }

        // Fluxos: repetidos (sem maiúsculas), nome perigoso, pedaços que
        // não fecham, demais.
        for streams in [
            vec![stream("x", 1, &[1]), stream("X", 1, &[1])],
            vec![stream("a:b", 1, &[1])],
            vec![stream("x", 2, &[1])],
            vec![stream("x", 11, &[11])],
            (0..=MAX_STREAMS)
                .map(|i| stream(&format!("s{i}"), 1, &[1]))
                .collect(),
        ] {
            let mut t = m.clone();
            t.entries[0].streams = streams;
            assert!(ok(&t).is_err());
        }
        // Pasta pode ter fluxo, mas não hard link.
        let mut d = dir(&["p"]);
        d.streams = vec![stream("x", 1, &[1])];
        manifest(MANIFEST_V4, vec![d.clone()])
            .validate(REPO, SNAP, FIXED10)
            .unwrap();
        d.hard_link = Some(vec![Name::Text("a".into())]);
        assert!(ok(&manifest(MANIFEST_V4, vec![named("a", '1'), d])).is_err());

        // Hard link: o alvo vem antes e tem o mesmo conteúdo.
        let mut after = m.clone();
        after.entries.swap(0, 1);
        assert!(ok(&after).is_err(), "alvo depois");
        let mut other = m.clone();
        other.entries[1].content_hash = Some("2".repeat(64));
        assert!(ok(&other).is_err(), "outro conteúdo");
        let mut missing = m.clone();
        missing.entries[1].hard_link = Some(vec![Name::Text("z".into())]);
        assert!(ok(&missing).is_err(), "alvo inexistente");
        let mut to_self = m.clone();
        to_self.entries[1].hard_link = Some(vec![Name::Text("b".into())]);
        assert!(ok(&to_self).is_err(), "para si mesmo");
    }

    #[test]
    fn cdc_segment_rules() {
        let cdc = SegmentRule::Cdc { min: 4, max: 10 };
        entry(0, &[]).validate(cdc, MANIFEST_V3).unwrap();
        entry(17, &[4, 10, 3]).validate(cdc, MANIFEST_V3).unwrap();
        entry(3, &[3]).validate(cdc, MANIFEST_V3).unwrap();
        // Intermediário abaixo do mínimo, acima do máximo, zero, soma errada.
        assert!(entry(10, &[3, 7]).validate(cdc, MANIFEST_V3).is_err());
        assert!(entry(15, &[4, 11]).validate(cdc, MANIFEST_V3).is_err());
        assert!(entry(4, &[4, 0]).validate(cdc, MANIFEST_V3).is_err());
        assert!(entry(9, &[4, 4]).validate(cdc, MANIFEST_V3).is_err());
        // O mesmo manifest não passa como formato 1 (tamanho fixo).
        assert!(
            entry(17, &[4, 10, 3])
                .validate(FIXED10, MANIFEST_V3)
                .is_err()
        );
    }

    #[test]
    fn directories_need_no_content_and_come_before_their_children() {
        let mut child = entry(0, &[]);
        child.path = vec![Name::Text("d".into()), Name::Text("f".into())];
        manifest(MANIFEST_V2, vec![dir(&["d"]), child.clone()])
            .validate(REPO, SNAP, FIXED10)
            .unwrap();
        // Filho antes da pasta, ou sem a pasta.
        assert!(
            manifest(MANIFEST_V2, vec![child.clone(), dir(&["d"])])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
        assert!(
            manifest(MANIFEST_V2, vec![child.clone()])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
        // Pai que é arquivo.
        let mut file_d = entry(0, &[]);
        file_d.path = vec![Name::Text("D".into())];
        assert!(
            manifest(MANIFEST_V2, vec![file_d, child])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
        // Pasta com conteúdo.
        let mut fat = dir(&["x"]);
        fat.size = 1;
        assert!(
            manifest(MANIFEST_V2, vec![fat])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
        // Pasta e arquivo com o mesmo nome.
        assert!(
            manifest(MANIFEST_V2, vec![dir(&["a"]), entry(0, &[])])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
    }

    #[test]
    fn version_1_rejects_version_2_fields() {
        manifest(MANIFEST_V1, vec![entry(0, &[])])
            .validate(REPO, SNAP, FIXED10)
            .unwrap();
        assert!(
            manifest(MANIFEST_V1, vec![dir(&["d"])])
                .validate(REPO, SNAP, FIXED10)
                .is_err()
        );
        let mut m = manifest(MANIFEST_V1, vec![]);
        m.skipped.push(Skipped {
            path: vec![Name::Text("x".into())],
            reason: SkipReason::InUse,
            detail: None,
        });
        assert!(m.validate(REPO, SNAP, FIXED10).is_err());
        let mut m = manifest(MANIFEST_V1, vec![]);
        m.preservation = PRESERVATION_V2.into();
        assert!(m.validate(REPO, SNAP, FIXED10).is_err());
        for v in [0, 5] {
            assert!(manifest(v, vec![]).validate(REPO, SNAP, FIXED10).is_err());
        }
    }

    #[test]
    fn version_3_identities_are_checked_and_absent_before() {
        let mut f = entry(0, &[]);
        f.file_id = Some(file_id_text(0x1234));
        let mut d = dir(&["d"]);
        d.file_id = Some(file_id_text(7));
        let mut m = manifest(MANIFEST_V3, vec![d.clone(), f.clone()]);
        m.source_identity = Some(format!("{:016x}:{}", 0xabcu64, file_id_text(9)));
        m.validate(REPO, SNAP, FIXED10).unwrap();
        // Formas inválidas.
        for bad in [
            "ABC",
            "",
            "0g000000000000000000000000000000",
            &"0".repeat(31),
        ] {
            let mut x = m.clone();
            x.entries[1].file_id = Some(bad.into());
            assert!(x.validate(REPO, SNAP, FIXED10).is_err(), "{bad:?}");
        }
        for bad in ["x", "0000000000000000:00", &file_id_text(1)] {
            let mut x = m.clone();
            x.source_identity = Some(bad.into());
            assert!(x.validate(REPO, SNAP, FIXED10).is_err(), "{bad:?}");
        }
        // Campos v3 recusados em v1/v2.
        for v in [MANIFEST_V1, MANIFEST_V2] {
            let mut x = manifest(v, vec![f.clone()]);
            assert!(x.validate(REPO, SNAP, FIXED10).is_err());
            x.entries[0].file_id = None;
            x.source_identity = m.source_identity.clone();
            assert!(x.validate(REPO, SNAP, FIXED10).is_err());
        }
        // v3 sem IDs (não puderam ser lidos) continua válido.
        manifest(MANIFEST_V3, vec![entry(0, &[])])
            .validate(REPO, SNAP, FIXED10)
            .unwrap();
    }

    #[test]
    fn skipped_items_keep_invalid_names_but_bounded_detail() {
        let mut m = manifest(MANIFEST_V2, vec![]);
        m.skipped.push(Skipped {
            path: vec![Name::Text("con\u{1}trole".into())],
            reason: SkipReason::InvalidName,
            detail: Some("x".repeat(MAX_SKIP_DETAIL_CHARS)),
        });
        m.validate(REPO, SNAP, FIXED10).unwrap();
        m.skipped[0].detail = Some("x".repeat(MAX_SKIP_DETAIL_CHARS + 1));
        assert!(m.validate(REPO, SNAP, FIXED10).is_err());
    }

    #[test]
    fn version_1_json_from_phase_2_still_parses() {
        let json = r#"{"formatVersion":1,"repositoryId":"11111111-1111-4111-8111-111111111111","snapshotId":"22222222-2222-4222-8222-222222222222","createdAt":"t","preservation":"content-only","entries":[{"path":["a"],"kind":"file","size":0,"contentHash":"0000000000000000000000000000000000000000000000000000000000000000","segments":[]}]}"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        m.validate(REPO, SNAP, FIXED10).unwrap();
        assert_eq!(m.entries[0].content_hash.as_deref(), Some(&*"0".repeat(64)));
    }

    #[test]
    fn skip_reason_names_match_the_manifest() {
        for r in SkipReason::ALL {
            assert_eq!(
                serde_json::to_value(r).unwrap(),
                serde_json::Value::String(r.as_str().into())
            );
            assert_eq!(SkipReason::from_name(r.as_str()), Some(r));
        }
        assert_eq!(SkipReason::from_name("x"), None);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let json = r#"{"objectId":"aa","len":1,"extra":true}"#;
        assert!(serde_json::from_str::<Segment>(json).is_err());
    }
}
