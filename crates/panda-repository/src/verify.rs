//! Verificação e listagem de snapshots.
//!
//! - **Rápida:** commit, manifest (hash + validação) e existência/tamanho de
//!   cada objeto referenciado.
//! - **Completa:** além disso, relê cada objeto, confere o hash do envelope
//!   e o identificador (formato 2: recalcula o HMAC do pedaço) e recalcula
//!   o hash do conteúdo de cada arquivo a partir dos pedaços — uma
//!   restauração completa sem gravar o resultado.
//!
//! Também aqui a coleta de lixo **simulada** (Fase 6): só lista o que
//! nenhum snapshot usa; nada é apagado (a coleta real é da Fase 10).

use crate::envelope::{self, Id, Kind};
use crate::format::{CommitRecord, Manifest};
use crate::{MANIFESTS_DIR, OBJECTS_DIR, RepoError, Repository, list_names, read_dir, read_file};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VerifyLevel {
    Quick,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub code: &'static str,
    pub detail: String,
}

impl Problem {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotState {
    /// Commit, manifest e objetos presentes e conferidos no nível pedido.
    Committed,
    /// Há registro de commit, mas algo necessário à restauração falta ou
    /// está corrompido.
    Degraded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotCheck {
    pub snapshot_id: String,
    pub state: SnapshotState,
    pub commit: Option<CommitRecord>,
    pub objects_checked: u64,
    /// Bytes de conteúdo relidos e conferidos (só na verificação completa).
    pub content_bytes_verified: u64,
    /// Versão do manifest, quando ele pôde ser lido.
    pub manifest_version: Option<u16>,
    /// Itens da origem que não foram copiados (manifest v2).
    pub skipped_count: Option<u64>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub level: VerifyLevel,
    pub repository_id: String,
    /// Formato do repositório (1 ou 2).
    pub format_version: u16,
    pub snapshots: Vec<SnapshotCheck>,
    /// Soma do tamanho dos arquivos de todos os snapshots concluídos (cada
    /// snapshot conta inteiro, mesmo repetindo o anterior).
    pub logical_bytes: u64,
    /// Objetos usados por algum snapshot e o tamanho do conteúdo deles
    /// (sem o envelope).
    pub referenced_objects: u64,
    pub referenced_object_bytes: u64,
    /// Todos os arquivos de objeto e o tamanho deles no disco (com envelope).
    pub stored_objects: u64,
    pub stored_object_bytes: u64,
    /// Objetos que nenhum snapshot referencia (de snapshots interrompidos).
    /// Não são erro; serão tratados pela coleta de lixo (Fase 10).
    pub orphan_objects: u64,
    pub orphan_object_bytes: u64,
    pub orphan_manifests: u64,
    pub pending_journal_entries: u64,
    pub temp_files: u64,
    pub unexpected_files: Vec<String>,
    /// Problemas fora de um snapshot específico.
    pub problems: Vec<Problem>,
}

impl VerifyReport {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
            && self
                .snapshots
                .iter()
                .all(|s| s.state == SnapshotState::Committed)
    }
}

impl Repository {
    /// Confere um snapshot. Nunca falha por corrupção: problemas vão para o
    /// relatório. `referenced` recebe os objetos citados pelo manifest.
    pub fn check_snapshot(
        &self,
        snapshot_id: &str,
        level: VerifyLevel,
        referenced: &mut HashSet<Id>,
        referenced_manifests: &mut HashSet<Id>,
    ) -> SnapshotCheck {
        let mut check = SnapshotCheck {
            snapshot_id: snapshot_id.to_owned(),
            state: SnapshotState::Degraded,
            commit: None,
            objects_checked: 0,
            content_bytes_verified: 0,
            manifest_version: None,
            skipped_count: None,
            problems: Vec::new(),
        };
        let commit = match self.read_commit(snapshot_id) {
            Ok(c) => c,
            Err(e) => {
                check
                    .problems
                    .push(Problem::new("commit.unreadable", e.to_string()));
                return check;
            }
        };
        check.commit = Some(commit.clone());
        let Some(mid) = Id::parse(&commit.manifest_id) else {
            check
                .problems
                .push(Problem::new("commit.invalid", "manifest inválido"));
            return check;
        };
        referenced_manifests.insert(mid);
        let manifest = match self.read_manifest(mid, snapshot_id) {
            Ok(m) => m,
            Err(e) => {
                let code = match e {
                    RepoError::FileMissing(_) => "manifest.missing",
                    RepoError::UnsupportedRecordVersion { .. } => "manifest.unsupported_version",
                    _ => "manifest.corrupt",
                };
                check.problems.push(Problem::new(code, e.to_string()));
                return check;
            }
        };
        check.manifest_version = Some(manifest.format_version);
        check.skipped_count = Some(manifest.skipped.len() as u64);
        if manifest.entries.len() as u64 != commit.entry_count
            || manifest.logical_bytes() != commit.logical_bytes
        {
            check.problems.push(Problem::new(
                "commit.totals_mismatch",
                "totais do commit não conferem com o manifest",
            ));
        }
        self.check_entries(&manifest, level, referenced, &mut check);
        if check.problems.is_empty() {
            check.state = SnapshotState::Committed;
        }
        check
    }

