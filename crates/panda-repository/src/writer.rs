//! Escrita de um snapshot: journal → objetos → manifest → commit.

use crate::envelope::{self, Id, Kind};
use crate::fault::FaultPoint;
use crate::format::{
    self, CommitRecord, Entry, EntryKind, JournalRecord, Manifest, Name, Segment, SkipReason,
    Skipped, StreamEntry, Times,
};
use crate::{Chunker, Published, RepoError, Repository, StagePoints, now_utc, read_file, to_json};
use panda_fs_windows::perf;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;

const OBJECT_POINTS: StagePoints = StagePoints {
    temp_written: Some(FaultPoint::ObjectTempWritten),
    before_publish: Some(FaultPoint::ObjectBeforePublish),
    published: Some(FaultPoint::ObjectPublished),
};
const MANIFEST_POINTS: StagePoints = StagePoints {
    temp_written: Some(FaultPoint::ManifestTempWritten),
    before_publish: Some(FaultPoint::ManifestBeforePublish),
    published: Some(FaultPoint::ManifestPublished),
};
const COMMIT_POINTS: StagePoints = StagePoints {
    temp_written: Some(FaultPoint::CommitTempWritten),
    before_publish: Some(FaultPoint::CommitBeforePublish),
    published: Some(FaultPoint::CommitPublished),
};
const JOURNAL_POINTS: StagePoints = StagePoints {
    temp_written: None,
    before_publish: None,
    published: Some(FaultPoint::JournalWritten),
};

/// Snapshot em construção. Se for descartado sem [`commit`](Self::commit)
/// nem [`abandon`](Self::abandon), o journal fica no disco e a próxima
/// recuperação o marca como abandonado.
#[derive(Debug)]
pub struct SnapshotWriter<'r> {
    repo: &'r mut Repository,
    snapshot_id: String,
    started_at: String,
    entries: Vec<Entry>,
    /// Caminho (sem maiúsculas) → é pasta?
    seen: HashMap<Vec<Vec<u16>>, bool>,
    skipped: Vec<Skipped>,
    source_label: Option<Name>,
    source_identity: Option<String>,
    /// Objetos gravados ou conferidos por este snapshot (inclusive de
    /// arquivos descartados depois da leitura).
    objects: HashSet<Id>,
    tally: Tally,
    started: std::time::Instant,
    /// Formato 2: divisor de pedaços (cópia do do repositório).
    chunker: Option<Chunker>,
    buf: Vec<u8>,
    /// Manifest v4: descritores de segurança (SDDL), cada um uma vez.
    security: Vec<String>,
    security_index: HashMap<String, u32>,
}

/// Metadados de uma entrada do manifest. Os campos do manifest v4
/// (permissões, fluxos, hard link e a data de mudança em `times`) são
/// opcionais: ausentes, o item é restaurado só com conteúdo, datas e
/// atributos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryMeta {
    pub times: Option<Times>,
    /// Só os bits de [`format::ATTRIBUTE_MASK`] são guardados.
    pub attributes: Option<u32>,
    pub file_id: Option<u128>,
    /// Dono, grupo e DACL em SDDL ([`format::sddl_ok`]).
    pub security: Option<String>,
    pub streams: Vec<StreamEntry>,
    /// Outro nome do mesmo arquivo, já adicionado a este snapshot com o
    /// mesmo conteúdo.
    pub hard_link: Option<Vec<Name>>,
}

impl EntryMeta {
    /// Só datas, atributos e ID (o que os manifests v2/v3 guardam).
    pub fn basic(times: Option<Times>, attributes: Option<u32>, file_id: Option<u128>) -> Self {
        Self {
            times,
            attributes,
            file_id,
            ..Self::default()
        }
    }
}

/// Conteúdo gravado: tamanho, BLAKE3 e pedaços.
type Content = (u64, String, Vec<Segment>);

/// Contagens medidas durante a gravação (nunca estimadas).
#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    bytes_read: u64,
    new_objects: u64,
    new_object_bytes: u64,
    reused_objects: u64,
    reused_object_bytes: u64,
    carried_entries: u64,
}

