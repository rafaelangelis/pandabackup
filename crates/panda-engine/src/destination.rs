//! Destinos: cópias do repositório em outro lugar (Fase 9, ADR-019).
//!
//! O backup continua gravando no repositório local. O **envio** copia para
//! o destino só o que falta, em ordem segura:
//!
//! 1. cabeçalho (o primeiro: identifica de qual repositório é a cópia);
//! 2. chaves (fatias substituíveis do formato 3 são atualizadas: a senha
//!    trocada no original passa a valer na cópia e a antiga deixa de valer);
//! 3. objetos e manifests;
//! 4. registros de commit, **por último** e só se nada antes deu problema.
//!
//! Um snapshot só existe na cópia quando o registro de commit dele chega
//! (mesma regra do repositório local), então uma queda no meio nunca deixa
//! snapshot falso lá. Cada arquivo é conferido sem chave antes de sair
//! (estrutura e BLAKE3 do envelope), gravado com nome temporário, relido e
//! comparado, e só então recebe o nome final, sem nunca sobrescrever.
//! Nada é apagado na cópia, exceto temporários de envios interrompidos.
//! O envio não precisa da senha: os arquivos vão como estão (cifrados no
//! formato 3).

use crate::{EngineError, refuse_downgrade};
use panda_catalog::{Catalog, DestinationRecord, NewDestination, SendResult};
use panda_fs_windows::medium::Medium;
use panda_repository::inventory::{self, FileClass, Inventory, RepoFile};
use panda_repository::{
    Credentials, HEADER_FILE, LOCK_FILE, RepoHeader, Repository, VerifyLevel, VerifyReport,
};
use panda_storage::{FolderProvider, Key, PutOutcome, StorageError, StorageProvider};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Pastas que formam um repositório na cópia (o motor exige todas ao
/// abrir a cópia para restaurar).
const COPY_DIRS: [&str; 5] = ["objects", "manifests", "commits", "journal", "tmp"];
const TEMP_DIR: &str = "tmp";

fn dest_err(code: &'static str, msg: impl Into<String>) -> EngineError {
    EngineError::Destination(code, msg.into())
}

fn key(s: &str) -> Result<Key, EngineError> {
    Ok(Key::new(s)?)
}

/// Caminho absoluto, como texto (registrado no catálogo).
fn absolute_text(path: &Path) -> Result<(PathBuf, String), EngineError> {
    let abs = std::path::absolute(path).map_err(|e| {
        dest_err(
            "destination.invalid_location",
            format!("caminho inválido: {e}"),
        )
    })?;
    // Sem barra no fim nem `.`/`..`: `E:\copia\` e `E:\copia` são o mesmo.
    let abs: PathBuf = abs.components().collect();
    let text = abs
        .to_str()
        .ok_or(EngineError::LocationNotUnicode)?
        .to_owned();
    Ok((abs, text))
}

/// Forma comparável de um caminho: canônica da parte que existe + o resto,
/// sem diferenciar maiúsculas.
fn comparable(path: &Path) -> String {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while std::fs::symlink_metadata(&existing).is_err() {
        match (
            existing.file_name().map(std::ffi::OsStr::to_os_string),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut out = std::fs::canonicalize(&existing).unwrap_or(existing);
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    text_form(&out.to_string_lossy())
}

/// `a` está dentro de `b` (ou é `b`)?
fn inside(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}\\"))
}

/// Sufixo da marca de identidade (ver [`marker_visible`]).
const MARKER_SUFFIX: &str = ".panda-identidade";

/// Mesma pasta física por outro nome? Grava uma marca em `origin\tmp` e
/// diz qual das `places` a enxerga em `<place>\tmp`. Pega o que comparar
/// caminhos não pega: `\\servidor\c$\x` × `C:\x`, IP × nome, letra
/// mapeada × compartilhamento. A marca é apagada em seguida.
fn marker_visible(origin: &Path, places: &[PathBuf]) -> Result<Option<usize>, EngineError> {
    let name = format!("{}{MARKER_SUFFIX}", uuid::Uuid::new_v4());
    let marker = origin.join(TEMP_DIR).join(&name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|e| {
            dest_err(
                "destination.identity_unknown",
                format!(
                    "não foi possível conferir se o destino é a mesma pasta do repositório: {e}"
                ),
            )
        })?;
    let found = places
        .iter()
        .position(|p| std::fs::symlink_metadata(p.join(TEMP_DIR).join(&name)).is_ok());
    // A abertura do repositório limpa `tmp`: se a marca sumiu no meio, a
    // resposta não vale.
    match std::fs::remove_file(&marker) {
        Ok(()) => Ok(found),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && found.is_none() => Err(dest_err(
            "destination.busy",
            "o repositório estava sendo aberto ao mesmo tempo; tente de novo",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(found),
        Err(e) => {
            tracing::warn!(error = %e, "marca de identidade não apagada");
            Ok(found)
        }
    }
}

/// `path` e as pastas acima dela que existem.
fn existing_ancestors(path: &Path) -> Vec<PathBuf> {
    path.ancestors()
        .filter(|a| !a.as_os_str().is_empty() && std::fs::symlink_metadata(a).is_ok())
        .map(Path::to_path_buf)
        .collect()
}

/// Destino cadastrado e o repositório dele.
fn load(catalog: &Catalog, id: &str) -> Result<(DestinationRecord, PathBuf), EngineError> {
    let d = catalog
        .destination(id)?
        .ok_or_else(|| dest_err("destination.unknown", "destino não cadastrado"))?;
    let repo = catalog
        .repositories()?
        .into_iter()
        .find(|r| r.id == d.repository_id)
        .ok_or_else(|| {
            dest_err(
                "destination.repository_unknown",
                "o repositório do destino não está no catálogo",
            )
        })?;
    Ok((d, PathBuf::from(repo.location)))
}

fn provider(d: &DestinationRecord) -> Result<FolderProvider, EngineError> {
    if d.kind != "folder" {
        return Err(dest_err(
            "destination.kind_unsupported",
            format!(
                "tipo de destino \"{}\" não é suportado por esta versão",
                d.kind
            ),
        ));
    }
    Ok(FolderProvider::new(&d.location, TEMP_DIR)?)
}

/// Repositório sem criptografia (formatos 1 e 2) não vai para a rede.
fn refuse_unencrypted_on_network(header: &RepoHeader, medium: Medium) -> Result<(), EngineError> {
    if medium == Medium::Network && !header.is_encrypted() {
        return Err(dest_err(
            "destination.unencrypted_network",
            "repositório sem criptografia (formato 1 ou 2) não pode ser copiado para uma pasta de rede; crie um repositório cifrado (formato 3)",
        ));
    }
    Ok(())
}

/// A pasta do destino tem só o que um envio do PANDA BACKUP deixa antes do
/// cabeçalho (reserva e temporários)?
fn copy_root_is_empty(p: &dyn StorageProvider) -> Result<bool, EngineError> {
    let (files, dirs) = p.list_root()?;
    Ok(files.iter().all(|e| e.name == LOCK_FILE)
        && dirs
            .iter()
            .all(|d| SYSTEM_DIRS.contains(&d.as_str()) || is_empty_copy_dir(p, d)))
}

/// Pastas do Windows na raiz de um disco (destino = raiz de um pendrive).
const SYSTEM_DIRS: [&str; 2] = ["System Volume Information", "$RECYCLE.BIN"];

fn is_empty_copy_dir(p: &dyn StorageProvider, d: &str) -> bool {
    COPY_DIRS.contains(&d)
        && Key::new(d).is_ok_and(|k| {
            p.list(&k).is_ok_and(|f| {
                f.iter().all(|e| {
                    d == TEMP_DIR
                        && (e.name.ends_with(panda_storage::folder::TEMP_SUFFIX)
                            || e.name.ends_with(MARKER_SUFFIX))
                })
            }) && p.list_dirs(&k).is_ok_and(|s| s.is_empty())
        })
}

/// Cadastra uma pasta como destino do repositório em `repo_path`.
pub fn add_destination(
    catalog: &Catalog,
    repo_path: &Path,
    location: &Path,
) -> Result<DestinationRecord, EngineError> {
    let header = Repository::probe(repo_path)?;
    let Some(registered) = catalog
        .repositories()?
        .into_iter()
        .find(|r| r.id == header.repository_id)
    else {
        return Err(dest_err(
            "destination.repository_unknown",
            "o repositório ainda não está no catálogo; abra-o uma vez (ex.: `repo status`) antes",
        ));
    };
    // O repositório pelo caminho registrado: uma cópia (com o mesmo
    // cabeçalho) informada no lugar dele trocaria os papéis.
    if comparable(repo_path) != comparable(Path::new(&registered.location)) {
        return Err(dest_err(
            "destination.repository_location_mismatch",
            format!(
                "este repositório está registrado em {}; informe esse caminho (se a pasta informada é uma cópia, ela não pode ser o repositório de um destino)",
                registered.location
            ),
        ));
    }
    let (abs, text) = absolute_text(location)?;
    let (repo_cmp, dest_cmp) = (comparable(repo_path), comparable(&abs));
    let overlap = || {
        dest_err(
            "destination.overlaps_repository",
            "o destino não pode ser o próprio repositório, ficar dentro dele nem contê-lo",
        )
    };
    if inside(&dest_cmp, &repo_cmp) || inside(&repo_cmp, &dest_cmp) {
        return Err(overlap());
    }
    // O mesmo lugar por outro nome (compartilhamento da própria máquina,
    // IP, letra mapeada): o destino ou uma pasta acima dele é o repositório?
    if marker_visible(repo_path, &existing_ancestors(&abs))?.is_some() {
        return Err(overlap());
    }
    let p = FolderProvider::new(&abs, TEMP_DIR)?;
    let medium = p.medium();
    refuse_unencrypted_on_network(&header, medium)?;
    match p.check() {
        Ok(()) => {
            // Pasta existente: vazia ou cópia deste mesmo repositório.
            match p.head(&key(HEADER_FILE)?)? {
                Some(_) => {
                    same_repository(&p, repo_path)?;
                    // Já cadastrada por outro nome?
                    let others: Vec<PathBuf> = catalog
                        .destinations(Some(&header.repository_id))?
                        .into_iter()
                        .map(|d| PathBuf::from(d.location))
                        .collect();
                    if marker_visible(&abs, &others)?.is_some() {
                        return Err(dest_err(
                            "destination.already_registered",
                            "esta pasta já é um destino cadastrado (com outro nome de caminho)",
                        ));
                    }
                }
                None if copy_root_is_empty(&p)? => {}
                None => {
                    return Err(dest_err(
                        "destination.not_empty",
                        "a pasta do destino não está vazia e não é uma cópia deste repositório; escolha uma pasta vazia",
                    ));
                }
            }
        }
        Err(StorageError::RootMissing) => {
            p.create_root()?;
            if medium != Medium::Network
                && let Err(e) = panda_fs_windows::acl::restrict_to_current_user(&abs)
            {
                tracing::info!(error = %e, "permissão restrita não aplicada na pasta do destino");
            }
        }
        Err(e) => return Err(e.into()),
    }
    let d = catalog.add_destination(&NewDestination {
        repository_id: &header.repository_id,
        kind: "folder",
        location: &text,
        medium: medium.as_str(),
    })?;
    catalog.record_audit(
        "destination.added",
        true,
        Some(&format!("{} ({})", d.id, medium.as_str())),
    )?;
    Ok(d)
}

/// Remove só o cadastro; a cópia no destino continua lá.
pub fn remove_destination(catalog: &Catalog, id: &str) -> Result<bool, EngineError> {
    let removed = catalog.remove_destination(id)?;
    if removed {
        catalog.record_audit("destination.removed", true, Some(id))?;
    }
    Ok(removed)
}

/// O cabeçalho da cópia é byte a byte o do repositório?
fn same_repository(p: &dyn StorageProvider, repo_path: &Path) -> Result<(), EngineError> {
    let local = std::fs::read(repo_path.join(HEADER_FILE)).map_err(|e| {
        dest_err(
            "destination.local_unreadable",
            format!("cabeçalho do repositório: {e}"),
        )
    })?;
    let theirs = p.get(&key(HEADER_FILE)?, FileClass::Header.limit())?;
    if theirs != local {
        return Err(dest_err(
            "destination.other_repository",
            "a pasta do destino tem a cópia de OUTRO repositório (ou outro disco na mesma letra); nada foi alterado",
        ));
    }
    Ok(())
}

/// Problema num arquivo que não interrompe o envio, mas impede o envio dos
/// registros de commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendProblem {
    pub code: &'static str,
    pub file: String,
    pub detail: String,
}

/// O que um envio fez.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendReport {
    pub destination_id: String,
    pub location: String,
    pub medium: &'static str,
    pub result: SendResult,
    /// Arquivos gravados agora (e conferidos).
    pub files_sent: u64,
    pub bytes_sent: u64,
    /// Arquivos que já estavam na cópia (envio retomado ou nada novo).
    pub files_already_there: u64,
    /// Fatias de chave substituídas (senha trocada, chave de recuperação
    /// nova, rotação).
    pub keys_replaced: u32,
    pub commits_sent: u64,
    /// Snapshots com commit na cópia ao fim.
    pub snapshots_on_copy: u64,
    /// Snapshots que só existem na cópia (ex.: backup feito direto nela).
    /// Mantidos; o envio só acrescenta.
    pub snapshots_only_on_copy: Vec<String>,
    pub temps_cleaned: u32,
    /// Itens no repositório local que não são dele (não enviados).
    pub foreign_local: Vec<String>,
    pub problems: Vec<SendProblem>,
}

/// Envio interrompido (destino caiu, ocupado, outro repositório...).
#[derive(Debug)]
pub struct SendFailure {
    pub error: EngineError,
    /// O que chegou a ser feito antes da interrupção.
    pub report: Box<SendReport>,
}

/// Opções do envio (falhas injetadas nos testes).
#[derive(Debug, Default, Clone)]
pub struct SendOptions {
    #[cfg(feature = "fault-injection")]
    pub fault: Option<panda_storage::folder::PutFault>,
}

pub fn send(catalog: &Catalog, destination_id: &str) -> Result<SendReport, SendFailure> {
    send_with(catalog, destination_id, &SendOptions::default())
}

pub fn send_with(
    catalog: &Catalog,
    destination_id: &str,
    opts: &SendOptions,
) -> Result<SendReport, SendFailure> {
    let mut report = SendReport {
        destination_id: destination_id.to_owned(),
        location: String::new(),
        medium: Medium::Unavailable.as_str(),
        result: SendResult::Failed,
        files_sent: 0,
        bytes_sent: 0,
        files_already_there: 0,
        keys_replaced: 0,
        commits_sent: 0,
        snapshots_on_copy: 0,
        snapshots_only_on_copy: Vec::new(),
        temps_cleaned: 0,
        foreign_local: Vec::new(),
        problems: Vec::new(),
    };
    let outcome = run_send(catalog, destination_id, opts, &mut report);
    let (result, code, detail) = match &outcome {
        Ok(()) if report.problems.is_empty() => (SendResult::Ok, None, None),
        Ok(()) => {
            let first = &report.problems[0];
            (
                SendResult::Failed,
                Some(first.code),
                Some(format!(
                    "{} problema(s); primeiro: {}: {}",
                    report.problems.len(),
                    first.file,
                    first.detail
                )),
            )
        }
        Err(e) => {
            let partial = report.files_sent > 0 || report.keys_replaced > 0;
            (
                if partial {
                    SendResult::Partial
                } else {
                    SendResult::Failed
                },
                Some(e.code()),
                Some(e.to_string()),
            )
        }
    };
    report.result = result;
    if catalog.destination(destination_id).ok().flatten().is_some() {
        let on_copy = (result == SendResult::Ok).then_some(report.snapshots_on_copy);
        if let Err(e) =
            catalog.record_send(destination_id, result, code, detail.as_deref(), on_copy)
        {
            tracing::warn!(
                code = e.code(),
                "resultado do envio não registrado no catálogo"
            );
        }
        let audit = format!(
            "{destination_id}: {} enviados, {} já existiam, {} commits; {}",
            report.files_sent,
            report.files_already_there,
            report.commits_sent,
            code.unwrap_or("ok")
        );
        if let Err(e) =
            catalog.record_audit("destination.send", result == SendResult::Ok, Some(&audit))
        {
            tracing::warn!(code = e.code(), "envio não registrado na auditoria");
        }
    }
    match outcome {
        Ok(()) => Ok(report),
        Err(error) => Err(SendFailure {
            error,
            report: Box::new(report),
        }),
    }
}

fn run_send(
    catalog: &Catalog,
    destination_id: &str,
    #[allow(unused_variables)] opts: &SendOptions,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    let (d, repo_path) = load(catalog, destination_id)?;
    report.location.clone_from(&d.location);
    let p = provider(&d)?;
    #[cfg(feature = "fault-injection")]
    p.set_fault(opts.fault);
    let medium = p.medium();
    report.medium = medium.as_str();
    let header = Repository::probe(&repo_path)?;
    if header.repository_id != d.repository_id {
        return Err(dest_err(
            "destination.repository_changed",
            "o repositório no local registrado não é mais o deste destino; nada foi enviado",
        ));
    }
    refuse_downgrade(catalog, &repo_path.to_string_lossy(), &header)?;
    refuse_unencrypted_on_network(&header, medium)?;
    p.check()?;
    let _lock = p.lock(&key(LOCK_FILE)?)?;
    match p.head(&key(HEADER_FILE)?)? {
        Some(_) => {
            same_repository(&p, &repo_path)?;
            // O destino é o próprio repositório por outro nome? (Enviar
            // "para ele mesmo" diria "cópia completa" sem haver cópia.)
            if marker_visible(&repo_path, &[PathBuf::from(&d.location)])?.is_some() {
                return Err(dest_err(
                    "destination.is_the_repository",
                    "o destino é a própria pasta do repositório (com outro nome de caminho); não há cópia. Remova este destino",
                ));
            }
        }
        None if copy_root_is_empty(&p)? => {}
        None => {
            return Err(dest_err(
                "destination.not_empty",
                "a pasta do destino não está vazia e não é uma cópia deste repositório; nada foi enviado",
            ));
        }
    }
    report.temps_cleaned = p.clean_temp()?;
    let inv = inventory::inventory(&repo_path)?;
    report.foreign_local.clone_from(&inv.foreign);
    // Item estranho dentro das pastas de dados: o repositório não o grava,
    // mas, se um arquivo dele foi renomeado (ex.: maiúsculas), um commit
    // pode depender dele. Sem enviá-lo, os commits ficam retidos.
    for f in &inv.foreign {
        if ["objects/", "manifests/", "commits/"]
            .iter()
            .any(|d| f.starts_with(d))
        {
            report.problems.push(SendProblem {
                code: "destination.local_foreign",
                file: f.clone(),
                detail:
                    "item fora do padrão do repositório dentro de uma pasta de dados; não enviado"
                        .into(),
            });
        }
    }
    let remote = remote_files(&p)?;

    // 1. Cabeçalho e estrutura.
    let header_file = inv
        .header
        .clone()
        .ok_or_else(|| dest_err("destination.local_unreadable", "repositório sem cabeçalho"))?;
    let problems_before = report.problems.len();
    send_file(&p, &header, &header_file, &remote, report)?;
    // Sem cabeçalho, a pasta não é reconhecida como cópia no próximo envio:
    // nada mais é gravado.
    if let Some(first) = report.problems.get(problems_before) {
        return Err(dest_err(
            "destination.header_failed",
            format!(
                "o cabeçalho não chegou íntegro à cópia ({}): {}; nada mais foi enviado",
                first.code, first.detail
            ),
        ));
    }
    for dir in COPY_DIRS {
        p.ensure_dir(&key(dir)?)?;
    }
    // 2. Chaves.
    for f in &inv.keys {
        if f.class.is_mutable() {
            send_mutable(&p, &header, f, report)?;
        } else {
            send_file(&p, &header, f, &remote, report)?;
        }
    }
    // 3. Objetos e manifests.
    for f in inv.objects.iter().chain(&inv.manifests) {
        send_file(&p, &header, f, &remote, report)?;
    }
    // 4. Commits: só se nada antes deu problema (um commit na cópia sem um
    // arquivo de que ele depende seria um snapshot falso).
    if report.problems.is_empty() {
        for f in &inv.commits {
            let before = report.files_sent;
            send_file(&p, &header, f, &remote, report)?;
            report.commits_sent += report.files_sent - before;
        }
    }
    finish_counts(&p, &inv, report)
}

fn finish_counts(
    p: &dyn StorageProvider,
    inv: &Inventory,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    let local: HashSet<&str> = inv.commits.iter().map(|f| file_name(&f.rel)).collect();
    let on_copy = p.list(&key("commits")?)?;
    report.snapshots_on_copy = on_copy.len() as u64;
    report.snapshots_only_on_copy = on_copy
        .iter()
        .filter(|e| !local.contains(e.name.as_str()))
        .map(|e| e.name.clone())
        .collect();
    Ok(())
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Tamanhos dos arquivos já na cópia, por caminho relativo.
fn remote_files(p: &dyn StorageProvider) -> Result<HashMap<String, u64>, EngineError> {
    let mut out = HashMap::new();
    let mut add = |dir: &str, entries: Vec<panda_storage::Entry>| {
        for e in entries {
            out.insert(format!("{dir}/{}", e.name), e.size);
        }
    };
    for dir in ["manifests", "commits", "keys"] {
        add(dir, p.list(&key(dir)?)?);
    }
    for sub in p.list_dirs(&key("objects")?)? {
        if let Ok(k) = Key::new(&format!("objects/{sub}")) {
            let entries = p.list(&k)?;
            add(&format!("objects/{sub}"), entries);
        }
    }
    for e in p.list_root()?.0 {
        out.insert(e.name.clone(), e.size);
    }
    Ok(out)
}

/// Lê e confere um arquivo local; problema → registrado, `None`.
fn read_local(header: &RepoHeader, f: &RepoFile, report: &mut SendReport) -> Option<Vec<u8>> {
    let bytes = match panda_fs_windows::atomic::read_limited(&f.path, f.class.limit()) {
        Ok(b) => b,
        Err(e) => {
            report.problems.push(SendProblem {
                code: "destination.local_unreadable",
                file: f.rel.clone(),
                detail: e.to_string(),
            });
            return None;
        }
    };
    if let Err(e) = inventory::check_file(header, f, &bytes) {
        report.problems.push(SendProblem {
            code: "destination.local_corrupt",
            file: f.rel.clone(),
            detail: format!("arquivo corrompido no repositório local, não enviado: {e}"),
        });
        return None;
    }
    Some(bytes)
}

/// Erros que interrompem o envio (destino caiu, ocupado...). Os outros
/// viram problema do arquivo e o envio continua.
fn is_fatal(e: &StorageError) -> bool {
    matches!(
        e,
        StorageError::Unavailable(_)
            | StorageError::Busy
            | StorageError::RootMissing
            | StorageError::Io { .. }
            | StorageError::ReparsePoint(_)
    )
}

fn send_file(
    p: &dyn StorageProvider,
    header: &RepoHeader,
    f: &RepoFile,
    remote: &HashMap<String, u64>,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    match remote.get(&f.rel) {
        Some(&size) if size == f.size => {
            report.files_already_there += 1;
            return Ok(());
        }
        Some(_) => {
            report.problems.push(SendProblem {
                code: "destination.conflict",
                file: f.rel.clone(),
                detail: "já existe na cópia com outro tamanho; nada foi sobrescrito".into(),
            });
            return Ok(());
        }
        None => {}
    }
    let Some(bytes) = read_local(header, f, report) else {
        return Ok(());
    };
    match p.put_new(&key(&f.rel)?, &bytes) {
        Ok(PutOutcome::Created) => {
            report.files_sent += 1;
            report.bytes_sent += bytes.len() as u64;
        }
        Ok(PutOutcome::AlreadyIdentical) => report.files_already_there += 1,
        Err(e) if is_fatal(&e) => return Err(e.into()),
        Err(e) => report.problems.push(SendProblem {
            code: e.code(),
            file: f.rel.clone(),
            detail: e.to_string(),
        }),
    }
    Ok(())
}

/// Fatia de chave: substituída se diferente (a mais recente do original
/// vale; a senha antiga deixa de abrir a cópia).
fn send_mutable(
    p: &dyn StorageProvider,
    header: &RepoHeader,
    f: &RepoFile,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    let Some(bytes) = read_local(header, f, report) else {
        return Ok(());
    };
    let k = key(&f.rel)?;
    let current = match p.get(&k, f.class.limit()) {
        Ok(b) => Some(b),
        Err(StorageError::NotFound(_)) => None,
        Err(e) => return Err(e.into()),
    };
    if current.as_deref() == Some(&bytes[..]) {
        report.files_already_there += 1;
        return Ok(());
    }
    match p.put_replace(&k, &bytes) {
        Ok(()) => {
            if current.is_some() {
                report.keys_replaced += 1;
            } else {
                report.files_sent += 1;
                report.bytes_sent += bytes.len() as u64;
            }
            Ok(())
        }
        // Fatia de chave que falhou na substituição pode ter ficado
        // inválida na cópia: o envio para aqui (o próximo grava de novo).
        Err(e) => Err(e.into()),
    }
}

/// Resultado da conferência de uma cópia.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyCheck {
    pub destination_id: String,
    pub location: String,
    /// Arquivos do original ainda não enviados (o próximo envio manda).
    pub not_yet_sent: Vec<String>,
    /// Mesmo nome, tamanho diferente (cópia alterada ou corrompida).
    pub size_mismatch: Vec<String>,
    /// Mesmo tamanho, conteúdo que não confere (BLAKE3 do envelope ou nome
    /// × conteúdo): corrompido ou alterado na cópia.
    pub corrupt: Vec<String>,
    /// Fatias de chave diferentes das do original (senha trocada ainda não
    /// enviada): o próximo envio atualiza.
    pub keys_outdated: Vec<String>,
    /// Snapshots que só existem na cópia.
    pub snapshots_only_on_copy: Vec<String>,
    pub snapshots_on_copy: u64,
    /// Verificação completa (abrindo a cópia com a chave), se pedida.
    pub full: Option<VerifyReport>,
}

impl CopyCheck {
    /// A cópia está íntegra (pode faltar o que ainda não foi enviado).
    pub fn is_ok(&self) -> bool {
        self.size_mismatch.is_empty()
            && self.corrupt.is_empty()
            && self.full.as_ref().is_none_or(VerifyReport::is_ok)
    }
}

/// Confere a cópia. Sem chave: relê cada arquivo da cópia e confere
/// estrutura e BLAKE3 do envelope (e nome × conteúdo), mais o que falta.
/// Completa: abre a cópia com as credenciais e decifra tudo.
pub fn verify_copy(
    catalog: &Catalog,
    destination_id: &str,
    full: Option<&Credentials>,
) -> Result<CopyCheck, EngineError> {
    let (d, repo_path) = load(catalog, destination_id)?;
    let p = provider(&d)?;
    p.check()?;
    let check = {
        let _lock = p.lock(&key(LOCK_FILE)?)?;
        same_repository(&p, &repo_path)?;
        if marker_visible(&repo_path, &[PathBuf::from(&d.location)])?.is_some() {
            return Err(dest_err(
                "destination.is_the_repository",
                "o destino é a própria pasta do repositório (com outro nome de caminho); não há cópia",
            ));
        }
        let header = Repository::probe(&repo_path)?;
        let inv = inventory::inventory(&repo_path)?;
        let remote = remote_files(&p)?;
        let mut check = CopyCheck {
            destination_id: d.id.clone(),
            location: d.location.clone(),
            not_yet_sent: Vec::new(),
            size_mismatch: Vec::new(),
            corrupt: Vec::new(),
            keys_outdated: Vec::new(),
            snapshots_only_on_copy: Vec::new(),
            snapshots_on_copy: 0,
            full: None,
        };
        let all = inv
            .header
            .iter()
            .chain(&inv.keys)
            .chain(&inv.objects)
            .chain(&inv.manifests)
            .chain(&inv.commits);
        for f in all {
            match remote.get(&f.rel) {
                None => check.not_yet_sent.push(f.rel.clone()),
                // Fatias de chave mudam com a troca de senha: o envio
                // atualiza. Comparadas byte a byte (são pequenas).
                Some(_) if f.class.is_mutable() => {
                    let local = std::fs::read(&f.path).map_err(|e| {
                        dest_err("destination.local_unreadable", format!("{}: {e}", f.rel))
                    })?;
                    if p.get(&key(&f.rel)?, f.class.limit())? != local {
                        check.keys_outdated.push(f.rel.clone());
                    }
                }
                Some(&s) if s != f.size => check.size_mismatch.push(f.rel.clone()),
                // Com a chave, a verificação completa relê e decifra tudo
                // o que os snapshots usam (e confere mais): não lê duas vezes.
                Some(_) if full.is_some() => {}
                Some(_) => {
                    let theirs = p.get(&key(&f.rel)?, f.class.limit())?;
                    let on_copy = RepoFile {
                        size: theirs.len() as u64,
                        ..f.clone()
                    };
                    if inventory::check_file(&header, &on_copy, &theirs).is_err() {
                        check.corrupt.push(f.rel.clone());
                    }
                }
            }
        }
        let mut counts = SendReport {
            destination_id: String::new(),
            location: String::new(),
            medium: "",
            result: SendResult::Ok,
            files_sent: 0,
            bytes_sent: 0,
            files_already_there: 0,
            keys_replaced: 0,
            commits_sent: 0,
            snapshots_on_copy: 0,
            snapshots_only_on_copy: Vec::new(),
            temps_cleaned: 0,
            foreign_local: Vec::new(),
            problems: Vec::new(),
        };
        finish_counts(&p, &inv, &mut counts)?;
        check.snapshots_on_copy = counts.snapshots_on_copy;
        check.snapshots_only_on_copy = counts.snapshots_only_on_copy;
        check
    };
    let mut check = check;
    if let Some(creds) = full {
        let repo = open_copy_at(catalog, &d, creds)?;
        check.full = Some(repo.verify(VerifyLevel::Full)?);
    }
    let ok = check.is_ok();
    catalog.record_audit(
        "destination.verified",
        ok,
        Some(&format!(
            "{}: {} faltando, {} com tamanho diferente, {} corrompidos, completa={}",
            d.id,
            check.not_yet_sent.len(),
            check.size_mismatch.len(),
            check.corrupt.len(),
            full.is_some()
        )),
    )?;
    Ok(check)
}

/// Abre a cópia (para restaurar ou verificar) **sem** mudar o local do
/// repositório no catálogo e sem sincronizar o catálogo com ela.
pub fn open_copy(
    catalog: &Catalog,
    destination_id: &str,
    creds: &Credentials,
) -> Result<Repository, EngineError> {
    let (d, _) = load(catalog, destination_id)?;
    open_copy_at(catalog, &d, creds)
}

fn open_copy_at(
    catalog: &Catalog,
    d: &DestinationRecord,
    creds: &Credentials,
) -> Result<Repository, EngineError> {
    let path = Path::new(&d.location);
    let probe = Repository::probe(path)?;
    if probe.repository_id != d.repository_id {
        return Err(dest_err(
            "destination.other_repository",
            "a pasta do destino tem a cópia de OUTRO repositório (ou outro disco na mesma letra)",
        ));
    }
    refuse_downgrade(catalog, &d.location, &probe)?;
    let (repo, recovery) = Repository::open_with(path, creds)?;
    refuse_downgrade(catalog, &d.location, repo.header())?;
    if !recovery.is_empty() {
        tracing::info!(
            temporarios = recovery.temp_files_removed,
            "cópia aberta: temporários de envio interrompido removidos"
        );
    }
    Ok(repo)
}

/// Forma de texto de um caminho registrado, sem acessar o disco.
fn text_form(s: &str) -> String {
    let s = s.to_lowercase();
    let s = s.strip_prefix(r"\\?\unc\").map_or_else(
        || s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
        |u| format!(r"\\{u}"),
    );
    s.trim_end_matches('\\').to_owned()
}

/// `path` é a cópia (destino cadastrado) do repositório `repository_id`?
/// Para recusar abri-la como se fosse o repositório: isso mudaria o local
/// registrado e os backups seguintes iriam para a cópia.
///
/// Pelo caminho registrado do repositório, nada nos destinos é acessado
/// (eles podem estar fora do ar). Por outro nome, confere fisicamente com
/// uma marca (ver [`marker_visible`]).
pub(crate) fn registered_copy_at(
    catalog: &Catalog,
    path: &Path,
    repository_id: &str,
) -> Result<Option<DestinationRecord>, EngineError> {
    let dests = catalog.destinations(Some(repository_id))?;
    if dests.is_empty() {
        return Ok(None);
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let abs: PathBuf = abs.components().collect();
    let forms = [text_form(&abs.to_string_lossy()), comparable(&abs)];
    if let Some(d) = dests
        .iter()
        .find(|d| forms.contains(&text_form(&d.location)))
    {
        return Ok(Some(d.clone()));
    }
    let original = catalog
        .repositories()?
        .into_iter()
        .any(|r| r.id == repository_id && forms.contains(&text_form(&r.location)));
    if original {
        return Ok(None);
    }
    let places: Vec<PathBuf> = dests.iter().map(|d| PathBuf::from(&d.location)).collect();
    Ok(marker_visible(&abs, &places)?.map(|i| dests[i].clone()))
}