    fn check_entries(
        &self,
        manifest: &Manifest,
        level: VerifyLevel,
        referenced: &mut HashSet<Id>,
        check: &mut SnapshotCheck,
    ) {
        for entry in &manifest.entries {
            if entry.is_dir() {
                continue;
            }
            let path = entry.display_path();
            let mut hasher = blake3::Hasher::new();
            let mut complete = true;
            let mut size: u64 = 0;
            for seg in &entry.segments {
                // Ids já validados pelo manifest.
                let Some(id) = Id::parse(&seg.object_id) else {
                    complete = false;
                    continue;
                };
                referenced.insert(id);
                check.objects_checked += 1;
                let file = self.paths.object(id);
                let expected_len = u64::from(seg.len) + envelope::OVERHEAD;
                match level {
                    VerifyLevel::Quick => match std::fs::metadata(&file) {
                        Ok(m) if m.len() == expected_len => {}
                        Ok(_) => {
                            complete = false;
                            check.problems.push(Problem::new(
                                "object.size_mismatch",
                                format!("{path}: objeto {id} com tamanho errado"),
                            ));
                        }
                        Err(_) => {
                            complete = false;
                            check.problems.push(Problem::new(
                                "object.missing",
                                format!("{path}: objeto {id} ausente"),
                            ));
                        }
                    },
                    VerifyLevel::Full => {
                        let bytes = match read_file(&file, expected_len, "objeto") {
                            Ok(b) => b,
                            Err(RepoError::FileMissing(_)) => {
                                complete = false;
                                check.problems.push(Problem::new(
                                    "object.missing",
                                    format!("{path}: objeto {id} ausente"),
                                ));
                                continue;
                            }
                            Err(e) => {
                                complete = false;
                                check.problems.push(Problem::new(
                                    "object.corrupt",
                                    format!("{path}: objeto {id}: {e}"),
                                ));
                                continue;
                            }
                        };
                        match envelope::open(Kind::Object, &bytes) {
                            Ok((payload, got))
                                if payload.len() == seg.len as usize
                                    && self.chunk_id(payload, got) == id =>
                            {
                                hasher.update(payload);
                                size += payload.len() as u64;
                            }
                            Ok(_) => {
                                complete = false;
                                check.problems.push(Problem::new(
                                    "object.corrupt",
                                    format!("{path}: objeto {id} não confere com o nome"),
                                ));
                            }
                            Err(e) => {
                                complete = false;
                                check.problems.push(Problem::new(
                                    "object.corrupt",
                                    format!("{path}: objeto {id}: {e}"),
                                ));
                            }
                        }
                    }
                }
            }
            if level == VerifyLevel::Full && complete {
                let hash = hasher.finalize().to_hex().to_string();
                if size != entry.size || entry.content_hash.as_deref() != Some(hash.as_str()) {
                    check.problems.push(Problem::new(
                        "content.hash_mismatch",
                        format!("{path}: conteúdo reconstruído não confere"),
                    ));
                } else {
                    check.content_bytes_verified += size;
                }
            }
        }
    }