impl Tally {
    /// Conta um pedaço uma vez por snapshot (repetido no mesmo snapshot não
    /// soma de novo).
    fn chunk(&mut self, objects: &mut HashSet<Id>, id: Id, is_new: bool, len: u32) {
        if objects.insert(id) {
            if is_new {
                self.new_objects += 1;
                self.new_object_bytes += u64::from(len);
            } else {
                self.reused_objects += 1;
                self.reused_object_bytes += u64::from(len);
            }
        }
    }
}

/// Conteúdo de um arquivo já gravado no repositório, ainda **fora** do
/// manifest. Vira entrada com [`SnapshotWriter::push_file`]; se for
/// descartado, seus objetos ficam órfãos (nunca apagados nesta fase).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFile {
    path: Vec<Name>,
    pub size: u64,
    pub content_hash: String,
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedEntry {
    pub path: String,
    pub size: u64,
    pub content_hash: String,
    pub segments: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOutcome {
    pub commit: CommitRecord,
    /// Bytes lidos da origem neste snapshot (inclusive de arquivos
    /// descartados depois da leitura; arquivos trazidos sem reler não contam).
    pub bytes_read: u64,
    /// Objetos gravados agora e o tamanho do conteúdo deles.
    pub new_objects: u64,
    pub new_object_bytes: u64,
    /// Objetos que já existiam e foram usados por este snapshot: relidos e
    /// comparados byte a byte, ou (arquivos trazidos) conferidos por
    /// existência. Cada objeto conta uma vez por snapshot.
    pub reused_objects: u64,
    pub reused_object_bytes: u64,
    /// Arquivos trazidos de um snapshot anterior (sem reler a origem;
    /// objetos conferidos por existência).
    pub carried_entries: u64,
    /// Do início do snapshot até o commit concluído (milissegundos).
    pub duration_ms: u64,
    /// `false` se o journal não pôde ser removido (o snapshot está
    /// concluído; a próxima abertura limpa o journal).
    pub journal_cleared: bool,
}

impl Repository {
    /// Inicia um snapshot com o identificador dado (UUID canônico).
    pub fn begin_snapshot(
        &mut self,
        snapshot_id: &str,
        app_version: &str,
    ) -> Result<SnapshotWriter<'_>, RepoError> {
        if !format::is_canonical_uuid(snapshot_id) {
            return Err(RepoError::InvalidSnapshotId);
        }
        // Restos de um snapshot anterior deste mesmo processo (descartado
        // sem commit) são resolvidos antes de começar outro.
        if !crate::read_dir(&self.paths.journal)?.is_empty()
            || !crate::read_dir(&self.paths.tmp)?.is_empty()
        {
            self.recover()?;
        }
        if self.paths.commit(snapshot_id).exists() || self.paths.journal_entry(snapshot_id).exists()
        {
            return Err(RepoError::SnapshotExists(snapshot_id.into()));
        }
        let started_at = now_utc();
        let chunker = self.chunker().cloned();
        let journal = JournalRecord {
            format_version: envelope::FORMAT_VERSION,
            repository_id: self.id().to_owned(),
            snapshot_id: snapshot_id.to_owned(),
            started_at: started_at.clone(),
            app_version: app_version.to_owned(),
        };
        let (bytes, _) =
            self.seal_record(Kind::Journal, snapshot_id, &to_json(&journal, "journal")?)?;
        let dest = self.paths.journal_entry(snapshot_id);
        match self.publish_new(&dest, &bytes, JOURNAL_POINTS)? {
            Published::Created => {}
            Published::AlreadyExisted => return Err(RepoError::SnapshotExists(snapshot_id.into())),
        }
        Ok(SnapshotWriter {
            repo: self,
            snapshot_id: snapshot_id.to_owned(),
            started_at,
            entries: Vec::new(),
            seen: HashMap::new(),
            skipped: Vec::new(),
            source_label: None,
            source_identity: None,
            objects: HashSet::new(),
            tally: Tally::default(),
            started: std::time::Instant::now(),
            chunker,
            buf: Vec::new(),
            security: Vec::new(),
            security_index: HashMap::new(),
        })
    }

    /// Grava um pedaço como objeto imutável e devolve seu identificador e
    /// se ele é novo. Objeto já existente só é reaproveitado depois de
    /// relido e comparado byte a byte com o pedaço; diferente ou corrompido
    /// → erro, nunca sobrescrito.
    fn put_object(&mut self, payload: &[u8]) -> Result<(Id, bool), RepoError> {
        // Formato 3: o id (HMAC do conteúdo) vem antes, porque o envelope
        // cifrado é autenticado com ele; comprimir e cifrar só se o objeto
        // for novo. Formatos 1/2: como antes.
        let (bytes, id) = match &self.key {
            Some(k) if self.keyset.is_some() => (None, k.chunk_id(payload)),
            _ => {
                let (bytes, envelope_id) = envelope::seal(Kind::Object, payload);
                (Some(bytes), self.chunk_id(payload, envelope_id))
            }
        };
        // Formato 4: o pedaço vai para o pacote em montagem.
        if self.packs().is_some() {
            return Ok((id, self.put_packed(id, payload)?));
        }
        let dest = self.paths.object(id);
        let prepare = perf::span(perf::Stage::ObjPrepare);
        if let Some(dir) = dest.parent() {
            match std::fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(RepoError::io("criar pasta de objetos", e)),
            }
            crate::refuse_reparse(dir)?;
        }
        let len = u32::try_from(payload.len())
            .map_err(|_| RepoError::InvalidEntryPath("pedaço grande demais".into()))?;
        let limit = self.object_file_limit(len);
        let exists = dest.exists();
        drop(prepare);
        if exists {
            let _s = perf::span(perf::Stage::ObjExisting);
            self.check_object(&dest, id, payload, limit)?;
            return Ok((id, false));
        }
        let bytes = match bytes {
            Some(b) => b,
            None => {
                let _s = perf::span(perf::Stage::ObjSeal);
                self.seal_record(Kind::Object, &id.to_hex(), payload)?.0
            }
        };
        // Releitura depois do flush, pelo mesmo handle e **antes** de
        // publicar (Fase 13e, R124): o objeto só ganha o nome definitivo
        // se o que ficou no arquivo é o pedaço; senão o temporário é
        // apagado e nada referencia o objeto.
        let (staged, back) = self.stage_new(&bytes, OBJECT_POINTS, true)?;
        let back = back.unwrap_or_default();
        match self.decode_object(id, len, &back) {
            Ok(got) if got == payload => {}
            _ => return Err(RepoError::VerifyAfterWrite("objeto")),
        }
        match self.finish_publish(staged, &dest, OBJECT_POINTS)? {
            Published::Created => Ok((id, true)),
            Published::AlreadyExisted => {
                let _s = perf::span(perf::Stage::ObjExisting);
                self.check_object(&dest, id, payload, limit)?;
                Ok((id, false))
            }
        }
    }

    /// O pedaço está guardado (formato 4: num pacote indexado que está no
    /// disco, ou no pacote em montagem; demais: o arquivo do objeto).
    pub(crate) fn has_object(&self, id: Id) -> bool {
        if self.packs().is_some() {
            self.has_chunk(id)
        } else {
            self.paths.object(id).is_file()
        }
    }

    /// Objeto existente com o mesmo nome: precisa ter envelope íntegro (e,
    /// no formato 3, autenticar) e exatamente o mesmo conteúdo (isso também
    /// cobre colisão de identificador, por menos provável que seja).
    fn check_object(
        &self,
        path: &std::path::Path,
        id: Id,
        payload: &[u8],
        limit: u64,
    ) -> Result<(), RepoError> {
        let existing = read_file(path, limit, "objeto")?;
        let len =
            u32::try_from(payload.len()).map_err(|_| RepoError::ObjectCorrupt(id.to_hex()))?;
        match self.decode_object(id, len, &existing) {
            Ok(got) if got == payload => Ok(()),
            _ => Err(RepoError::ObjectCorrupt(id.to_hex())),
        }
    }
}

