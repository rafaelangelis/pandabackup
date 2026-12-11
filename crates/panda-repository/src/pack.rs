//! Formato 4 (Fase 14b, ADR-040): pedaços guardados em **pacotes**.
//!
//! Cada pedaço continua num envelope cifrado próprio, idêntico ao objeto do
//! formato 3 (mesma chave, mesmo contexto autenticado com o id do pedaço);
//! o que muda é onde ele fica. REPOSITORY_FORMAT.md §15.
//!
//! Pacote (`packs\xx\<BLAKE3 do arquivo inteiro>`):
//!
//! ```text
//! offset   tamanho  campo
//! 0        4        magic "PBPK"
//! 4        2        versão do pacote, u16 LE (= 1)
//! 6        2        reservado (= 0)
//! 8        ...      envelopes dos pedaços, um depois do outro
//! I        n        índice do pacote: envelope cifrado (tipo PackIndex,
//!                   chave de metadados, nome lógico = BLAKE3 hex dos
//!                   bytes [0, I))
//! I+n      8        I, u64 LE
//! I+n+8    4        n, u32 LE
//! I+n+12   4        magic "PBPT"
//! ```
//!
//! Conteúdo do índice do pacote: `versão u16 (= 1) ‖ reservado u16 (= 0) ‖
//! quantidade u32 ‖ entradas`, cada entrada `id do pedaço (32) ‖ posição
//! u64 ‖ tamanho do envelope u32`. As entradas cobrem `[8, I)` sem buraco
//! nem sobreposição, em ordem.
//!
//! Índice do repositório (`index\<BLAKE3 do envelope>`): envelope cifrado
//! (tipo RepoIndex, chave de metadados, nome lógico `index`) com
//! `versão u16 (= 1) ‖ reservado u16 ‖ quantidade de pacotes u32` e, por
//! pacote, `id do pacote (32) ‖ tamanho do arquivo u64 ‖ quantidade u32 ‖
//! entradas` (mesma forma do índice do pacote). É o mapa pedaço → pacote,
//! lido ao abrir; pode ser refeito a partir dos índices no fim dos pacotes
//! ([`Repository::rebuild_index`]).
//!
//! Ordem de gravação (mesma regra do formato 3: nada aponta para o que
//! ainda não está no disco): pacote (temporário → flush → releitura pelo
//! mesmo handle e comparação → rename sem substituir) → arquivo de índice
//! com os pacotes publicados → manifest → commit. Queda antes do índice:
//! pacote órfão (a coleta apaga). Queda depois do índice e antes do
//! commit: pedaços indexados que nenhum snapshot usa (reaproveitados pelo
//! próximo backup ou apagados pela coleta).

use crate::envelope::{self, Id, Kind};
use crate::fault::FaultPoint;
use crate::{Published, RepoError, Repository, StagePoints, read_dir, read_file};
use panda_fs_windows::perf;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;

pub const PACKS_DIR: &str = "packs";
pub const INDEX_DIR: &str = "index";
const PACK_MAGIC: [u8; 4] = *b"PBPK";
const PACK_VERSION: u16 = 1;
const TRAILER_MAGIC: [u8; 4] = *b"PBPT";
/// Bytes antes do primeiro pedaço.
pub const PACK_HEADER_LEN: u64 = 8;
/// Bytes depois do índice do pacote.
pub const TRAILER_LEN: u64 = 16;
const INDEX_VERSION: u16 = 1;
const ENTRY_LEN: usize = 32 + 8 + 4;
/// Nome lógico autenticado dos arquivos de `index\`.
const INDEX_NAME: &str = "index";
/// Maior pacote aceito ao ler: o alvo (16 MiB), mais um pedaço inteiro (o
/// pacote fecha **depois** de passar do alvo, ou um pedaço grande vai
/// sozinho) e o índice de um pacote cheio de pedaços mínimos, com folga.
pub const MAX_PACK_BYTES: u64 = 64 * 1024 * 1024;
/// Entradas num pacote (pedaço mínimo cifrado ≈ 97 bytes → ~173 mil num
/// pacote de 16 MiB).
const MAX_PACK_ENTRIES: u32 = 1 << 20;
/// Pedaços por arquivo de índice e tamanho máximo dele.
const MAX_INDEX_ENTRIES: usize = 1_000_000;
pub const MAX_INDEX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Pacotes publicados que esperam no máximo isto por um arquivo de índice
/// (~1 GiB): um backup grande que cai no meio não perde o que já gravou.
const INDEX_EVERY_PACKS: usize = 64;

#[cfg(test)]
thread_local! {
    /// Testes: alvo do pacote e pacotes por arquivo de índice menores, para
    /// exercitar vários pacotes e índices sem gravar centenas de MiB.
    pub(crate) static TEST_LIMITS: std::cell::Cell<Option<(u64, usize)>> =
        const { std::cell::Cell::new(None) };
}

fn index_every() -> usize {
    #[cfg(test)]
    if let Some((_, n)) = TEST_LIMITS.with(std::cell::Cell::get) {
        return n;
    }
    INDEX_EVERY_PACKS
}

pub(crate) const PACK_POINTS: StagePoints = StagePoints {
    temp_written: Some(FaultPoint::PackTempWritten),
    before_publish: Some(FaultPoint::PackBeforePublish),
    published: Some(FaultPoint::PackPublished),
};
pub(crate) const INDEX_POINTS: StagePoints = StagePoints {
    temp_written: Some(FaultPoint::IndexTempWritten),
    before_publish: Some(FaultPoint::IndexBeforePublish),
    published: Some(FaultPoint::IndexPublished),
};

/// Um pedaço dentro de um pacote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackEntry {
    pub id: Id,
    /// Posição do envelope no pacote.
    pub offset: u64,
    /// Tamanho do envelope.
    pub len: u32,
}