    /// Lista e confere todos os snapshots concluídos, em ordem de commit.
    pub fn snapshots(&self, level: VerifyLevel) -> Result<Vec<SnapshotCheck>, RepoError> {
        let (names, _) = self.commit_names()?;
        let mut refs = HashSet::new();
        let mut mrefs = HashSet::new();
        let mut out: Vec<SnapshotCheck> = names
            .iter()
            .map(|n| self.check_snapshot(n, level, &mut refs, &mut mrefs))
            .collect();
        out.sort_by(|a, b| {
            let ka = a.commit.as_ref().map(|c| c.committed_at.as_str());
            let kb = b.commit.as_ref().map(|c| c.committed_at.as_str());
            ka.cmp(&kb).then_with(|| a.snapshot_id.cmp(&b.snapshot_id))
        });
        Ok(out)
    }

    /// Verificação do repositório inteiro.
    pub fn verify(&self, level: VerifyLevel) -> Result<VerifyReport, RepoError> {
        let mut report = VerifyReport {
            level,
            repository_id: self.id().to_owned(),
            format_version: self.format_version(),
            snapshots: Vec::new(),
            logical_bytes: 0,
            referenced_objects: 0,
            referenced_object_bytes: 0,
            stored_objects: 0,
            stored_object_bytes: 0,
            orphan_objects: 0,
            orphan_object_bytes: 0,
            orphan_manifests: 0,
            pending_journal_entries: 0,
            temp_files: 0,
            unexpected_files: Vec::new(),
            problems: Vec::new(),
        };

        match crate::read_record::<crate::RepoHeader>(
            &self.paths.header,
            Kind::RepoHeader,
            crate::format::MAX_HEADER_BYTES,
            "cabeçalho",
        ) {
            Ok((h, _)) if h == self.header => {}
            Ok(_) => report.problems.push(Problem::new(
                "header.changed",
                "o cabeçalho mudou desde a abertura",
            )),
            Err(e) => report
                .problems
                .push(Problem::new("header.unreadable", e.to_string())),
        }
        if let Some(Err(e)) = self.recheck_key() {
            report
                .problems
                .push(Problem::new("key.invalid", e.to_string()));
        }

        let (names, unexpected) = self.commit_names()?;
        report.unexpected_files.extend(unexpected);
        let mut refs = HashSet::new();
        let mut mrefs = HashSet::new();
        for n in &names {
            let check = self.check_snapshot(n, level, &mut refs, &mut mrefs);
            if check.state == SnapshotState::Committed
                && let Some(c) = &check.commit
            {
                report.logical_bytes += c.logical_bytes;
            }
            report.snapshots.push(check);
        }

        let scan = self.scan_objects()?;
        report.unexpected_files.extend(scan.unexpected);
        for (id, len) in scan.objects {
            report.stored_objects += 1;
            report.stored_object_bytes += len;
            if refs.contains(&id) {
                report.referenced_objects += 1;
                report.referenced_object_bytes += len.saturating_sub(envelope::OVERHEAD);
            } else {
                report.orphan_objects += 1;
                report.orphan_object_bytes += len;
            }
        }
        for n in list_names(&self.paths.manifests)? {
            match Id::parse(&n) {
                Some(id) if !mrefs.contains(&id) => report.orphan_manifests += 1,
                Some(_) => {}
                None => report
                    .unexpected_files
                    .push(format!("{MANIFESTS_DIR}\\{n}")),
            }
        }
        report.pending_journal_entries = list_names(&self.paths.journal)?.len() as u64;
        report.temp_files = list_names(&self.paths.tmp)?.len() as u64;
        if report.pending_journal_entries > 0 {
            // Com o lock e a recuperação feita, journal restante é um que a
            // recuperação não conseguiu resolver.
            report.problems.push(Problem::new(
                "journal.unresolved",
                format!(
                    "{} operação(ões) interrompida(s) sem resolução",
                    report.pending_journal_entries
                ),
            ));
        }
        Ok(report)
    }