/// Lê até encher `buf` ou chegar ao fim; devolve quantos bytes leu.
fn read_full(reader: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

impl SnapshotWriter<'_> {
    pub fn snapshot_id(&self) -> &str {
        &self.snapshot_id
    }

    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    /// Nome da pasta de origem, guardado no manifest.
    pub fn set_source_label(&mut self, label: Option<Name>) -> Result<(), RepoError> {
        if let Some(l) = &label {
            l.validate()
                .map_err(|r| RepoError::InvalidEntryPath(format!("{}: {r}", l.display())))?;
        }
        self.source_label = label;
        Ok(())
    }

    /// Identidade da pasta de origem (`<volume>:<id>`), guardada no manifest.
    pub fn set_source_identity(&mut self, identity: Option<String>) -> Result<(), RepoError> {
        if let Some(i) = &identity
            && !format::is_source_identity(i)
        {
            return Err(RepoError::InvalidEntryPath(
                "identidade da origem inválida".into(),
            ));
        }
        self.source_identity = identity;
        Ok(())
    }

    /// Confere se `path` pode entrar no manifest: nomes válidos, não
    /// repetido e (com mais de um componente) dentro de uma pasta já
    /// adicionada.
    fn check_new_path(&self, path: &[Name]) -> Result<Vec<Vec<u16>>, RepoError> {
        if path.is_empty() || path.len() > format::MAX_PATH_DEPTH {
            return Err(RepoError::InvalidEntryPath(
                "caminho vazio ou profundo demais".into(),
            ));
        }
        for n in path {
            n.validate()
                .map_err(|r| RepoError::InvalidEntryPath(format!("{}: {r}", n.display())))?;
        }
        let key = format::path_key(path);
        if self.seen.contains_key(&key) {
            return Err(RepoError::DuplicatePath(format::display_path(path)));
        }
        if key.len() > 1 && self.seen.get(&key[..key.len() - 1]) != Some(&true) {
            return Err(RepoError::InvalidEntryPath(format!(
                "{}: a pasta que o contém não foi adicionada antes",
                format::display_path(path)
            )));
        }
        Ok(key)
    }

    /// Adiciona uma pasta (vazia ou não). As pastas precisam vir antes do
    /// que está dentro delas.
    pub fn add_directory(&mut self, path: Vec<Name>, meta: EntryMeta) -> Result<(), RepoError> {
        let key = self.check_new_path(&path)?;
        if meta.hard_link.is_some() {
            return Err(RepoError::InvalidEntryPath(format!(
                "{}: pasta não tem hard link",
                format::display_path(&path)
            )));
        }
        self.claim_streams(&path, &meta.streams)?;
        let security = self.intern_security(&path, meta.security)?;
        self.entries.push(Entry {
            path,
            kind: EntryKind::Directory,
            size: 0,
            content_hash: None,
            segments: Vec::new(),
            times: meta.times,
            attributes: meta.attributes.map(|a| a & format::ATTRIBUTE_MASK),
            file_id: meta.file_id.map(format::file_id_text),
            security,
            streams: meta.streams,
            hard_link: None,
        });
        self.seen.insert(key, true);
        Ok(())
    }

    /// Guarda o SDDL na tabela do manifest (uma vez) e devolve o índice.
    fn intern_security(
        &mut self,
        path: &[Name],
        sddl: Option<String>,
    ) -> Result<Option<u32>, RepoError> {
        let Some(sddl) = sddl else {
            return Ok(None);
        };
        if !format::sddl_ok(&sddl) {
            return Err(RepoError::InvalidEntryPath(format!(
                "{}: permissões em formato inválido",
                format::display_path(path)
            )));
        }
        if let Some(&i) = self.security_index.get(&sddl) {
            return Ok(Some(i));
        }
        let i = u32::try_from(self.security.len())
            .map_err(|_| RepoError::InvalidEntryPath("permissões demais".into()))?;
        self.security.push(sddl.clone());
        self.security_index.insert(sddl, i);
        Ok(Some(i))
    }

    /// Confere os fluxos de uma entrada: limites do formato e cada pedaço
    /// presente no repositório (capturado agora ou trazido do snapshot
    /// anterior, conferido por existência).
    fn claim_streams(&mut self, path: &[Name], streams: &[StreamEntry]) -> Result<(), RepoError> {
        let bad = |why: &str| {
            RepoError::InvalidEntryPath(format!("{}: {why}", format::display_path(path)))
        };
        if streams.len() > format::MAX_STREAMS {
            return Err(bad("fluxos alternativos demais"));
        }
        let mut names = HashSet::new();
        let mut ids = Vec::new();
        for st in streams {
            st.name.validate().map_err(|r| bad(&r))?;
            if !names.insert(st.name.collision_key()) {
                return Err(bad("fluxo repetido"));
            }
            for seg in &st.segments {
                let id = Id::parse(&seg.object_id).ok_or_else(|| bad("pedaço inválido"))?;
                if !self.objects.contains(&id) && !self.repo.has_object(id) {
                    return Err(RepoError::ObjectMissing(id.to_hex()));
                }
                ids.push((id, seg.len));
            }
        }
        for (id, len) in ids {
            self.tally.chunk(&mut self.objects, id, false, len);
        }
        Ok(())
    }

    /// Hard link: o alvo precisa ser um arquivo já adicionado, com o mesmo
    /// conteúdo.
    fn check_hard_link(&self, target: &[Name], hash: &str, size: u64) -> Result<(), RepoError> {
        let key = format::path_key(target);
        let ok = self.seen.get(&key) == Some(&false)
            && self.entries.iter().rev().any(|e| {
                !e.is_dir()
                    && e.size == size
                    && e.content_hash.as_deref() == Some(hash)
                    && format::path_key(&e.path) == key
            });
        if ok {
            Ok(())
        } else {
            Err(RepoError::InvalidEntryPath(format!(
                "{}: hard link para um arquivo que não está no snapshot com o mesmo conteúdo",
                format::display_path(target)
            )))
        }
    }

    /// Entrada já adicionada a este snapshot (arquivo ou pasta).
    pub fn entry(&self, path: &[Name]) -> Option<&Entry> {
        let key = format::path_key(path);
        self.seen.get(&key)?;
        self.entries
            .iter()
            .rev()
            .find(|e| format::path_key(&e.path) == key)
    }

    /// Registra um item da origem que não foi copiado, com o motivo.
    pub fn add_skipped(&mut self, path: Vec<Name>, reason: SkipReason, detail: Option<String>) {
        let detail = detail.map(|d| {
            d.chars()
                .take(format::MAX_SKIP_DETAIL_CHARS)
                .collect::<String>()
        });
        self.skipped.push(Skipped {
            path,
            reason,
            detail,
        });
    }

    /// Lê `reader` até o fim e grava o conteúdo em pedaços de tamanho fixo;
    /// o conteúdo nunca é mantido inteiro na memória. O arquivo ainda **não**
    /// entra no manifest (ver [`push_file`](Self::push_file)).
    ///
    /// Erro externo = falha do repositório (o snapshot deve ser abandonado);
    /// erro interno = falha ao ler a origem (o arquivo pode ser registrado
    /// como não copiado e o snapshot continua).
    pub fn capture_file(
        &mut self,
        path: Vec<Name>,
        reader: &mut dyn Read,
    ) -> Result<Result<CapturedFile, std::io::Error>, RepoError> {
        self.check_new_path(&path)?;
        Ok(self
            .capture_content(reader)?
            .map(|(size, content_hash, segments)| CapturedFile {
                path,
                size,
                content_hash,
                segments,
            }))
    }

    /// Manifest v4: lê um fluxo alternativo até o fim e grava o conteúdo
    /// como o de um arquivo. Vai para o manifest junto com a entrada do
    /// arquivo ou pasta ([`EntryMeta::streams`]).
    pub fn capture_stream(
        &mut self,
        name: Name,
        reader: &mut dyn Read,
    ) -> Result<Result<StreamEntry, std::io::Error>, RepoError> {
        name.validate().map_err(RepoError::InvalidEntryPath)?;
        Ok(self
            .capture_content(reader)?
            .map(|(size, content_hash, segments)| StreamEntry {
                name,
                size,
                content_hash,
                segments,
            }))
    }

    /// Conteúdo em pedaços: tamanho, hash e pedaços.
    fn capture_content(
        &mut self,
        reader: &mut dyn Read,
    ) -> Result<Result<Content, std::io::Error>, RepoError> {
        let _s = perf::span(perf::Stage::Capture);
        if self.chunker.is_some() {
            return self.capture_cdc(reader);
        }
        let display = "conteúdo".to_owned();
        let seg_size = self.repo.segment_rule().max() as usize;
        if self.buf.len() != seg_size {
            self.buf = vec![0u8; seg_size];
        }
        let mut hasher = blake3::Hasher::new();
        let mut size: u64 = 0;
        let mut segments = Vec::new();
        loop {
            let n = match read_full(reader, &mut self.buf) {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
            if n == 0 {
                break;
            }
            let chunk = &self.buf[..n];
            hasher.update(chunk);
            size += n as u64;
            self.tally.bytes_read += n as u64;
            let len = u32::try_from(n).map_err(|_| RepoError::InvalidEntryPath(display.clone()))?;
            let (id, is_new) = self.repo.put_object(chunk)?;
            self.tally.chunk(&mut self.objects, id, is_new, len);
            segments.push(Segment {
                object_id: id.to_hex(),
                len,
            });
            if n < seg_size {
                break;
            }
        }
        Ok(Ok((size, hasher.finalize().to_hex().to_string(), segments)))
    }

    /// Formato 2: pedaços definidos pelo conteúdo (FastCDC), um por vez na
    /// memória (buffer do tamanho máximo do pedaço).
    fn capture_cdc(
        &mut self,
        reader: &mut dyn Read,
    ) -> Result<Result<Content, std::io::Error>, RepoError> {
        let Self {
            repo,
            objects,
            tally,
            chunker,
            buf,
            ..
        } = self;
        let Some(chunker) = chunker.as_ref() else {
            return Err(RepoError::InvalidEntryPath("divisor ausente".into()));
        };
        let mut hasher = blake3::Hasher::new();
        let mut segments = Vec::new();
        let read = chunker.split::<RepoError>(reader, buf, |chunk| {
            hasher.update(chunk);
            tally.bytes_read += chunk.len() as u64;
            let len = u32::try_from(chunk.len())
                .map_err(|_| RepoError::InvalidEntryPath("pedaço grande demais".into()))?;
            let (id, is_new) = repo.put_object(chunk)?;
            tally.chunk(objects, id, is_new, len);
            segments.push(Segment {
                object_id: id.to_hex(),
                len,
            });
            Ok(())
        })?;
        let size = match read {
            Ok(n) => n,
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok((size, hasher.finalize().to_hex().to_string(), segments)))
    }

    /// Põe no manifest um arquivo capturado, com seus metadados.
    pub fn push_file(
        &mut self,
        file: CapturedFile,
        meta: EntryMeta,
    ) -> Result<AddedEntry, RepoError> {
        let key = self.check_new_path(&file.path)?;
        if let Some(t) = &meta.hard_link {
            self.check_hard_link(t, &file.content_hash, file.size)?;
        }
        self.claim_streams(&file.path, &meta.streams)?;
        let security = self.intern_security(&file.path, meta.security)?;
        let added = AddedEntry {
            path: format::display_path(&file.path),
            size: file.size,
            content_hash: file.content_hash.clone(),
            segments: file.segments.len(),
        };
        self.entries.push(Entry {
            path: file.path,
            kind: EntryKind::File,
            size: file.size,
            content_hash: Some(file.content_hash),
            segments: file.segments,
            times: meta.times,
            attributes: meta.attributes.map(|a| a & format::ATTRIBUTE_MASK),
            file_id: meta.file_id.map(format::file_id_text),
            security,
            streams: meta.streams,
            hard_link: meta.hard_link,
        });
        self.seen.insert(key, false);
        Ok(added)
    }

    /// Põe no manifest um arquivo de um snapshot anterior **sem reler a
    /// origem** (backup incremental). Cada pedaço precisa existir no
    /// repositório; nenhum objeto é apagado nesta fase, então um objeto que
    /// existe continua existindo. Os metadados são os de agora (`file_id`
    /// nulo mantém o do snapshot anterior, se houver); fluxos e permissões
    /// vêm de `meta` (o chamador decide se são os de antes ou relidos).
    pub fn push_existing(
        &mut self,
        entry: &Entry,
        meta: EntryMeta,
    ) -> Result<AddedEntry, RepoError> {
        if entry.kind != EntryKind::File {
            return Err(RepoError::InvalidEntryPath(format!(
                "{}: só arquivos podem ser reaproveitados",
                entry.display_path()
            )));
        }
        let key = self.check_new_path(&entry.path)?;
        let hash = entry
            .content_hash
            .clone()
            .ok_or_else(|| RepoError::InvalidEntryPath(entry.display_path()))?;
        let mut ids = Vec::with_capacity(entry.segments.len());
        for s in &entry.segments {
            let id = Id::parse(&s.object_id)
                .ok_or_else(|| RepoError::InvalidEntryPath(entry.display_path()))?;
            if !self.repo.has_object(id) {
                return Err(RepoError::ObjectMissing(id.to_hex()));
            }
            ids.push((id, s.len));
        }
        if let Some(t) = &meta.hard_link {
            self.check_hard_link(t, &hash, entry.size)?;
        }
        self.claim_streams(&entry.path, &meta.streams)?;
        let security = self.intern_security(&entry.path, meta.security)?;
        for (id, len) in ids {
            self.tally.chunk(&mut self.objects, id, false, len);
        }
        self.tally.carried_entries += 1;
        let added = AddedEntry {
            path: entry.display_path(),
            size: entry.size,
            content_hash: hash.clone(),
            segments: entry.segments.len(),
        };
        self.entries.push(Entry {
            path: entry.path.clone(),
            kind: EntryKind::File,
            size: entry.size,
            content_hash: Some(hash),
            segments: entry.segments.clone(),
            times: meta.times,
            attributes: meta.attributes.map(|a| a & format::ATTRIBUTE_MASK),
            file_id: meta
                .file_id
                .map(format::file_id_text)
                .or_else(|| entry.file_id.clone()),
            security,
            streams: meta.streams,
            hard_link: meta.hard_link,
        });
        self.seen.insert(key, false);
        Ok(added)
    }

    /// Atalho: captura e adiciona sem metadados. Falha de leitura da origem
    /// vira erro.
    pub fn add_file(
        &mut self,
        path: Vec<Name>,
        reader: &mut dyn Read,
    ) -> Result<AddedEntry, RepoError> {
        let captured = self
            .capture_file(path, reader)?
            .map_err(|e| RepoError::io("ler arquivo de origem", e))?;
        self.push_file(captured, EntryMeta::default())
    }

    /// Publica o manifest e o registro de commit. Só retorna `Ok` com o
    /// snapshot concluído e relido do disco.
    pub fn commit(self) -> Result<CommitOutcome, RepoError> {
        let _s = perf::span(perf::Stage::Commit);
        let repo = self.repo;
        let manifest = Manifest {
            format_version: format::MANIFEST_VERSION,
            repository_id: repo.id().to_owned(),
            snapshot_id: self.snapshot_id.clone(),
            created_at: now_utc(),
            preservation: format::preservation_for(format::MANIFEST_VERSION).into(),
            security_descriptors: self.security,
            source_label: self.source_label,
            source_identity: self.source_identity,
            entries: self.entries,
            skipped: self.skipped,
        };
        manifest.validate(repo.id(), &self.snapshot_id, repo.segment_rule())?;
        // Formato 4: todo pedaço do snapshot num pacote publicado e
        // indexado antes do manifest.
        repo.finish_packs()?;
        let json = to_json(&manifest, "manifest")?;
        if json.len() as u64 + envelope::OVERHEAD > format::MAX_MANIFEST_BYTES {
            return Err(RepoError::ManifestTooLarge);
        }
        let (bytes, manifest_id) = repo.seal_record(Kind::Manifest, &self.snapshot_id, &json)?;
        let dest = repo.paths.manifest(manifest_id);
        // Manifest contém o UUID do snapshot: um existente com o mesmo
        // identificador só pode ter conteúdo idêntico (verificado abaixo).
        let _ = repo.publish_new(&dest, &bytes, MANIFEST_POINTS)?;
        let back = repo
            .read_manifest(manifest_id, &self.snapshot_id)
            .map_err(|_| RepoError::VerifyAfterWrite("manifest"))?;
        if back != manifest {
            return Err(RepoError::VerifyAfterWrite("manifest"));
        }

        let commit = CommitRecord {
            format_version: envelope::FORMAT_VERSION,
            repository_id: repo.id().to_owned(),
            snapshot_id: self.snapshot_id.clone(),
            manifest_id: manifest_id.to_hex(),
            started_at: self.started_at,
            committed_at: now_utc(),
            entry_count: manifest.entries.len() as u64,
            logical_bytes: manifest.logical_bytes(),
            object_count: manifest
                .entries
                .iter()
                .flat_map(|e| e.all_segments().map(|s| s.object_id.as_str()))
                .collect::<HashSet<_>>()
                .len() as u64,
        };
        commit.validate(repo.id(), &self.snapshot_id)?;
        let (bytes, _) = repo.seal_record(
            Kind::Commit,
            &self.snapshot_id,
            &to_json(&commit, "registro de commit")?,
        )?;
        let dest = repo.paths.commit(&self.snapshot_id);
        match repo.publish_new(&dest, &bytes, COMMIT_POINTS)? {
            Published::Created => {}
            Published::AlreadyExisted => {
                return Err(RepoError::SnapshotExists(self.snapshot_id));
            }
        }
        let back = repo
            .read_commit(&self.snapshot_id)
            .map_err(|_| RepoError::VerifyAfterWrite("registro de commit"))?;
        if back != commit {
            return Err(RepoError::VerifyAfterWrite("registro de commit"));
        }

        let journal_cleared = match std::fs::remove_file(
            repo.paths.journal_entry(&self.snapshot_id),
        ) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(snapshot = %self.snapshot_id, error = %e, "journal não removido; será resolvido na próxima abertura");
                false
            }
        };
        repo.faults.hit(FaultPoint::JournalCleared)?;
        let t = self.tally;
        tracing::info!(
            snapshot = %commit.snapshot_id,
            entries = commit.entry_count,
            bytes_read = t.bytes_read,
            new_objects = t.new_objects,
            new_object_bytes = t.new_object_bytes,
            reused_objects = t.reused_objects,
            reused_object_bytes = t.reused_object_bytes,
            "snapshot concluído"
        );
        Ok(CommitOutcome {
            commit,
            bytes_read: t.bytes_read,
            new_objects: t.new_objects,
            new_object_bytes: t.new_object_bytes,
            reused_objects: t.reused_objects,
            reused_object_bytes: t.reused_object_bytes,
            carried_entries: t.carried_entries,
            duration_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            journal_cleared,
        })
    }

    /// Desiste do snapshot: remove o journal. Objetos já gravados ficam
    /// como órfãos (nunca são apagados nesta fase).
    pub fn abandon(self) -> Result<(), RepoError> {
        match std::fs::remove_file(self.repo.paths.journal_entry(&self.snapshot_id)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RepoError::io("remover journal", e)),
        }
        tracing::warn!(snapshot = %self.snapshot_id, "snapshot abandonado antes do commit");
        Ok(())
    }
}