impl PackEntry {
    fn end(&self) -> u64 {
        self.offset + u64::from(self.len)
    }
}

/// Um pacote como o índice do repositório o descreve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackMeta {
    pub id: Id,
    /// Tamanho do arquivo do pacote.
    pub size: u64,
    pub entries: Vec<PackEntry>,
}

/// Mapa pedaço → pacote (todos os arquivos de `index\` juntos).
#[derive(Default)]
pub(crate) struct PackIndex {
    pub(crate) packs: Vec<PackMeta>,
    by_pack: HashMap<Id, u32>,
    chunks: HashMap<Id, (u32, u32)>,
    /// Arquivos de `index\` lidos.
    pub(crate) files: Vec<Id>,
    /// Arquivos de `index\` que não puderam ser usados (corrompidos,
    /// adulterados): os pedaços deles aparecem como ausentes e a
    /// verificação acusa; `repo indice --refazer` refaz o índice.
    pub(crate) problems: Vec<String>,
}

impl PackIndex {
    /// Acrescenta um pacote. Pacote já conhecido: ignorado (o mesmo pacote
    /// pode estar em dois arquivos de índice depois de uma queda).
    fn add(&mut self, meta: PackMeta) {
        if self.by_pack.contains_key(&meta.id) {
            return;
        }
        let p = u32::try_from(self.packs.len()).unwrap_or(u32::MAX);
        for (i, e) in meta.entries.iter().enumerate() {
            // O mais recente vale: um pedaço regravado porque o pacote
            // antigo sumiu passa a apontar para o pacote novo.
            self.chunks
                .insert(e.id, (p, u32::try_from(i).unwrap_or(u32::MAX)));
        }
        self.by_pack.insert(meta.id, p);
        self.packs.push(meta);
    }

    pub(crate) fn locate(&self, id: Id) -> Option<(&PackMeta, PackEntry)> {
        let &(p, i) = self.chunks.get(&id)?;
        let meta = self.packs.get(p as usize)?;
        Some((meta, *meta.entries.get(i as usize)?))
    }

    pub(crate) fn contains_pack(&self, id: Id) -> bool {
        self.by_pack.contains_key(&id)
    }

    /// Pedaços localizados (cada id uma vez) e o tamanho do envelope.
    pub(crate) fn chunk_sizes(&self) -> impl Iterator<Item = (Id, u64)> + '_ {
        self.chunks
            .keys()
            .filter_map(|&id| self.locate(id).map(|(_, e)| (id, u64::from(e.len))))
    }
}

/// Estado do formato 4 de um repositório aberto.
pub(crate) struct PackStore {
    pub(crate) index: PackIndex,
    /// Pacote em montagem (só na memória).
    building: Vec<u8>,
    building_entries: Vec<PackEntry>,
    building_ids: HashMap<Id, usize>,
    /// Pacotes publicados que ainda não estão em nenhum arquivo de
    /// `index\` (posições em `index.packs`).
    unindexed: Vec<u32>,
    /// Último pacote aberto para leitura (restauração lê em sequência).
    reader: Mutex<Option<(u32, std::fs::File)>>,
}

impl std::fmt::Debug for PackStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackStore")
            .field("packs", &self.index.packs.len())
            .field("chunks", &self.index.chunks.len())
            .field("index_files", &self.index.files.len())
            .field("building_bytes", &self.building.len())
            .field("unindexed", &self.unindexed.len())
            .finish_non_exhaustive()
    }
}

impl PackStore {
    pub(crate) fn new(index: PackIndex) -> Self {
        Self {
            index,
            building: Vec::new(),
            building_entries: Vec::new(),
            building_ids: HashMap::new(),
            unindexed: Vec::new(),
            reader: Mutex::new(None),
        }
    }
}

fn corrupt(what: impl Into<String>) -> RepoError {
    RepoError::PackCorrupt(what.into())
}

/// Leitura sequencial de um conteúdo binário com limites.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(s)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Some(u64::from_le_bytes(a))
    }
    fn id(&mut self) -> Option<Id> {
        let b = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(b);
        Some(Id(a))
    }
    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}

fn put_entries(out: &mut Vec<u8>, entries: &[PackEntry]) {
    for e in entries {
        out.extend_from_slice(&e.id.0);
        out.extend_from_slice(&e.offset.to_le_bytes());
        out.extend_from_slice(&e.len.to_le_bytes());
    }
}

fn read_entries(c: &mut Cursor<'_>, count: u32) -> Option<Vec<PackEntry>> {
    if count == 0 || count > MAX_PACK_ENTRIES {
        return None;
    }
    // Cada entrada ocupa ENTRY_LEN bytes: a quantidade declarada não pode
    // passar do que sobrou (nada de reservar memória por um número falso).
    if (count as usize).checked_mul(ENTRY_LEN)? > c.bytes.len() - c.at {
        return None;
    }
    let mut v = Vec::with_capacity(count as usize);
    for _ in 0..count {
        v.push(PackEntry {
            id: c.id()?,
            offset: c.u64()?,
            len: c.u32()?,
        });
    }
    Some(v)
}

/// Entradas de um pacote cobrem `[8, data_end)` em ordem, sem buraco nem
/// sobreposição, cada uma com pelo menos um envelope cifrado vazio, e ids
/// sem repetição.
fn entries_ok(entries: &[PackEntry], data_end: u64) -> bool {
    let mut at = PACK_HEADER_LEN;
    let mut ids = HashSet::with_capacity(entries.len());
    for e in entries {
        if e.offset != at || u64::from(e.len) < envelope::ENC_OVERHEAD || !ids.insert(e.id) {
            return false;
        }
        at = e.end();
    }
    !entries.is_empty() && at == data_end
}

