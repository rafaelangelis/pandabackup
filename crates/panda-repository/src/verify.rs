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
//! nenhum snapshot usa; nada é apagado (a coleta real está em `gc.rs`).
//!
//! Formato 3: a completa também autentica cada arquivo (AEAD) e audita os
//! nonces do repositório inteiro (nenhum pode se repetir).

use crate::envelope::{self, Id, Kind};
use crate::format::{CommitRecord, Manifest};
use crate::{MANIFESTS_DIR, OBJECTS_DIR, RepoError, Repository, list_names, read_dir, read_file};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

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
    /// (sem envelope nem compressão).
    pub referenced_objects: u64,
    pub referenced_object_bytes: u64,
    /// Tamanho no disco desses mesmos objetos (com envelope; formato 3:
    /// comprimidos e cifrados). Medido, não estimado.
    pub referenced_stored_bytes: u64,
    /// Formato 3, verificação completa: nonces auditados.
    pub nonces_checked: u64,
    /// Todos os arquivos de objeto e o tamanho deles no disco (com envelope).
    pub stored_objects: u64,
    pub stored_object_bytes: u64,
    /// Objetos que nenhum snapshot referencia (de snapshots interrompidos).
    /// Não são erro; a coleta de lixo (`repo gc`) os apaga.
    pub orphan_objects: u64,
    pub orphan_object_bytes: u64,
    pub orphan_manifests: u64,
    /// Formato 4: pacotes no índice e o tamanho deles; pacotes no disco
    /// fora do índice (de backups interrompidos; a coleta os apaga) e
    /// arquivos de `index\`. Zero nos outros formatos.
    pub stored_packs: u64,
    pub stored_pack_bytes: u64,
    pub orphan_packs: u64,
    pub orphan_pack_bytes: u64,
    pub index_files: u64,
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

/// Problema de leitura que não é do repositório (pasta de rede que caiu,
/// arquivo preso por outro programa): o snapshot não é rebaixado por ele.
pub const UNREADABLE_NOW: &str = "io.unreadable_now";

/// Erro de E/S que não diz nada sobre o conteúdo (sumido e corrompido têm
/// erros próprios).
fn is_transient(e: &RepoError) -> bool {
    matches!(e, RepoError::Io { .. } | RepoError::Fs(_))
}