    /// Todos os arquivos de objeto (id, tamanho no disco) e nomes inesperados.
    fn scan_objects(&self) -> Result<ObjectScan, RepoError> {
        let mut scan = ObjectScan::default();
        for dir in read_dir(&self.paths.objects)? {
            let dname = dir.file_name().to_string_lossy().into_owned();
            let is_dir = dir.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let valid_dir = is_dir
                && dname.len() == 2
                && dname
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !valid_dir {
                scan.unexpected.push(format!("{OBJECTS_DIR}\\{dname}"));
                continue;
            }
            for f in read_dir(&dir.path())? {
                let fname = f.file_name().to_string_lossy().into_owned();
                let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                match Id::parse(&fname) {
                    Some(id) if fname.starts_with(&dname) => scan.objects.push((id, len)),
                    _ => scan
                        .unexpected
                        .push(format!("{OBJECTS_DIR}\\{dname}\\{fname}")),
                }
            }
        }
        Ok(scan)
    }

    /// Coleta de lixo **simulada**: calcula o que os snapshots usam e lista
    /// os objetos e manifests que nenhum usa. **Nada é apagado.** Se algum
    /// snapshot não pôde ser lido por inteiro (commit ou manifest), ou se há
    /// operação interrompida sem resolução, não se sabe o que ele usa: a
    /// lista não é feita e o motivo vai em `blocked`.
    pub fn gc_simulate(&self) -> Result<GcPlan, RepoError> {
        let mut plan = GcPlan::default();
        let (names, unexpected) = self.commit_names()?;
        for u in unexpected {
            plan.blocked.push(format!("arquivo inesperado em {u}"));
        }
        let mut refs = HashSet::new();
        let mut mrefs = HashSet::new();
        for n in &names {
            let check = self.check_snapshot(n, VerifyLevel::Quick, &mut refs, &mut mrefs);
            plan.snapshots += 1;
            let unreadable = check
                .problems
                .iter()
                .any(|p| p.code.starts_with("commit.") || p.code.starts_with("manifest."));
            if unreadable {
                plan.blocked.push(format!(
                    "snapshot {n} não pôde ser lido por inteiro; não se sabe o que ele usa"
                ));
            }
        }
        let journals = list_names(&self.paths.journal)?;
        if !journals.is_empty() {
            plan.blocked.push(format!(
                "{} operação(ões) interrompida(s) sem resolução",
                journals.len()
            ));
        }
        let scan = self.scan_objects()?;
        plan.unexpected_files = scan.unexpected;
        let manifests: Vec<Id> = list_names(&self.paths.manifests)?
            .iter()
            .filter_map(|n| Id::parse(n))
            .collect();
        if !plan.blocked.is_empty() {
            return Ok(plan);
        }
        for (id, len) in scan.objects {
            if refs.contains(&id) {
                plan.referenced_objects += 1;
                plan.referenced_object_bytes += len;
            } else {
                plan.orphan_object_bytes += len;
                plan.orphan_objects.push(GcItem {
                    id: id.to_hex(),
                    bytes: len,
                });
            }
        }
        for id in manifests {
            if !mrefs.contains(&id) {
                let bytes = std::fs::metadata(self.paths.manifest(id)).map_or(0, |m| m.len());
                plan.orphan_manifests.push(GcItem {
                    id: id.to_hex(),
                    bytes,
                });
            }
        }
        plan.orphan_objects.sort_by(|a, b| a.id.cmp(&b.id));
        plan.orphan_manifests.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(plan)
    }
}

#[derive(Debug, Default)]
struct ObjectScan {
    objects: Vec<(Id, u64)>,
    unexpected: Vec<String>,
}

/// Um arquivo que a coleta de lixo removeria (tamanho no disco).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcItem {
    pub id: String,
    pub bytes: u64,
}

/// Resultado da coleta de lixo simulada. Nada foi apagado.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcPlan {
    /// Snapshots (registros de commit) considerados.
    pub snapshots: u64,
    /// Motivos para não listar nada (lista vazia = cálculo completo).
    pub blocked: Vec<String>,
    pub referenced_objects: u64,
    pub referenced_object_bytes: u64,
    /// Objetos e manifests sem uso, com o tamanho no disco.
    pub orphan_objects: Vec<GcItem>,
    pub orphan_object_bytes: u64,
    pub orphan_manifests: Vec<GcItem>,
    /// Arquivos com nome inesperado: nunca seriam removidos pela coleta.
    pub unexpected_files: Vec<String>,
}