fn encode_pack_index(entries: &[PackEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + entries.len() * ENTRY_LEN);
    out.extend_from_slice(&INDEX_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    put_entries(&mut out, entries);
    out
}

fn decode_pack_index(plain: &[u8], data_end: u64) -> Option<Vec<PackEntry>> {
    let mut c = Cursor {
        bytes: plain,
        at: 0,
    };
    if c.u16()? != INDEX_VERSION || c.u16()? != 0 {
        return None;
    }
    let count = c.u32()?;
    let entries = read_entries(&mut c, count)?;
    (c.done() && entries_ok(&entries, data_end)).then_some(entries)
}

fn encode_repo_index(packs: &[&PackMeta]) -> Vec<u8> {
    let n: usize = packs.iter().map(|p| p.entries.len()).sum();
    let mut out = Vec::with_capacity(8 + packs.len() * 44 + n * ENTRY_LEN);
    out.extend_from_slice(&INDEX_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(packs.len() as u32).to_le_bytes());
    for p in packs {
        out.extend_from_slice(&p.id.0);
        out.extend_from_slice(&p.size.to_le_bytes());
        out.extend_from_slice(&(p.entries.len() as u32).to_le_bytes());
        put_entries(&mut out, &p.entries);
    }
    out
}

fn decode_repo_index(plain: &[u8]) -> Option<Vec<PackMeta>> {
    let mut c = Cursor {
        bytes: plain,
        at: 0,
    };
    if c.u16()? != INDEX_VERSION || c.u16()? != 0 {
        return None;
    }
    let count = c.u32()?;
    let mut packs = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..count {
        let id = c.id()?;
        let size = c.u64()?;
        let n = c.u32()?;
        let entries = read_entries(&mut c, n)?;
        let data_end = entries.last()?.end();
        // Depois dos pedaços: índice do pacote (envelope cifrado) e rodapé.
        let room = data_end
            .checked_add(envelope::ENC_OVERHEAD)?
            .checked_add(TRAILER_LEN)?;
        if !seen.insert(id)
            || size > MAX_PACK_BYTES
            || room > size
            || !entries_ok(&entries, data_end)
        {
            return None;
        }
        packs.push(PackMeta { id, size, entries });
    }
    c.done().then_some(packs)
}

/// Estrutura de um pacote, sem chave: cabeçalho, rodapé e posição do
/// índice. Devolve `(I, n)`.
fn layout(bytes: &[u8]) -> Option<(u64, u32)> {
    let len = bytes.len() as u64;
    if !(PACK_HEADER_LEN + TRAILER_LEN + 2 * envelope::ENC_OVERHEAD..=MAX_PACK_BYTES).contains(&len)
    {
        return None;
    }
    if bytes[0..4] != PACK_MAGIC
        || u16::from_le_bytes([bytes[4], bytes[5]]) != PACK_VERSION
        || bytes[6..8] != [0, 0]
    {
        return None;
    }
    let t = usize::try_from(len - TRAILER_LEN).ok()?;
    let mut c = Cursor { bytes, at: t };
    let at = c.u64()?;
    let n = c.u32()?;
    if c.take(4)? != TRAILER_MAGIC {
        return None;
    }
    let ok = at >= PACK_HEADER_LEN + envelope::ENC_OVERHEAD
        && at.checked_add(u64::from(n))? + TRAILER_LEN == len;
    ok.then_some((at, n))
}

/// Confere um pacote **sem chave** (cópias, inventário): nome = BLAKE3 do
/// conteúdo, estrutura, e cada envelope (pedaços e índice) íntegro pelo
/// próprio BLAKE3. Não autentica: isso exige a chave
/// ([`Repository::check_pack_file`]).
pub fn check_pack_bytes(name: &str, bytes: &[u8]) -> Result<(), RepoError> {
    if blake3::hash(bytes).to_hex().as_str() != name {
        return Err(corrupt(format!("{name}: nome não confere com o conteúdo")));
    }
    let (at, n) = layout(bytes).ok_or_else(|| corrupt(format!("{name}: estrutura inválida")))?;
    let (at_us, n_us) = (at as usize, n as usize);
    let mut pos = PACK_HEADER_LEN as usize;
    while pos < at_us {
        let len = sealed_len_at(bytes, pos)
            .filter(|&l| pos + l <= at_us)
            .ok_or_else(|| corrupt(format!("{name}: pedaço na posição {pos} inválido")))?;
        envelope::parse_encrypted(Kind::Object, &bytes[pos..pos + len])
            .map_err(|e| corrupt(format!("{name}: pedaço na posição {pos}: {e}")))?;
        pos += len;
    }
    envelope::parse_encrypted(Kind::PackIndex, &bytes[at_us..at_us + n_us])
        .map_err(|e| corrupt(format!("{name}: índice: {e}")))?;
    Ok(())
}

/// Tamanho total do envelope cifrado que começa em `pos` (pelo campo de
/// tamanho do selado, que não é segredo).
fn sealed_len_at(bytes: &[u8], pos: usize) -> Option<usize> {
    let b = bytes.get(pos + 16..pos + 24)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(b);
    let sealed = usize::try_from(u64::from_le_bytes(a)).ok()?;
    sealed.checked_add(envelope::ENC_PREFIX_LEN + envelope::HASH_LEN)
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// O que [`Repository::rebuild_index`] fez.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRebuild {
    /// Pacotes lidos e conferidos (com a chave) que formam o novo índice.
    pub packs: u64,
    pub chunks: u64,
    /// Arquivos de índice gravados e apagados.
    pub index_files_written: u64,
    pub index_files_removed: u64,
    /// Pacotes que não conferem: ficam onde estão, fora do índice.
    pub bad_packs: Vec<String>,
    /// Nomes fora do padrão em `packs\` e `index\`: nunca apagados.
    pub unexpected_files: Vec<String>,
}

/// Situação do índice do repositório (formato 4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub packs: u64,
    pub chunks: u64,
    pub index_files: u64,
    /// Arquivos de `index\` que não puderam ser usados.
    pub problems: Vec<String>,
}