/// Manifests (id, bytes) e nomes fora do padrão em `manifests\`.
pub(crate) type ManifestScan = (Vec<(Id, u64)>, Vec<String>);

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
        self.check_snapshot_sizes(
            snapshot_id,
            level,
            referenced,
            referenced_manifests,
            &mut HashMap::new(),
        )
    }

    fn check_snapshot_sizes(
        &self,
        snapshot_id: &str,
        level: VerifyLevel,
        referenced: &mut HashSet<Id>,
        referenced_manifests: &mut HashSet<Id>,
        sizes: &mut HashMap<Id, u32>,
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
                let code = if is_transient(&e) {
                    UNREADABLE_NOW
                } else {
                    "commit.unreadable"
                };
                check.problems.push(Problem::new(code, e.to_string()));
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
                    _ if is_transient(&e) => UNREADABLE_NOW,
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
        self.check_entries(&manifest, level, referenced, sizes, &mut check);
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
        sizes: &mut HashMap<Id, u32>,
        check: &mut SnapshotCheck,
    ) {
        for entry in &manifest.entries {
            let path = entry.display_path();
            if !entry.is_dir() {
                self.check_content(
                    &path,
                    (&entry.segments, entry.size, entry.content_hash.as_deref()),
                    level,
                    referenced,
                    sizes,
                    check,
                );
            }
            // Manifest v4: fluxos alternativos (de arquivos e de pastas).
            for st in &entry.streams {
                self.check_content(
                    &format!("{path}:{}", st.name.display()),
                    (&st.segments, st.size, Some(st.content_hash.as_str())),
                    level,
                    referenced,
                    sizes,
                    check,
                );
            }
        }
    }

    /// Confere um conteúdo (arquivo ou fluxo): objetos presentes (rápida) ou
    /// relidos, decifrados e comparados com o hash (completa).
    fn check_content(
        &self,
        path: &str,
        (segments, expected_size, expected_hash): (&[crate::format::Segment], u64, Option<&str>),
        level: VerifyLevel,
        referenced: &mut HashSet<Id>,
        sizes: &mut HashMap<Id, u32>,
        check: &mut SnapshotCheck,
    ) {
        let mut hasher = blake3::Hasher::new();
        let mut complete = true;
        let mut size: u64 = 0;
        for seg in segments {
            // Ids já validados pelo manifest.
            let Some(id) = Id::parse(&seg.object_id) else {
                complete = false;
                continue;
            };
            referenced.insert(id);
            sizes.insert(id, seg.len);
            check.objects_checked += 1;
            let file = self.paths.object(id);
            let expected_len = self.object_file_limit(seg.len);
            // Formato 3: o tamanho no disco varia com a compressão.
            let size_ok = |n: u64| {
                if self.format_version() >= crate::format::REPO_FORMAT_V3 {
                    n > envelope::ENC_OVERHEAD && n <= expected_len
                } else {
                    n == expected_len
                }
            };
            match level {
                VerifyLevel::Quick => match self.stored_len(id, &file) {
                    Ok(n) if size_ok(n) => {}
                    Ok(_) => {
                        complete = false;
                        check.problems.push(Problem::new(
                            "object.size_mismatch",
                            format!("{path}: objeto {id} com tamanho errado"),
                        ));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        complete = false;
                        check.problems.push(Problem::new(
                            "object.missing",
                            format!("{path}: objeto {id} ausente"),
                        ));
                    }
                    // Outro erro (pasta de rede caiu, acesso negado por
                    // um instante): "ilegível agora", não "ausente".
                    Err(e) => {
                        complete = false;
                        check.problems.push(Problem::new(
                            UNREADABLE_NOW,
                            format!("{path}: objeto {id} ilegível agora: {e}"),
                        ));
                    }
                },
                VerifyLevel::Full => {
                    let decoded = if self.packs().is_some() {
                        self.read_packed(id, seg.len)
                    } else {
                        read_file(&file, expected_len, "objeto")
                            .and_then(|b| self.decode_object(id, seg.len, &b))
                    };
                    match decoded {
                        Ok(payload) => {
                            hasher.update(&payload);
                            size += payload.len() as u64;
                        }
                        Err(RepoError::FileMissing(_) | RepoError::ObjectMissing(_)) => {
                            complete = false;
                            check.problems.push(Problem::new(
                                "object.missing",
                                format!("{path}: objeto {id} ausente"),
                            ));
                        }
                        Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => {
                            complete = false;
                            check.problems.push(Problem::new(
                                UNREADABLE_NOW,
                                format!("{path}: objeto {id} ilegível agora: {e}"),
                            ));
                        }
                        Err(RepoError::ObjectCorrupt(_)) => {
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
            if size != expected_size || expected_hash != Some(hash.as_str()) {
                check.problems.push(Problem::new(
                    "content.hash_mismatch",
                    format!("{path}: conteúdo reconstruído não confere"),
                ));
            } else {
                check.content_bytes_verified += size;
                crate::progress::add_bytes(crate::progress::Stage::Verify, size);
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
            referenced_stored_bytes: 0,
            nonces_checked: 0,
            stored_objects: 0,
            stored_object_bytes: 0,
            orphan_objects: 0,
            orphan_object_bytes: 0,
            orphan_manifests: 0,
            stored_packs: 0,
            stored_pack_bytes: 0,
            orphan_packs: 0,
            orphan_pack_bytes: 0,
            index_files: 0,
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
        let mut sizes = HashMap::new();
        // Progresso: snapshots conferidos e bytes de conteúdo relidos e
        // conferidos (só na verificação completa; a rápida não relê).
        let total = Some(names.len() as u64);
        let mut verified = 0u64;
        crate::progress::report(crate::progress::Stage::Verify, 0, total, 0, None);
        for (i, n) in names.iter().enumerate() {
            let check = self.check_snapshot_sizes(n, level, &mut refs, &mut mrefs, &mut sizes);
            if check.state == SnapshotState::Committed
                && let Some(c) = &check.commit
            {
                report.logical_bytes += c.logical_bytes;
            }
            verified += check.content_bytes_verified;
            report.snapshots.push(check);
            crate::progress::report(
                crate::progress::Stage::Verify,
                i as u64 + 1,
                total,
                verified,
                None,
            );
        }
        crate::progress::finish(
            crate::progress::Stage::Verify,
            names.len() as u64,
            total,
            verified,
            None,
        );

        let scan = self.scan_objects()?;
        report.unexpected_files.extend(scan.unexpected);
        for (id, len) in scan.objects {
            report.stored_objects += 1;
            report.stored_object_bytes += len;
            if refs.contains(&id) {
                report.referenced_objects += 1;
                report.referenced_object_bytes += sizes.get(&id).copied().map_or(0, u64::from);
                report.referenced_stored_bytes += len;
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
        if self.packs().is_some() {
            self.verify_packs(level, &mut report)?;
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
        if level == VerifyLevel::Full && self.format_version() >= crate::format::REPO_FORMAT_V3 {
            let audit = self.nonce_audit()?;
            report.nonces_checked = audit.nonces;
            for d in &audit.duplicates {
                report.problems.push(Problem::new(
                    "crypto.nonce_reused",
                    format!("nonce repetido: {d}"),
                ));
            }
            for u in &audit.unreadable {
                report.problems.push(Problem::new(
                    "crypto.nonce_unreadable",
                    format!("não foi possível ler o nonce de {u}"),
                ));
            }
        }
        Ok(report)
    }

    /// Formato 3: lê o nonce de **todo** arquivo cifrado do repositório
    /// (objetos, manifests, commits, journal, chaves) e acusa repetições.
    /// Lê só o início de cada arquivo.
    pub fn nonce_audit(&self) -> Result<NonceAudit, RepoError> {
        use std::io::Read;
        const ENC_NONCE_AT: usize = envelope::ENC_PREFIX_LEN;
        let mut audit = NonceAudit::default();
        let mut seen: HashMap<
            [u8; panda_crypto::NONCE_LEN],
            (String, Option<crate::pack::EnvelopeTag>),
        > = HashMap::new();
        let mut files: Vec<(std::path::PathBuf, String, usize)> = Vec::new();
        // `chunk`: pedaço de um pacote. O mesmo pedaço com o mesmo nonce
        // em dois pacotes é o **mesmo envelope** copiado byte a byte
        // (reempacotamento, Fase 14c: o pedaço é o HMAC do conteúdo, então
        // mesmo id = mesmo texto, mesma chave e mesmo nonce = mesmo texto
        // cifrado). Não é reuso; é contado à parte. Só conta assim quando o
        // BLAKE3 final dos dois envelopes também é igual (revisão R45: o
        // mesmo pedaço cifrado de novo com o mesmo nonce, mas bytes
        // diferentes, é reuso de verdade).
        let mut note = |label: String,
                        nonce: Option<[u8; panda_crypto::NONCE_LEN]>,
                        chunk: Option<crate::pack::EnvelopeTag>| match nonce
        {
            None => audit.unreadable.push(label),
            Some(n) => {
                audit.nonces += 1;
                match seen.get(&n) {
                    Some((_, Some(prev))) if chunk == Some(*prev) => audit.same_envelope += 1,
                    Some((prev, _)) => audit.duplicates.push(format!("{prev} e {label}")),
                    None => {
                        seen.insert(n, (label, chunk));
                    }
                }
            }
        };
        if self.packs().is_some() {
            self.pack_nonces(&mut note)?;
        }
        for (id, _) in self
            .scan_objects()?
            .objects
            .into_iter()
            .filter(|_| self.packs().is_none())
        {
            files.push((
                self.paths.object(id),
                format!("{OBJECTS_DIR}\\{id}"),
                ENC_NONCE_AT,
            ));
        }
        for (dir, label) in [
            (&self.paths.manifests, MANIFESTS_DIR),
            (&self.paths.commits, crate::COMMITS_DIR),
            (&self.paths.journal, crate::JOURNAL_DIR),
        ] {
            for n in list_names(dir)? {
                files.push((dir.join(&n), format!("{label}\\{n}"), ENC_NONCE_AT));
            }
        }
        // Chaves: envelope sem cifra (16 bytes) e, dentro, o selado; nos
        // arquivos de acesso o selado começa depois de cabeçalho e sal.
        let slot_at = envelope::PREFIX_LEN + 16 + panda_crypto::SALT_LEN;
        files.push((
            self.paths.keyset.clone(),
            "keys\\keyset".into(),
            envelope::PREFIX_LEN,
        ));
        files.push((
            self.paths.password_slot.clone(),
            "keys\\password".into(),
            slot_at,
        ));
        files.push((
            self.paths.recovery_slot.clone(),
            "keys\\recovery".into(),
            slot_at,
        ));
        for (path, label, at) in files {
            let mut buf = vec![0u8; at + panda_crypto::NONCE_LEN];
            let read = std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut buf));
            if read.is_err() {
                note(label, None, None);
                continue;
            }
            let mut nonce = [0u8; panda_crypto::NONCE_LEN];
            nonce.copy_from_slice(&buf[at..]);
            note(label, Some(nonce), None);
        }
        Ok(audit)
    }

    /// Tamanho guardado de um pedaço: o arquivo do objeto, ou (formato 4)
    /// o envelope dentro do pacote, desde que o pacote esteja no disco com
    /// o tamanho que o índice diz (senão 0: tamanho errado).
    fn stored_len(&self, id: Id, file: &std::path::Path) -> std::io::Result<u64> {
        let Some(store) = self.packs() else {
            return std::fs::metadata(file).map(|m| m.len());
        };
        let Some((meta, e)) = store.index.locate(id) else {
            return Err(std::io::ErrorKind::NotFound.into());
        };
        let m = std::fs::metadata(self.pack_path(meta.id))?;
        Ok(if m.len() == meta.size {
            u64::from(e.len)
        } else {
            0
        })
    }

    /// Formato 4: arquivos do índice que não puderam ser usados, pacotes do
    /// índice ausentes ou (verificação completa) que não conferem com a
    /// chave ou com o índice, pacotes fora do índice e nomes inesperados.
    fn verify_packs(&self, level: VerifyLevel, report: &mut VerifyReport) -> Result<(), RepoError> {
        let Some(store) = self.packs() else {
            return Ok(());
        };
        for p in &store.index.problems {
            report
                .problems
                .push(Problem::new("index.corrupt", p.clone()));
        }
        let (files, unexpected) = self.scan_index_files()?;
        report.index_files = files.len() as u64;
        report.unexpected_files.extend(unexpected);
        let scan = self.scan_packs()?;
        report.unexpected_files.extend(scan.unexpected);
        let on_disk: HashMap<Id, u64> = scan.packs.iter().copied().collect();
        for meta in &store.index.packs {
            report.stored_packs += 1;
            report.stored_pack_bytes += meta.size;
            let label = format!("{}\\{}", crate::pack::PACKS_DIR, meta.id);
            match on_disk.get(&meta.id) {
                None => report.problems.push(Problem::new(
                    "pack.missing",
                    format!("{label}: pacote do índice ausente"),
                )),
                Some(&n) if n != meta.size => report.problems.push(Problem::new(
                    "pack.size_mismatch",
                    format!("{label}: tamanho {n}, o índice diz {}", meta.size),
                )),
                Some(_) if level == VerifyLevel::Full => {
                    match read_file(
                        &self.pack_path(meta.id),
                        crate::pack::MAX_PACK_BYTES,
                        "pacote",
                    )
                    .and_then(|b| self.open_pack(meta.id, &b))
                    {
                        Ok(entries) if entries == meta.entries => {}
                        Ok(_) => report.problems.push(Problem::new(
                            "pack.index_mismatch",
                            format!("{label}: o pacote não confere com o índice"),
                        )),
                        Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => report
                            .problems
                            .push(Problem::new(UNREADABLE_NOW, format!("{label}: {e}"))),
                        Err(e) => report
                            .problems
                            .push(Problem::new("pack.corrupt", format!("{label}: {e}"))),
                    }
                }
                Some(_) => {}
            }
        }
        for (id, len) in scan.packs {
            if !store.index.contains_pack(id) {
                report.orphan_packs += 1;
                report.orphan_pack_bytes += len;
            }
        }
        Ok(())
    }

    /// Todos os arquivos de objeto (id, tamanho no disco) e nomes inesperados.
    /// Formato 4: os pedaços do índice (id, tamanho do envelope); qualquer
    /// coisa em `objects\` é inesperada.
    pub(crate) fn scan_objects(&self) -> Result<ObjectScan, RepoError> {
        let mut scan = ObjectScan::default();
        if let Some(store) = self.packs() {
            scan.objects = store.index.chunk_sizes().collect();
            scan.objects.sort();
            for e in read_dir(&self.paths.objects)? {
                let n = e.file_name().to_string_lossy().into_owned();
                scan.unexpected.push(format!("{OBJECTS_DIR}\\{n}"));
            }
            return Ok(scan);
        }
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
                // Só arquivos: uma pasta com nome de objeto é "inesperada"
                // (nunca apagada).
                let is_file = f.file_type().is_ok_and(|t| t.is_file());
                match Id::parse(&fname) {
                    Some(id) if is_file && fname.starts_with(&dname) => {
                        scan.objects.push((id, len));
                    }
                    _ => scan
                        .unexpected
                        .push(format!("{OBJECTS_DIR}\\{dname}\\{fname}")),
                }
            }
        }
        Ok(scan)
    }

    /// Manifests (arquivos com nome de id) e nomes fora do padrão em
    /// `manifests\`. Mesma listagem na prévia e na coleta.
    pub(crate) fn scan_manifests(&self) -> Result<ManifestScan, RepoError> {
        let mut found = Vec::new();
        let mut unexpected = Vec::new();
        for entry in read_dir(&self.paths.manifests)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            match Id::parse(&name).filter(|_| is_file) {
                Some(id) => found.push((id, entry.metadata().map_or(0, |m| m.len()))),
                None => unexpected.push(format!("{}\\{name}", crate::MANIFESTS_DIR)),
            }
        }
        Ok((found, unexpected))
    }

    /// Coleta de lixo **simulada**: calcula o que os snapshots usam e lista
    /// os objetos e manifests que nenhum usa. **Nada é apagado.** Se algum
    /// snapshot não pôde ser lido por inteiro (commit ou manifest), ou se há
    /// operação interrompida sem resolução, não se sabe o que ele usa: a
    /// lista não é feita e o motivo vai em `blocked`.
    pub fn gc_simulate(&self) -> Result<GcPlan, RepoError> {
        self.gc_simulate_forgetting(&[])
    }

    /// Como [`Repository::gc_simulate`], como se os snapshots `forget` já
    /// tivessem saído: o que só eles usam também aparece como sem uso. Um
    /// snapshot de `forget` ilegível não impede o cálculo (ele vai sair).
    pub fn gc_simulate_forgetting(&self, forget: &[String]) -> Result<GcPlan, RepoError> {
        let mut plan = GcPlan::default();
        let (names, unexpected) = self.commit_names()?;
        for u in unexpected {
            plan.blocked.push(format!("arquivo inesperado em {u}"));
        }
        let forget: HashSet<&str> = forget.iter().map(String::as_str).collect();
        let mut refs = HashSet::new();
        let mut mrefs = HashSet::new();
        for n in &names {
            if forget.contains(n.as_str()) {
                plan.forgotten_snapshots += 1;
                continue;
            }
            let check = self.check_snapshot(n, VerifyLevel::Quick, &mut refs, &mut mrefs);
            plan.snapshots += 1;
            if crate::gc::unreadable(&check) {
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
        plan.blocked.extend(self.index_blocks_gc());
        let scan = self.scan_objects()?;
        plan.unexpected_files = scan.unexpected;
        let (manifests, unexpected) = self.scan_manifests()?;
        plan.unexpected_files.extend(unexpected);
        if !plan.blocked.is_empty() {
            return Ok(plan);
        }
        // Formato 4: a unidade é o pacote (ver `gc.rs`).
        let objects = if self.packs().is_some() {
            let packs = self.pack_plan(&refs)?;
            plan.unexpected_files.extend(packs.unexpected);
            for meta in &packs.keep {
                refs.insert(meta.id);
            }
            packs
                .keep
                .iter()
                .map(|m| (m.id, m.size))
                .chain(packs.drop_indexed)
                .chain(packs.drop_orphans)
                .collect()
        } else {
            scan.objects
        };
        for (id, len) in objects {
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
        for (id, bytes) in manifests {
            if !mrefs.contains(&id) {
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

/// Resultado da auditoria de nonces (formato 3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonceAudit {
    pub nonces: u64,
    /// Formato 4: o mesmo envelope de um pedaço em mais de um pacote
    /// (cópia byte a byte do reempacotamento; não é reuso de nonce).
    pub same_envelope: u64,
    pub duplicates: Vec<String>,
    pub unreadable: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ObjectScan {
    pub(crate) objects: Vec<(Id, u64)>,
    pub(crate) unexpected: Vec<String>,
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
    /// Snapshots (registros de commit) que ficariam.
    pub snapshots: u64,
    /// Snapshots que sairiam (pedidos e com registro de commit).
    pub forgotten_snapshots: u64,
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
