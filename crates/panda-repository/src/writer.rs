//! Escrita de um snapshot: journal → objetos → manifest → commit.

use crate::envelope::{self, Id, Kind};
use crate::fault::FaultPoint;
use crate::format::{self, CommitRecord, Entry, EntryKind, JournalRecord, Manifest, Name, Segment};
use crate::{Published, RepoError, Repository, StagePoints, now_utc, read_file, to_json};
use serde::Serialize;
use std::collections::HashSet;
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
    seen: HashSet<Vec<Vec<u16>>>,
    objects: HashSet<Id>,
    new_objects: u64,
    reused_objects: u64,
    buf: Vec<u8>,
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
    /// Objetos gravados agora.
    pub new_objects: u64,
    /// Objetos que já existiam com o mesmo conteúdo (verificados antes de
    /// serem reaproveitados).
    pub reused_objects: u64,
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
        let journal = JournalRecord {
            format_version: envelope::FORMAT_VERSION,
            repository_id: self.id().to_owned(),
            snapshot_id: snapshot_id.to_owned(),
            started_at: started_at.clone(),
            app_version: app_version.to_owned(),
        };
        let (bytes, _) = envelope::seal(Kind::Journal, &to_json(&journal, "journal")?);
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
            seen: HashSet::new(),
            objects: HashSet::new(),
            new_objects: 0,
            reused_objects: 0,
            buf: Vec::new(),
        })
    }

    /// Grava um pedaço como objeto imutável e devolve seu identificador e
    /// se ele é novo. Objeto já existente é verificado antes de ser
    /// reaproveitado; corrompido → erro, nunca sobrescrito.
    fn put_object(&mut self, payload: &[u8]) -> Result<(Id, bool), RepoError> {
        let (bytes, id) = envelope::seal(Kind::Object, payload);
        let dest = self.paths.object(id);
        if let Some(dir) = dest.parent() {
            match std::fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(RepoError::io("criar pasta de objetos", e)),
            }
            crate::refuse_reparse(dir)?;
        }
        let limit = bytes.len() as u64;
        if dest.exists() {
            check_object(&dest, id, limit)?;
            return Ok((id, false));
        }
        match self.publish_new(&dest, &bytes, OBJECT_POINTS)? {
            Published::Created => {
                // Releitura do disco: confirma que o que foi publicado é o
                // que foi gravado antes de qualquer referência a ele.
                let back = read_file(&dest, limit, "objeto")?;
                match envelope::open(Kind::Object, &back) {
                    Ok((_, got)) if got == id => Ok((id, true)),
                    _ => Err(RepoError::VerifyAfterWrite("objeto")),
                }
            }
            Published::AlreadyExisted => {
                check_object(&dest, id, limit)?;
                Ok((id, false))
            }
        }
    }
}

fn check_object(path: &std::path::Path, id: Id, limit: u64) -> Result<(), RepoError> {
    let existing = read_file(path, limit, "objeto")?;
    match envelope::open(Kind::Object, &existing) {
        Ok((_, got)) if got == id => Ok(()),
        _ => Err(RepoError::ObjectCorrupt(id.to_hex())),
    }
}

/// Lê até encher `buf` ou chegar ao fim; devolve quantos bytes leu.
fn read_full(reader: &mut dyn Read, buf: &mut [u8]) -> Result<usize, RepoError> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(RepoError::io("ler arquivo de origem", e)),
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

    /// Adiciona um arquivo lendo `reader` até o fim, em pedaços de tamanho
    /// fixo. O conteúdo nunca é mantido inteiro na memória.
    pub fn add_file(
        &mut self,
        path: Vec<Name>,
        reader: &mut dyn Read,
    ) -> Result<AddedEntry, RepoError> {
        if path.is_empty() || path.len() > format::MAX_PATH_DEPTH {
            return Err(RepoError::InvalidEntryPath("caminho vazio".into()));
        }
        for n in &path {
            n.validate()
                .map_err(|r| RepoError::InvalidEntryPath(format!("{}: {r}", n.display())))?;
        }
        let display = path
            .iter()
            .map(Name::display)
            .collect::<Vec<_>>()
            .join("\\");
        let key: Vec<Vec<u16>> = path.iter().map(Name::collision_key).collect();
        if self.seen.contains(&key) {
            return Err(RepoError::DuplicatePath(display));
        }

        let seg_size = self.repo.segment_size() as usize;
        if self.buf.len() != seg_size {
            self.buf = vec![0u8; seg_size];
        }
        let mut hasher = blake3::Hasher::new();
        let mut size: u64 = 0;
        let mut segments = Vec::new();
        loop {
            let n = read_full(reader, &mut self.buf)?;
            if n == 0 {
                break;
            }
            let chunk = &self.buf[..n];
            hasher.update(chunk);
            size += n as u64;
            let (id, is_new) = self.repo.put_object(chunk)?;
            if self.objects.insert(id) {
                if is_new {
                    self.new_objects += 1;
                } else {
                    self.reused_objects += 1;
                }
            }
            segments.push(Segment {
                object_id: id.to_hex(),
                len: u32::try_from(n).map_err(|_| RepoError::InvalidEntryPath(display.clone()))?,
            });
            if n < seg_size {
                break;
            }
        }
        let content_hash = hasher.finalize().to_hex().to_string();
        let seg_count = segments.len();
        self.entries.push(Entry {
            path,
            kind: EntryKind::File,
            size,
            content_hash: content_hash.clone(),
            segments,
        });
        self.seen.insert(key);
        Ok(AddedEntry {
            path: display,
            size,
            content_hash,
            segments: seg_count,
        })
    }

    /// Publica o manifest e o registro de commit. Só retorna `Ok` com o
    /// snapshot concluído e relido do disco.
    pub fn commit(self) -> Result<CommitOutcome, RepoError> {
        let repo = self.repo;
        let manifest = Manifest {
            format_version: envelope::FORMAT_VERSION,
            repository_id: repo.id().to_owned(),
            snapshot_id: self.snapshot_id.clone(),
            created_at: now_utc(),
            preservation: format::PRESERVATION_CONTENT_ONLY.into(),
            entries: self.entries,
        };
        manifest.validate(repo.id(), &self.snapshot_id, repo.segment_size())?;
        let json = to_json(&manifest, "manifest")?;
        if json.len() as u64 + envelope::OVERHEAD > format::MAX_MANIFEST_BYTES {
            return Err(RepoError::ManifestTooLarge);
        }
        let (bytes, manifest_id) = envelope::seal(Kind::Manifest, &json);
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
            object_count: self.objects.len() as u64,
        };
        commit.validate(repo.id(), &self.snapshot_id)?;
        let (bytes, _) = envelope::seal(Kind::Commit, &to_json(&commit, "registro de commit")?);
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
        tracing::info!(
            snapshot = %commit.snapshot_id,
            entries = commit.entry_count,
            new_objects = self.new_objects,
            reused_objects = self.reused_objects,
            "snapshot concluído"
        );
        Ok(CommitOutcome {
            commit,
            new_objects: self.new_objects,
            reused_objects: self.reused_objects,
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