/// Pacotes no disco (id, tamanho) e nomes inesperados.
#[derive(Debug, Default)]
pub(crate) struct PackScan {
    pub(crate) packs: Vec<(Id, u64)>,
    pub(crate) unexpected: Vec<String>,
}

impl Repository {
    pub(crate) fn packs(&self) -> Option<&PackStore> {
        self.packs.as_ref()
    }

    /// Formato 4: situação do índice lido ao abrir.
    pub fn index_status(&self) -> Result<IndexStatus, RepoError> {
        let store = self
            .packs
            .as_ref()
            .ok_or(RepoError::NotPacked(self.format_version()))?;
        Ok(IndexStatus {
            packs: store.index.packs.len() as u64,
            chunks: store.index.chunks.len() as u64,
            index_files: store.index.files.len() as u64,
            problems: store.index.problems.clone(),
        })
    }

    pub fn pack_path(&self, id: Id) -> PathBuf {
        let hex = id.to_hex();
        self.paths.packs.join(&hex[..2]).join(hex)
    }

    fn index_path(&self, id: Id) -> PathBuf {
        self.paths.index.join(id.to_hex())
    }

    /// Lê todos os arquivos de `index\`. Arquivo corrompido ou adulterado
    /// não impede a abertura: vai para `problems` (os pedaços dele ficam
    /// ausentes e a verificação acusa). Erro de leitura que não diz nada
    /// sobre o conteúdo (disco de rede caiu) impede.
    pub(crate) fn load_index(&self) -> Result<PackIndex, RepoError> {
        let mut index = PackIndex::default();
        for entry in read_dir(&self.paths.index)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            let Some(id) = Id::parse(&name).filter(|_| is_file) else {
                continue;
            };
            let bytes = match read_file(&entry.path(), MAX_INDEX_FILE_BYTES, "índice") {
                Ok(b) => b,
                Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => return Err(e),
                Err(e) => {
                    index.problems.push(format!("{INDEX_DIR}\\{name}: {e}"));
                    continue;
                }
            };
            match self.decode_index_file(id, &bytes) {
                Ok(packs) => {
                    index.files.push(id);
                    for p in packs {
                        index.add(p);
                    }
                }
                Err(e) => index.problems.push(format!("{INDEX_DIR}\\{name}: {e}")),
            }
        }
        Ok(index)
    }

    pub(crate) fn decode_index_file(
        &self,
        id: Id,
        bytes: &[u8],
    ) -> Result<Vec<PackMeta>, RepoError> {
        let (plain, envelope_id) = self.open_record(
            Kind::RepoIndex,
            INDEX_NAME,
            bytes,
            MAX_INDEX_FILE_BYTES as usize,
        )?;
        if envelope_id != id {
            return Err(corrupt(format!("{INDEX_DIR}\\{id}: nome não confere")));
        }
        decode_repo_index(&plain)
            .ok_or_else(|| corrupt(format!("{INDEX_DIR}\\{id}: conteúdo inválido")))
    }

    /// Formato 4: o pedaço existe (em montagem, ou indexado num pacote que
    /// está no disco).
    pub(crate) fn has_chunk(&self, id: Id) -> bool {
        let Some(store) = &self.packs else {
            return false;
        };
        if store.building_ids.contains_key(&id) {
            return true;
        }
        store
            .index
            .locate(id)
            .is_some_and(|(m, _)| self.pack_path(m.id).is_file())
    }

    /// Formato 4: guarda um pedaço (id já calculado). Pedaço já guardado só
    /// é reaproveitado depois de relido e comparado byte a byte; se o
    /// pacote dele sumiu, é gravado de novo.
    pub(crate) fn put_packed(&mut self, id: Id, payload: &[u8]) -> Result<bool, RepoError> {
        let len = u32::try_from(payload.len())
            .map_err(|_| RepoError::InvalidEntryPath("pedaço grande demais".into()))?;
        let existing = {
            let _s = perf::span(perf::Stage::ObjPrepare);
            let store = self.packs.as_ref().ok_or(RepoError::NotEncrypted(0))?;
            if let Some(&i) = store.building_ids.get(&id) {
                let e = store.building_entries[i];
                Some(store.building[e.offset as usize..e.end() as usize].to_vec())
            } else {
                None
            }
        };
        if let Some(bytes) = existing {
            let _s = perf::span(perf::Stage::ObjExisting);
            return match self.decode_object(id, len, &bytes) {
                Ok(got) if got == payload => Ok(false),
                _ => Err(RepoError::ObjectCorrupt(id.to_hex())),
            };
        }
        if self.has_chunk(id) {
            let _s = perf::span(perf::Stage::ObjExisting);
            return match self.read_packed(id, len) {
                Ok(got) if got == payload => Ok(false),
                _ => Err(RepoError::ObjectCorrupt(id.to_hex())),
            };
        }
        let bytes = {
            let _s = perf::span(perf::Stage::ObjSeal);
            self.seal_record(Kind::Object, &id.to_hex(), payload)?.0
        };
        #[allow(unused_mut)]
        let mut target = u64::from(
            self.header
                .algorithms
                .packing
                .as_ref()
                .map_or(crate::format::PACK_TARGET_SIZE, |p| p.target_size),
        );
        #[cfg(test)]
        if let Some((t, _)) = TEST_LIMITS.with(std::cell::Cell::get) {
            target = t;
        }
        let building = self.packs.as_ref().map_or(0, |s| s.building.len()) as u64;
        if building > PACK_HEADER_LEN && building + bytes.len() as u64 > target {
            self.flush_pack()?;
        }
        let store = self.packs.as_mut().ok_or(RepoError::NotEncrypted(0))?;
        if store.building.is_empty() {
            store.building.extend_from_slice(&PACK_MAGIC);
            store
                .building
                .extend_from_slice(&PACK_VERSION.to_le_bytes());
            store.building.extend_from_slice(&[0, 0]);
        }
        let entry = PackEntry {
            id,
            offset: store.building.len() as u64,
            len: u32::try_from(bytes.len())
                .map_err(|_| RepoError::InvalidEntryPath("pedaço grande demais".into()))?,
        };
        store.building.extend_from_slice(&bytes);
        store.building_ids.insert(id, store.building_entries.len());
        store.building_entries.push(entry);
        if store.building.len() as u64 >= target {
            self.flush_pack()?;
        }
        Ok(true)
    }

    /// Fecha o pacote em montagem e o publica (temporário → flush →
    /// releitura pelo mesmo handle e comparação → rename sem substituir).
    /// Pacote que não releu igual nunca ganha nome; os pedaços dele saem
    /// da montagem (o snapshot falha).
    fn flush_pack(&mut self) -> Result<(), RepoError> {
        let Some(store) = self.packs.as_mut() else {
            return Ok(());
        };
        if store.building_entries.is_empty() {
            return Ok(());
        }
        let mut bytes = std::mem::take(&mut store.building);
        let entries = std::mem::take(&mut store.building_entries);
        store.building_ids.clear();
        let data_end = bytes.len() as u64;
        let data_hash = blake3::hash(&bytes).to_hex().to_string();
        let (index, _) =
            self.seal_record(Kind::PackIndex, &data_hash, &encode_pack_index(&entries))?;
        let index_len =
            u32::try_from(index.len()).map_err(|_| corrupt("índice do pacote grande demais"))?;
        bytes.extend_from_slice(&index);
        bytes.extend_from_slice(&data_end.to_le_bytes());
        bytes.extend_from_slice(&index_len.to_le_bytes());
        bytes.extend_from_slice(&TRAILER_MAGIC);
        let pack_id = Id(*blake3::hash(&bytes).as_bytes());
        let dest = self.pack_path(pack_id);
        if let Some(dir) = dest.parent() {
            match std::fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(RepoError::io("criar pasta de pacotes", e)),
            }
            crate::refuse_reparse(dir)?;
        }
        let (staged, back) = self.stage_new(&bytes, PACK_POINTS, true)?;
        if back.as_deref() != Some(bytes.as_slice()) {
            return Err(RepoError::VerifyAfterWrite("pacote"));
        }
        match self.finish_publish(staged, &dest, PACK_POINTS)? {
            Published::Created => {}
            // Mesmo nome = mesmo BLAKE3: só aceito se o que está lá confere.
            Published::AlreadyExisted => {
                let there = read_file(&dest, MAX_PACK_BYTES, "pacote")?;
                if there != bytes {
                    return Err(corrupt(format!("{}: já existe e não confere", pack_id)));
                }
            }
        }
        let meta = PackMeta {
            id: pack_id,
            size: bytes.len() as u64,
            entries,
        };
        let store = self.packs.as_mut().ok_or(RepoError::NotEncrypted(0))?;
        let p = store.index.packs.len() as u32;
        store.index.add(meta);
        store.unindexed.push(p);
        if store.unindexed.len() >= index_every() {
            self.index_pending()?;
        }
        Ok(())
    }

    /// Grava um arquivo de índice com os pacotes publicados que ainda não
    /// estão em nenhum.
    fn index_pending(&mut self) -> Result<(), RepoError> {
        let Some(store) = self.packs.as_ref() else {
            return Ok(());
        };
        if store.unindexed.is_empty() {
            return Ok(());
        }
        let metas: Vec<PackMeta> = store
            .unindexed
            .iter()
            .filter_map(|&p| store.index.packs.get(p as usize).cloned())
            .collect();
        let refs: Vec<&PackMeta> = metas.iter().collect();
        let id = self.write_index_file(&refs)?;
        let store = self.packs.as_mut().ok_or(RepoError::NotEncrypted(0))?;
        store.unindexed.clear();
        store.index.files.push(id);
        Ok(())
    }

    /// Publica um arquivo de `index\` e o relê.
    fn write_index_file(&mut self, packs: &[&PackMeta]) -> Result<Id, RepoError> {
        let plain = encode_repo_index(packs);
        let (bytes, id) = self.seal_record(Kind::RepoIndex, INDEX_NAME, &plain)?;
        if bytes.len() as u64 > MAX_INDEX_FILE_BYTES {
            return Err(corrupt("índice grande demais"));
        }
        let dest = self.index_path(id);
        let _ = self.publish_new(&dest, &bytes, INDEX_POINTS)?;
        let back = read_file(&dest, MAX_INDEX_FILE_BYTES, "índice")
            .and_then(|b| self.decode_index_file(id, &b))
            .map_err(|_| RepoError::VerifyAfterWrite("índice"))?;
        if back.len() != packs.len() || back.iter().zip(packs).any(|(a, b)| a != *b) {
            return Err(RepoError::VerifyAfterWrite("índice"));
        }
        Ok(id)
    }

    /// Antes do manifest: fecha o pacote em montagem e indexa todos os
    /// pacotes publicados. Depois disso, todo pedaço do snapshot está num
    /// pacote no disco e no índice.
    pub(crate) fn finish_packs(&mut self) -> Result<(), RepoError> {
        if self.packs.is_none() {
            return Ok(());
        }
        self.flush_pack()?;
        self.index_pending()
    }

    /// Lê um pedaço do formato 4 conferindo envelope, id e tamanho.
    pub(crate) fn read_packed(&self, id: Id, len: u32) -> Result<Vec<u8>, RepoError> {
        let store = self.packs.as_ref().ok_or(RepoError::NotEncrypted(0))?;
        let (meta, e) = store
            .index
            .locate(id)
            .ok_or_else(|| RepoError::ObjectMissing(id.to_hex()))?;
        if u64::from(e.len) > self.object_file_limit(len) {
            return Err(RepoError::ObjectCorrupt(id.to_hex()));
        }
        let p = store.index.by_pack[&meta.id];
        let bytes = self.read_range(store, p, meta.id, e)?;
        self.decode_object(id, len, &bytes)
            .map_err(|_| RepoError::ObjectCorrupt(id.to_hex()))
    }

    fn read_range(
        &self,
        store: &PackStore,
        p: u32,
        pack_id: Id,
        e: PackEntry,
    ) -> Result<Vec<u8>, RepoError> {
        let mut guard = store
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_none_or(|(q, _)| *q != p) {
            *guard = None;
            let f = match std::fs::File::open(self.pack_path(pack_id)) {
                Ok(f) => f,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(RepoError::FileMissing("pacote"));
                }
                Err(err) => return Err(RepoError::io("abrir pacote", err)),
            };
            *guard = Some((p, f));
        }
        let Some((_, f)) = guard.as_mut() else {
            return Err(RepoError::FileMissing("pacote"));
        };
        let mut buf = vec![0u8; e.len as usize];
        let read = f
            .seek(SeekFrom::Start(e.offset))
            .and_then(|_| f.read_exact(&mut buf));
        if let Err(err) = read {
            *guard = None;
            return Err(if err.kind() == std::io::ErrorKind::UnexpectedEof {
                RepoError::ObjectCorrupt(e.id.to_hex())
            } else {
                RepoError::io("ler pacote", err)
            });
        }
        Ok(buf)
    }

    /// Confere um pacote lido do disco **com a chave**: estrutura e BLAKE3
    /// ([`check_pack_bytes`]), autenticação do índice e de cada pedaço.
    /// Devolve as entradas do índice do pacote.
    pub(crate) fn open_pack(&self, id: Id, bytes: &[u8]) -> Result<Vec<PackEntry>, RepoError> {
        let name = id.to_hex();
        check_pack_bytes(&name, bytes)?;
        let (at, n) = layout(bytes).ok_or_else(|| corrupt(format!("{name}: estrutura")))?;
        let (at_us, n_us) = (at as usize, n as usize);
        let data_hash = blake3::hash(&bytes[..at_us]).to_hex().to_string();
        let (plain, _) = self
            .open_record(
                Kind::PackIndex,
                &data_hash,
                &bytes[at_us..at_us + n_us],
                MAX_INDEX_FILE_BYTES as usize,
            )
            .map_err(|e| corrupt(format!("{name}: índice: {e}")))?;
        let entries = decode_pack_index(&plain, at)
            .ok_or_else(|| corrupt(format!("{name}: índice inválido")))?;
        let max = self.segment_rule().max() as usize;
        for e in &entries {
            let env = &bytes[e.offset as usize..e.end() as usize];
            let (plain, envelope_id) = self
                .open_record(Kind::Object, &e.id.to_hex(), env, max)
                .map_err(|err| corrupt(format!("{name}: pedaço {}: {err}", e.id)))?;
            if self.chunk_id(&plain, envelope_id) != e.id {
                return Err(corrupt(format!("{name}: pedaço {} não confere", e.id)));
            }
        }
        Ok(entries)
    }

    /// Confere um arquivo de pacote pelo nome, com a chave (monitor: arquivo
    /// tocado no repositório). Sumiu: `ObjectMissing`; não confere:
    /// `PackCorrupt`.
    pub fn check_pack_file(&self, id: Id) -> Result<(), RepoError> {
        let path = self.pack_path(id);
        let bytes = match read_file(&path, MAX_PACK_BYTES, "pacote") {
            Ok(b) => b,
            Err(RepoError::FileMissing(_)) => return Err(RepoError::ObjectMissing(id.to_hex())),
            Err(RepoError::Envelope(_)) => return Err(corrupt(id.to_hex())),
            Err(e) => return Err(e),
        };
        let entries = self.open_pack(id, &bytes)?;
        if let Some(meta) = self.packs.as_ref().and_then(|s| {
            s.index
                .by_pack
                .get(&id)
                .map(|&p| &s.index.packs[p as usize])
        }) && (meta.entries != entries || meta.size != bytes.len() as u64)
        {
            return Err(corrupt(format!("{}: não confere com o índice", id)));
        }
        Ok(())
    }

    /// Envelope de um pedaço como está no pacote (fuzzing e testes).
    pub(crate) fn packed_envelope(&self, id: Id) -> Result<Vec<u8>, RepoError> {
        let store = self.packs.as_ref().ok_or(RepoError::NotEncrypted(0))?;
        let (meta, e) = store
            .index
            .locate(id)
            .ok_or_else(|| RepoError::ObjectMissing(id.to_hex()))?;
        let p = store.index.by_pack[&meta.id];
        self.read_range(store, p, meta.id, e)
    }

    /// Formato 4: confere um pedaço pelo id, sem saber o tamanho esperado
    /// (equivalente a [`Repository::check_object_file`]).
    pub(crate) fn check_packed_chunk(&self, id: Id) -> Result<(), RepoError> {
        let store = self.packs.as_ref().ok_or(RepoError::NotEncrypted(0))?;
        let (meta, e) = store
            .index
            .locate(id)
            .ok_or_else(|| RepoError::ObjectMissing(id.to_hex()))?;
        let max = self.segment_rule().max();
        if u64::from(e.len) > self.object_file_limit(max) {
            return Err(RepoError::ObjectCorrupt(id.to_hex()));
        }
        let p = store.index.by_pack[&meta.id];
        let bytes = match self.read_range(store, p, meta.id, e) {
            Ok(b) => b,
            Err(RepoError::FileMissing(_)) => return Err(RepoError::ObjectMissing(id.to_hex())),
            Err(err) => return Err(err),
        };
        let (plain, envelope_id) = self
            .open_record(Kind::Object, &id.to_hex(), &bytes, max as usize)
            .map_err(|_| RepoError::ObjectCorrupt(id.to_hex()))?;
        if self.chunk_id(&plain, envelope_id) != id {
            return Err(RepoError::ObjectCorrupt(id.to_hex()));
        }
        Ok(())
    }

    /// Arquivos de `packs\` (id, tamanho) e nomes fora do padrão.
    pub(crate) fn scan_packs(&self) -> Result<PackScan, RepoError> {
        let mut scan = PackScan::default();
        for dir in read_dir(&self.paths.packs)? {
            let dname = dir.file_name().to_string_lossy().into_owned();
            let is_dir = dir.file_type().is_ok_and(|t| t.is_dir());
            if !(is_dir && is_hex(&dname, 2)) {
                scan.unexpected.push(format!("{PACKS_DIR}\\{dname}"));
                continue;
            }
            for f in read_dir(&dir.path())? {
                let fname = f.file_name().to_string_lossy().into_owned();
                let is_file = f.file_type().is_ok_and(|t| t.is_file());
                match Id::parse(&fname) {
                    Some(id) if is_file && fname.starts_with(&dname) => {
                        scan.packs.push((id, f.metadata().map_or(0, |m| m.len())));
                    }
                    _ => scan
                        .unexpected
                        .push(format!("{PACKS_DIR}\\{dname}\\{fname}")),
                }
            }
        }
        Ok(scan)
    }

    /// Arquivos de `index\` (id) e nomes fora do padrão.
    pub(crate) fn scan_index_files(&self) -> Result<(Vec<Id>, Vec<String>), RepoError> {
        let mut ids = Vec::new();
        let mut unexpected = Vec::new();
        for e in read_dir(&self.paths.index)? {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_file = e.file_type().is_ok_and(|t| t.is_file());
            match Id::parse(&name).filter(|_| is_file) {
                Some(id) => ids.push(id),
                None => unexpected.push(format!("{INDEX_DIR}\\{name}")),
            }
        }
        Ok((ids, unexpected))
    }

    /// Troca o índice inteiro por `keep`: grava os arquivos novos (relidos),
    /// **depois** apaga os antigos e relê tudo. Queda no meio: o mesmo
    /// pacote em dois arquivos (permitido) ou arquivos antigos que sobram;
    /// nunca um pedaço em uso sem índice.
    pub(crate) fn replace_index(&mut self, keep: &[PackMeta]) -> Result<(u64, u64), RepoError> {
        let (old, _) = self.scan_index_files()?;
        let mut written = Vec::new();
        let mut batch: Vec<&PackMeta> = Vec::new();
        let mut n = 0usize;
        for p in keep {
            if !batch.is_empty() && n + p.entries.len() > MAX_INDEX_ENTRIES {
                written.push(self.write_index_file(&batch)?);
                batch.clear();
                n = 0;
            }
            n += p.entries.len();
            batch.push(p);
        }
        if !batch.is_empty() {
            written.push(self.write_index_file(&batch)?);
        }
        self.faults.hit(FaultPoint::GcIndexWritten)?;
        let mut removed = 0u64;
        for id in old {
            if !written.contains(&id) {
                std::fs::remove_file(self.index_path(id))
                    .map_err(|e| RepoError::io("apagar índice antigo", e))?;
                removed += 1;
            }
        }
        self.reload_index()?;
        Ok((written.len() as u64, removed))
    }

    /// Relê `index\` (depois da coleta ou do refazer).
    pub(crate) fn reload_index(&mut self) -> Result<(), RepoError> {
        if self.packs.is_some() {
            let index = self.load_index()?;
            self.packs = Some(PackStore::new(index));
        }
        Ok(())
    }

    /// Refaz o índice do repositório a partir dos índices no fim dos
    /// pacotes (índice perdido, corrompido ou adulterado). Cada pacote é
    /// lido e conferido com a chave; o que não confere fica de fora e é
    /// listado (nunca apagado). Os arquivos de índice antigos só são
    /// apagados depois que os novos foram gravados e relidos.
    pub fn rebuild_index(&mut self) -> Result<IndexRebuild, RepoError> {
        if self.packs.is_none() {
            return Err(RepoError::NotPacked(self.format_version()));
        }
        let mut out = IndexRebuild::default();
        let scan = self.scan_packs()?;
        out.unexpected_files = scan.unexpected;
        let (_, unexpected) = self.scan_index_files()?;
        out.unexpected_files.extend(unexpected);
        let mut keep = Vec::new();
        for (id, _) in scan.packs {
            let bytes = match read_file(&self.pack_path(id), MAX_PACK_BYTES, "pacote") {
                Ok(b) => b,
                Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => return Err(e),
                Err(e) => {
                    out.bad_packs.push(format!("{PACKS_DIR}\\{id}: {e}"));
                    continue;
                }
            };
            match self.open_pack(id, &bytes) {
                Ok(entries) => {
                    out.chunks += entries.len() as u64;
                    keep.push(PackMeta {
                        id,
                        size: bytes.len() as u64,
                        entries,
                    });
                }
                Err(e) => out.bad_packs.push(format!("{PACKS_DIR}\\{id}: {e}")),
            }
        }
        out.packs = keep.len() as u64;
        let (written, removed) = self.replace_index(&keep)?;
        out.index_files_written = written;
        out.index_files_removed = removed;
        tracing::info!(
            packs = out.packs,
            chunks = out.chunks,
            bad = out.bad_packs.len(),
            "índice do repositório refeito"
        );
        Ok(out)
    }

    /// Nonces dos pacotes (cada pedaço e o índice de cada pacote) e dos
    /// arquivos de `index\`, para a auditoria. Lê só o necessário.
    pub(crate) fn pack_nonces(
        &self,
        mut each: impl FnMut(String, Option<[u8; panda_crypto::NONCE_LEN]>),
    ) -> Result<(), RepoError> {
        let read_at = |f: &mut std::fs::File, at: u64| {
            let mut n = [0u8; panda_crypto::NONCE_LEN];
            f.seek(SeekFrom::Start(at))
                .and_then(|_| f.read_exact(&mut n))
                .ok()
                .map(|()| n)
        };
        let nonce_at = envelope::ENC_PREFIX_LEN as u64;
        if let Some(store) = &self.packs {
            for meta in &store.index.packs {
                let label = format!("{PACKS_DIR}\\{}", meta.id);
                let Ok(mut f) = std::fs::File::open(self.pack_path(meta.id)) else {
                    each(label, None);
                    continue;
                };
                for e in &meta.entries {
                    each(
                        format!("{label}#{}", e.offset),
                        read_at(&mut f, e.offset + nonce_at),
                    );
                }
                let index_at = meta.entries.last().map_or(0, PackEntry::end);
                each(
                    format!("{label}#índice"),
                    read_at(&mut f, index_at + nonce_at),
                );
            }
        }
        for id in self.scan_index_files()?.0 {
            let label = format!("{INDEX_DIR}\\{id}");
            let n = std::fs::File::open(self.index_path(id))
                .ok()
                .and_then(|mut f| read_at(&mut f, nonce_at));
            each(label, n);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(b: u8, offset: u64, len: u32) -> PackEntry {
        PackEntry {
            id: Id([b; 32]),
            offset,
            len,
        }
    }

    #[test]
    fn pack_index_round_trip_and_rules() {
        let e = vec![entry(1, 8, 100), entry(2, 108, 200)];
        let plain = encode_pack_index(&e);
        assert_eq!(decode_pack_index(&plain, 308), Some(e.clone()));
        // Buraco, fim errado, repetição, envelope pequeno demais, lixo no fim.
        assert_eq!(decode_pack_index(&plain, 309), None);
        let gap = vec![entry(1, 8, 100), entry(2, 109, 200)];
        assert_eq!(decode_pack_index(&encode_pack_index(&gap), 309), None);
        let dup = vec![entry(1, 8, 100), entry(1, 108, 200)];
        assert_eq!(decode_pack_index(&encode_pack_index(&dup), 308), None);
        let small = vec![entry(1, 8, 10)];
        assert_eq!(decode_pack_index(&encode_pack_index(&small), 18), None);
        let mut extra = plain.clone();
        extra.push(0);
        assert_eq!(decode_pack_index(&extra, 308), None);
        assert_eq!(decode_pack_index(&encode_pack_index(&[]), 8), None);
    }

    #[test]
    fn declared_counts_never_allocate_beyond_the_input() {
        let mut plain = encode_pack_index(&[entry(1, 8, 100)]);
        plain[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_pack_index(&plain, 108), None);
        let mut repo = encode_repo_index(&[]);
        repo[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_repo_index(&repo), None);
    }

    #[test]
    fn repo_index_round_trip_and_rules() {
        let a = PackMeta {
            id: Id([9; 32]),
            size: 308 + envelope::ENC_OVERHEAD + TRAILER_LEN,
            entries: vec![entry(1, 8, 100), entry(2, 108, 200)],
        };
        let plain = encode_repo_index(&[&a]);
        assert_eq!(decode_repo_index(&plain), Some(vec![a.clone()]));
        // Pacote repetido no mesmo arquivo; tamanho que não cabe o índice.
        assert_eq!(decode_repo_index(&encode_repo_index(&[&a, &a])), None);
        let mut short = a.clone();
        short.size -= 1;
        assert_eq!(decode_repo_index(&encode_repo_index(&[&short])), None);
        let mut big = a;
        big.size = MAX_PACK_BYTES + 1;
        assert_eq!(decode_repo_index(&encode_repo_index(&[&big])), None);
    }

    #[test]
    fn layout_rejects_wrong_magic_version_and_trailer() {
        assert_eq!(layout(&[]), None);
        assert_eq!(layout(&[0u8; 400]), None);
        let mut b = Vec::new();
        b.extend_from_slice(&PACK_MAGIC);
        b.extend_from_slice(&PACK_VERSION.to_le_bytes());
        b.extend_from_slice(&[0, 0]);
        b.resize(8 + 200, 7);
        let at = b.len() as u64;
        b.resize(b.len() + 120, 5);
        b.extend_from_slice(&at.to_le_bytes());
        b.extend_from_slice(&120u32.to_le_bytes());
        b.extend_from_slice(&TRAILER_MAGIC);
        assert_eq!(layout(&b), Some((at, 120)));
        let mut bad = b.clone();
        bad[4] = 2;
        assert_eq!(layout(&bad), None);
        let mut bad = b.clone();
        let n = bad.len();
        bad[n - 1] = b'X';
        assert_eq!(layout(&bad), None);
        let mut bad = b;
        let n = bad.len();
        bad[n - 8..n - 4].copy_from_slice(&121u32.to_le_bytes());
        assert_eq!(layout(&bad), None);
    }
}
