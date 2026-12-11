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
//! O envio não precisa da senha do repositório: os arquivos vão como estão
//! (cifrados no formato 3).
//!
//! Tipos de destino: pasta (disco local, removível, rede SMB; Fase 9) e
//! servidor SFTP (Fase 9b). A cópia num servidor SFTP não é aberta direto:
//! para restaurar ou verificar com a senha, ela é **baixada** antes para
//! uma pasta local ([`download_copy`]), conferida arquivo a arquivo.

use crate::{EngineError, refuse_downgrade};
use panda_catalog::{
    Catalog, DestinationLock, DestinationRecord, NewDestination, S3Details, SendResult, SftpDetails,
};
use panda_fs_windows::medium::Medium;
use panda_repository::inventory::{self, FileClass, Inventory, RepoFile};
use panda_repository::{
    Credentials, HEADER_FILE, LOCK_FILE, RepoHeader, Repository, VerifyLevel, VerifyReport,
};
use panda_storage::{
    Addressing, FolderProvider, HostKey, Key, PutOutcome, S3Auth, S3Provider, S3Target, SftpAuth,
    SftpProvider, SftpTarget, StorageError, StorageProvider,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Tipo "pasta" no catálogo.
pub const KIND_FOLDER: &str = "folder";
/// Tipo "servidor SFTP" no catálogo.
pub const KIND_SFTP: &str = "sftp";
/// Tipo "bucket S3" no catálogo.
pub const KIND_S3: &str = "s3";

/// Destino num servidor (SFTP, S3): conferência completa e restauração
/// baixam a cópia antes (nada é decifrado nem aberto no servidor).
pub fn is_remote(kind: &str) -> bool {
    kind == KIND_SFTP || kind == KIND_S3
}

/// Credencial de um destino que pede (SFTP): a senha do servidor ou a frase
/// da chave SSH. O aplicativo carrega (DPAPI) ou pede ao usuário; nunca vai
/// para o catálogo, mensagens ou logs.
#[derive(Clone, Default)]
pub struct DestAccess {
    pub secret: Option<Zeroizing<String>>,
    /// Ler a cópia como ela era nesta data (Fase 11b; só destino S3 com
    /// versões): para baixar, restaurar ou conferir o estado de antes de
    /// um ataque. Só leitura.
    pub as_of: Option<time::OffsetDateTime>,
}

impl std::fmt::Debug for DestAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestAccess")
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("as_of", &self.as_of)
            .finish()
    }
}

/// Data em RFC 3339 (UTC).
fn rfc3339(t: time::OffsetDateTime) -> String {
    t.to_offset(time::UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn parse_rfc3339(s: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
}

/// Destino aberto.
enum Dest {
    Folder(FolderProvider),
    Sftp(Box<SftpProvider>),
    S3(Box<S3Provider>),
}

impl Dest {
    fn p(&self) -> &dyn StorageProvider {
        match self {
            Self::Folder(f) => f,
            Self::Sftp(s) => s.as_ref(),
            Self::S3(s) => s.as_ref(),
        }
    }
}

/// Pastas que formam um repositório na cópia (o motor exige todas ao
/// abrir a cópia para restaurar).
const COPY_DIRS: [&str; 5] = ["objects", "manifests", "commits", "journal", "tmp"];
/// Pastas a mais do formato 4 (Fase 14c), criadas só nas cópias dele.
const PACKED_DIRS: [&str; 2] = ["packs", "index"];

/// Pastas que a cópia deste repositório precisa ter.
fn copy_dirs(header: &RepoHeader) -> Vec<&'static str> {
    let mut v = COPY_DIRS.to_vec();
    if header.is_packed() {
        v.extend(PACKED_DIRS);
    }
    v
}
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
/// Marca permanente de um destino SFTP na pasta do servidor
/// (`tmp/<id do destino>.panda-destino`): a mesma pasta por outro nome
/// (outro nome do servidor, link que o servidor não resolve) é reconhecida.
const DEST_MARK_SUFFIX: &str = ".panda-destino";

/// Mesma pasta física por outro nome? Grava uma marca em `origin\tmp` e
/// diz qual das `places` a enxerga em `<place>\tmp`. Pega o que comparar
/// caminhos não pega: `\\servidor\c$\x` × `C:\x`, IP × nome, letra
/// mapeada × compartilhamento. A marca é apagada em seguida.
fn marker_visible(origin: &Path, places: &[PathBuf]) -> Result<Option<usize>, EngineError> {
    marker_check(origin, |name| {
        Ok(places
            .iter()
            .position(|p| std::fs::symlink_metadata(p.join(TEMP_DIR).join(name)).is_ok()))
    })
}

/// O destino `p` (ou, com `ancestors`, uma pasta acima dele) é a pasta
/// local `origin` por outro nome? Mesma marca de [`marker_visible`],
/// procurada pelo próprio destino (funciona também num servidor SFTP que
/// enxerga esta máquina).
fn marker_seen_by(
    origin: &Path,
    p: &dyn StorageProvider,
    ancestors: bool,
) -> Result<Option<usize>, EngineError> {
    marker_check(origin, |name| Ok(p.marker_seen(name, ancestors)?))
}

fn marker_check(
    origin: &Path,
    seen: impl FnOnce(&str) -> Result<Option<usize>, EngineError>,
) -> Result<Option<usize>, EngineError> {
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
    let found = seen(&name);
    // A abertura do repositório limpa `tmp`: se a marca sumiu no meio, a
    // resposta não vale.
    let removed = std::fs::remove_file(&marker);
    let found = found?;
    match removed {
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

/// Conecta ao destino (SFTP: com a chave do servidor confirmada no
/// cadastro e a credencial de `access`).
fn open_dest(
    catalog: &Catalog,
    d: &DestinationRecord,
    access: &DestAccess,
) -> Result<Dest, EngineError> {
    if access.as_of.is_some() && d.kind != KIND_S3 {
        return Err(dest_err(
            "destination.as_of_unsupported",
            "ler a cópia como era numa data só existe em destino S3 (com versões)",
        ));
    }
    match d.kind.as_str() {
        KIND_FOLDER => Ok(Dest::Folder(FolderProvider::new(&d.location, TEMP_DIR)?)),
        KIND_SFTP => {
            let s = sftp_details(catalog, &d.id)?;
            let target = SftpTarget::new(&s.username, &s.host, s.port, &s.remote_path)?;
            let auth = sftp_auth(&s, access)?;
            Ok(Dest::Sftp(Box::new(SftpProvider::connect(
                target,
                &s.host_key_fingerprint,
                &auth,
                TEMP_DIR,
            )?)))
        }
        KIND_S3 => {
            let s = s3_details(catalog, &d.id)?;
            let target = s3_target(&s)?;
            let secret = access.secret.clone().ok_or_else(|| {
                dest_err(
                    "destination.secret_missing",
                    "falta o segredo da chave de acesso S3 deste destino",
                )
            })?;
            let auth = S3Auth {
                access_key: s.access_key_id.clone(),
                secret,
            };
            let mut p = S3Provider::connect(target, auth, TEMP_DIR)?;
            if let Some(l) = catalog.destination_lock(&d.id)? {
                p = p.require_lock(l.min_days);
                if l.mode == "COMPLIANCE" {
                    p = p.require_compliance();
                }
            }
            if let Some(t) = access.as_of {
                p.view_as_of(t)?;
            }
            Ok(Dest::S3(Box::new(p)))
        }
        other => Err(dest_err(
            "destination.kind_unsupported",
            format!("tipo de destino \"{other}\" não é suportado por esta versão"),
        )),
    }
}

fn sftp_details(catalog: &Catalog, id: &str) -> Result<SftpDetails, EngineError> {
    catalog.sftp_details(id)?.ok_or_else(|| {
        dest_err(
            "destination.sftp_details_missing",
            "os dados de conexão deste destino SFTP não estão no catálogo",
        )
    })
}

fn s3_details(catalog: &Catalog, id: &str) -> Result<S3Details, EngineError> {
    catalog.s3_details(id)?.ok_or_else(|| {
        dest_err(
            "destination.s3_details_missing",
            "os dados de conexão deste destino S3 não estão no catálogo",
        )
    })
}

fn s3_target(s: &S3Details) -> Result<S3Target, EngineError> {
    let mut url = format!("{}/{}", s.endpoint, s.bucket);
    if !s.prefix.is_empty() {
        url.push('/');
        url.push_str(&s.prefix);
    }
    Ok(S3Target::parse(
        &url,
        &s.region,
        Addressing::parse(&s.addressing),
    )?)
}

/// O destino precisa de uma credencial (senha, frase da chave SSH ou
/// segredo da chave de acesso S3)?
pub fn needs_secret(catalog: &Catalog, d: &DestinationRecord) -> Result<bool, EngineError> {
    match d.kind.as_str() {
        KIND_SFTP => Ok(sftp_details(catalog, &d.id)?.auth == "password"),
        KIND_S3 => Ok(true),
        _ => Ok(false),
    }
}

fn sftp_auth(s: &SftpDetails, access: &DestAccess) -> Result<SftpAuth, EngineError> {
    match (s.auth.as_str(), &s.key_path) {
        ("key", Some(path)) => Ok(SftpAuth::Key {
            path: PathBuf::from(path),
            passphrase: access.secret.clone(),
        }),
        ("password", _) => access
            .secret
            .clone()
            .map(SftpAuth::Password)
            .ok_or_else(|| {
                dest_err(
                    "destination.secret_missing",
                    "falta a senha do servidor SFTP deste destino",
                )
            }),
        _ => Err(dest_err(
            "destination.sftp_details_missing",
            "forma de autenticação do destino SFTP desconhecida",
        )),
    }
}

/// Repositório sem criptografia (formatos 1 e 2) não vai para a rede.
/// Chamado ao cadastrar e a cada envio. (Formato 4: copiado desde a Fase
/// 14c, com `packs\` e `index\`.)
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
    (COPY_DIRS.contains(&d) || PACKED_DIRS.contains(&d))
        && Key::new(d).is_ok_and(|k| {
            p.list(&k).is_ok_and(|f| {
                f.iter().all(|e| {
                    d == TEMP_DIR
                        && (e.name.ends_with(panda_storage::folder::TEMP_SUFFIX)
                            || e.name.ends_with(MARKER_SUFFIX)
                            || e.name.ends_with(DEST_MARK_SUFFIX))
                })
            }) && p.list_dirs(&k).is_ok_and(|s| s.is_empty())
        })
}

/// Cabeçalho do repositório em `repo_path`, que precisa estar no catálogo
/// **por esse caminho**.
fn registered_repository(catalog: &Catalog, repo_path: &Path) -> Result<RepoHeader, EngineError> {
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
    Ok(header)
}

/// Cadastra uma pasta como destino do repositório em `repo_path`.
pub fn add_destination(
    catalog: &Catalog,
    repo_path: &Path,
    location: &Path,
) -> Result<DestinationRecord, EngineError> {
    let header = registered_repository(catalog, repo_path)?;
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
        kind: KIND_FOLDER,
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

/// Cadastra uma pasta num servidor SFTP como destino do repositório em
/// `repo_path`. `confirm` recebe a chave que o servidor apresentou e diz se
/// o usuário a confirma (nada de segredo é enviado antes disso). Confere de
/// verdade o que a gravação segura exige no servidor
/// ([`SftpProvider::check_capabilities`]). Registra o caminho real (sem
/// links nas pastas acima). Nada é enviado no cadastro.
pub fn add_sftp_destination(
    catalog: &Catalog,
    repo_path: &Path,
    target: &SftpTarget,
    auth: &SftpAuth,
    confirm: impl FnOnce(&HostKey) -> bool,
) -> Result<DestinationRecord, EngineError> {
    let header = registered_repository(catalog, repo_path)?;
    refuse_unencrypted_on_network(&header, Medium::Network)?;
    let hk = panda_storage::sftp::probe_host_key(target)?;
    if !confirm(&hk) {
        return Err(dest_err(
            "destination.host_key_not_confirmed",
            "a chave do servidor não foi confirmada; nada foi cadastrado",
        ));
    }
    let p = SftpProvider::connect(target.clone(), &hk.fingerprint, auth, TEMP_DIR)?;
    // O servidor enxerga esta máquina (ex.: WSL, pasta compartilhada) e o
    // destino é o repositório, fica dentro dele ou o contém?
    if marker_seen_by(repo_path, &p, true)?.is_some() {
        return Err(dest_err(
            "destination.overlaps_repository",
            "o destino não pode ser o próprio repositório, ficar dentro dele nem contê-lo",
        ));
    }
    match p.check() {
        Ok(()) => match p.head(&key(HEADER_FILE)?)? {
            Some(_) => same_repository(&p, repo_path)?,
            None if copy_root_is_empty(&p)? => {}
            None => {
                return Err(dest_err(
                    "destination.not_empty",
                    "a pasta no servidor não está vazia e não é uma cópia deste repositório; escolha uma pasta vazia",
                ));
            }
        },
        Err(StorageError::RootMissing) => p.create_root()?,
        Err(e) => return Err(e.into()),
    }
    p.check_capabilities()?;
    let real = p.canonical_root()?;
    let canon = SftpTarget::new(
        &target.user,
        &target.host.to_ascii_lowercase(),
        target.port,
        &real,
    )?;
    // A mesma pasta já cadastrada por outro nome (marca deixada no cadastro
    // dela: vale para outro nome do servidor e para link que o servidor
    // não resolve).
    for e in p.list(&key(TEMP_DIR)?)? {
        if let Some(id) = e.name.strip_suffix(DEST_MARK_SUFFIX)
            && catalog.destination(id)?.is_some()
        {
            return Err(dest_err(
                "destination.already_registered",
                format!("esta pasta do servidor já é o destino {id} (por outro nome)"),
            ));
        }
    }
    // A mesma pasta do mesmo servidor (outro usuário, outra grafia).
    for other in catalog.destinations(None)? {
        if other.kind != KIND_SFTP {
            continue;
        }
        let o = sftp_details(catalog, &other.id)?;
        if o.host.eq_ignore_ascii_case(&canon.host)
            && o.port == canon.port
            && o.remote_path == canon.root
        {
            return Err(dest_err(
                "destination.already_registered",
                format!("esta pasta do servidor já é o destino {}", other.id),
            ));
        }
    }
    let (auth_kind, key_path) = match auth {
        SftpAuth::Key { path, .. } => (
            "key",
            Some(
                std::path::absolute(path)
                    .unwrap_or_else(|_| path.clone())
                    .to_str()
                    .ok_or(EngineError::LocationNotUnicode)?
                    .to_owned(),
            ),
        ),
        SftpAuth::Password(_) => ("password", None),
    };
    let d = catalog.add_sftp_destination(
        &NewDestination {
            repository_id: &header.repository_id,
            kind: KIND_SFTP,
            location: &canon.location(),
            medium: Medium::Network.as_str(),
        },
        &SftpDetails {
            host: canon.host.clone(),
            port: canon.port,
            username: canon.user.clone(),
            remote_path: canon.root.clone(),
            host_key_algorithm: hk.algorithm.clone(),
            host_key_fingerprint: hk.fingerprint.clone(),
            host_key_confirmed_at: String::new(),
            auth: auth_kind.to_owned(),
            key_path,
        },
    )?;
    let mark = key(&format!("{TEMP_DIR}/{}{DEST_MARK_SUFFIX}", d.id))?;
    let body = format!(
        "PANDA BACKUP destino v1\n{}\n{}\n",
        d.id, header.repository_id
    );
    if let Err(e) = p.put_new(&mark, body.as_bytes()) {
        // Sem a marca, a mesma pasta poderia ser cadastrada de novo por
        // outro nome: desfaz o cadastro.
        catalog.remove_destination(&d.id)?;
        return Err(e.into());
    }
    catalog.record_audit(
        "destination.added",
        true,
        Some(&format!("{} (sftp, {})", d.id, hk.fingerprint)),
    )?;
    Ok(d)
}

/// Cadastra uma pasta num bucket S3 como destino do repositório em
/// `repo_path`. O bucket precisa existir (criado no serviço). Confere de
/// verdade que o servidor respeita as gravações condicionais
/// ([`S3Provider::check_capabilities`]) e deixa a marca do destino no
/// bucket. Nada é apagado no servidor e nada do repositório é enviado no
/// cadastro.
pub fn add_s3_destination(
    catalog: &Catalog,
    repo_path: &Path,
    target: &S3Target,
    auth: &S3Auth,
) -> Result<DestinationRecord, EngineError> {
    add_s3_destination_with(catalog, repo_path, target, auth, None)
}

/// Como [`add_s3_destination`]. `immutable_days`: destino imutável (Fase
/// 11b): o bucket precisa ter versionamento e Object Lock com retenção
/// padrão de pelo menos esses dias, provados de verdade (objeto de prova
/// bloqueado, versão que não se apaga, trava que se estende), e a pasta da
/// cópia precisa estar vazia (o que já estivesse lá não está provado).
pub fn add_s3_destination_with(
    catalog: &Catalog,
    repo_path: &Path,
    target: &S3Target,
    auth: &S3Auth,
    immutable_days: Option<u32>,
) -> Result<DestinationRecord, EngineError> {
    if let Some(days) = immutable_days
        && !(1..=36500).contains(&days)
    {
        return Err(dest_err(
            "destination.lock_days_invalid",
            "o prazo mínimo da trava vai de 1 a 36500 dias",
        ));
    }
    let header = registered_repository(catalog, repo_path)?;
    refuse_unencrypted_on_network(&header, Medium::Network)?;
    let p = S3Provider::connect(target.clone(), auth.clone(), TEMP_DIR)?;
    match p.check() {
        Ok(()) => {}
        Err(StorageError::RootMissing) => {
            return Err(dest_err(
                "destination.bucket_missing",
                format!(
                    "o bucket \"{}\" não existe nesse servidor; crie-o no serviço antes de cadastrar",
                    target.bucket
                ),
            ));
        }
        Err(e) => return Err(e.into()),
    }
    match p.head(&key(HEADER_FILE)?)? {
        Some(_) => same_repository(&p, repo_path)?,
        None if copy_root_is_empty(&p)? => {}
        None => {
            return Err(dest_err(
                "destination.not_empty",
                "essa pasta do bucket não está vazia e não é uma cópia deste repositório; escolha uma pasta vazia",
            ));
        }
    }
    // Com a reserva: outro computador enviando para a mesma pasta não faz
    // a prova das condições falhar (diagnóstico errado).
    let _lock = p.lock(&key(LOCK_FILE)?)?;
    p.check_capabilities()?;
    let proof = match immutable_days {
        Some(days) => {
            if p.head(&key(HEADER_FILE)?)?.is_some() {
                return Err(dest_err(
                    "destination.lock_needs_empty",
                    "destino imutável precisa de uma pasta vazia do bucket (o que já foi enviado antes não tem a trava provada); escolha outra pasta",
                ));
            }
            Some((days, p.prove_lock(days)?))
        }
        None => None,
    };
    // A mesma pasta já cadastrada por outro nome do servidor (marca deixada
    // no cadastro dela).
    for e in p.list(&key(TEMP_DIR)?)? {
        if let Some(id) = e.name.strip_suffix(DEST_MARK_SUFFIX)
            && catalog.destination(id)?.is_some()
        {
            return Err(dest_err(
                "destination.already_registered",
                format!("esta pasta do bucket já é o destino {id} (por outro nome)"),
            ));
        }
    }
    let endpoint = {
        let scheme = if target.https { "https" } else { "http" };
        match target.port {
            Some(port) => format!("{scheme}://{}:{port}", target.host),
            None => format!("{scheme}://{}", target.host),
        }
    };
    for other in catalog.destinations(None)? {
        if other.kind != KIND_S3 {
            continue;
        }
        let o = s3_details(catalog, &other.id)?;
        if o.endpoint.eq_ignore_ascii_case(&endpoint)
            && o.bucket == target.bucket
            && o.prefix == target.prefix
        {
            return Err(dest_err(
                "destination.already_registered",
                format!("esta pasta do bucket já é o destino {}", other.id),
            ));
        }
    }
    let d = catalog.add_s3_destination(
        &NewDestination {
            repository_id: &header.repository_id,
            kind: KIND_S3,
            location: &target.location(),
            medium: Medium::Network.as_str(),
        },
        &S3Details {
            endpoint,
            bucket: target.bucket.clone(),
            prefix: target.prefix.clone(),
            region: target.region.clone(),
            addressing: target.addressing.as_str().to_owned(),
            access_key_id: auth.access_key.clone(),
        },
    )?;
    let mark = key(&format!("{TEMP_DIR}/{}{DEST_MARK_SUFFIX}", d.id))?;
    let body = format!(
        "PANDA BACKUP destino v1\n{}\n{}\n",
        d.id, header.repository_id
    );
    if let Err(e) = p.put_new(&mark, body.as_bytes()) {
        // Sem a marca, a mesma pasta poderia ser cadastrada de novo por
        // outro nome: desfaz o cadastro.
        catalog.remove_destination(&d.id)?;
        return Err(e.into());
    }
    let mut audit = format!("{} (s3, {})", d.id, target.location());
    if let Some((days, proof)) = proof {
        let lock = DestinationLock {
            min_days: days,
            mode: proof.mode.clone(),
            credential_can_delete: proof.credential_can_delete,
            // Relógio do servidor (o das versões), não o deste computador.
            proven_at: rfc3339(proof.written_at),
            renewed_until: None,
        };
        if let Err(e) = catalog.set_destination_lock(&d.id, &lock) {
            catalog.remove_destination(&d.id)?;
            return Err(e.into());
        }
        audit.push_str(&format!(
            ", imutável: {} mínimo {days} dia(s){}",
            proof.mode,
            if proof.credential_can_delete {
                ", credencial pode criar marca de exclusão"
            } else {
                ""
            }
        ));
    }
    catalog.record_audit("destination.added", true, Some(&audit))?;
    Ok(d)
}

/// Resultado de [`trust_server_key`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustOutcome {
    pub destination_id: String,
    /// Impressão digital confirmada antes.
    pub previous: String,
    /// A que o servidor apresenta agora.
    pub current: String,
    pub changed: bool,
}

/// O servidor de um destino SFTP trocou de chave (reinstalação, servidor
/// novo)? Lê a chave atual e, se for diferente, só passa a confiar nela se
/// `confirm(anterior, atual)` disser sim.
pub fn trust_server_key(
    catalog: &Catalog,
    destination_id: &str,
    confirm: impl FnOnce(&str, &HostKey) -> bool,
) -> Result<TrustOutcome, EngineError> {
    let (d, _) = load(catalog, destination_id)?;
    if d.kind != KIND_SFTP {
        return Err(dest_err(
            "destination.not_sftp",
            "só destinos SFTP têm chave de servidor",
        ));
    }
    let s = sftp_details(catalog, &d.id)?;
    let target = SftpTarget::new(&s.username, &s.host, s.port, &s.remote_path)?;
    let hk = panda_storage::sftp::probe_host_key(&target)?;
    let mut out = TrustOutcome {
        destination_id: d.id.clone(),
        previous: s.host_key_fingerprint.clone(),
        current: hk.fingerprint.clone(),
        changed: false,
    };
    if hk.fingerprint == s.host_key_fingerprint {
        return Ok(out);
    }
    if !confirm(&s.host_key_fingerprint, &hk) {
        return Err(dest_err(
            "destination.host_key_not_confirmed",
            "a nova chave do servidor não foi confirmada; nada mudou",
        ));
    }
    catalog.trust_host_key(&d.id, &hk.algorithm, &hk.fingerprint)?;
    catalog.record_audit(
        "destination.host_key_trusted",
        true,
        Some(&format!(
            "{}: {} -> {}",
            d.id, s.host_key_fingerprint, hk.fingerprint
        )),
    )?;
    out.changed = true;
    Ok(out)
}

/// Remove só o cadastro; a cópia no destino continua lá.
/// Conecta ao destino e confere que ele responde (pasta existe; servidor
/// aceita a chave e a credencial). Nada é gravado.
pub fn check_access(
    catalog: &Catalog,
    destination_id: &str,
    access: &DestAccess,
) -> Result<(), EngineError> {
    let (d, _) = load(catalog, destination_id)?;
    let dest = open_dest(catalog, &d, access)?;
    dest.p().check()?;
    Ok(())
}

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
    /// Snapshots removidos daqui pela retenção (Fase 10) que continuam na
    /// cópia: as cópias não são podadas.
    pub snapshots_removed_here: Vec<String>,
    pub temps_cleaned: u32,
    /// Itens no repositório local que não são dele (não enviados).
    pub foreign_local: Vec<String>,
    /// Destino imutável: versões cuja trava foi estendida neste envio.
    pub locks_extended: u64,
    /// Destino imutável: até quando, no mínimo, todos os arquivos da cópia
    /// estão travados.
    pub lock_until: Option<String>,
    pub problems: Vec<SendProblem>,
}

/// Envio interrompido (destino caiu, ocupado, outro repositório...).
#[derive(Debug)]
pub struct SendFailure {
    pub error: EngineError,
    /// O que chegou a ser feito antes da interrupção.
    pub report: Box<SendReport>,
}

/// Opções do envio: credencial do destino (SFTP) e falhas injetadas nos
/// testes.
#[derive(Debug, Default, Clone)]
pub struct SendOptions {
    pub access: DestAccess,
    #[cfg(feature = "fault-injection")]
    pub fault: Option<panda_storage::PutFault>,
    /// Testes: chamado com a pasta do repositório depois de listar os
    /// commits e antes de listar o resto (ex.: uma coleta de lixo nesse
    /// intervalo).
    #[cfg(feature = "fault-injection")]
    pub after_commits_listed: Option<fn(&Path)>,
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
        snapshots_removed_here: Vec::new(),
        temps_cleaned: 0,
        foreign_local: Vec::new(),
        locks_extended: 0,
        lock_until: None,
        problems: Vec::new(),
    };
    let outcome = run_send(catalog, destination_id, opts, &mut report);
    if let Err(e) = &outcome
        && matches!(
            e.code(),
            "destination.not_immutable" | "destination.lock_not_renewed"
        )
    {
        // Algum arquivo da cópia pode estar sem trava (ou com trava curta):
        // a data garantida fica desconhecida e o próximo envio estende tudo.
        if let Err(x) = forget_lock_date(catalog, destination_id) {
            tracing::warn!(
                codigo = x.code(),
                "a data garantida da trava não pôde ser apagada"
            );
        }
    }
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
    if opts.access.as_of.is_some() {
        return Err(dest_err(
            "destination.as_of_read_only",
            "a cópia vista numa data é só leitura; nada foi enviado",
        ));
    }
    let dest = open_dest(catalog, &d, &opts.access)?;
    let p = dest.p();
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
            same_repository(p, &repo_path)?;
            // O destino é o próprio repositório por outro nome? (Enviar
            // "para ele mesmo" diria "cópia completa" sem haver cópia.)
            if marker_seen_by(&repo_path, p, false)?.is_some() {
                return Err(dest_err(
                    "destination.is_the_repository",
                    "o destino é a própria pasta do repositório (com outro nome de caminho); não há cópia. Remova este destino",
                ));
            }
        }
        None if copy_root_is_empty(p)? => {}
        None => {
            return Err(dest_err(
                "destination.not_empty",
                "a pasta do destino não está vazia e não é uma cópia deste repositório; nada foi enviado",
            ));
        }
    }
    // Destino imutável: os arquivos deste envio vêm com a trava padrão
    // (≥ agora + N − folga). A data garantida desce ANTES de qualquer
    // gravação: um envio que cai no meio não deixa o catálogo prometendo
    // mais trava do que esses arquivos têm.
    let lock_before = match &dest {
        Dest::S3(_) => catalog.destination_lock(&d.id)?,
        _ => None,
    };
    if let Some(l) = &lock_before {
        let floor = time::OffsetDateTime::now_utc() + time::Duration::days(i64::from(l.min_days))
            - time::Duration::hours(1);
        if l.renewed_until
            .as_deref()
            .and_then(parse_rfc3339)
            .is_some_and(|t| t > floor)
        {
            catalog.set_lock_renewed_until(&d.id, &rfc3339(floor))?;
        }
    }
    report.temps_cleaned = p.clean_temp()?;
    // O servidor pode ter mudado desde o cadastro.
    match &dest {
        Dest::Sftp(s) => s.check_capabilities()?,
        Dest::S3(s) => s.check_capabilities()?,
        Dest::Folder(_) => {}
    }
    #[cfg(feature = "fault-injection")]
    let inv = inventory::inventory_observed(&repo_path, || {
        if let Some(hook) = opts.after_commits_listed {
            hook(&repo_path);
        }
    })?;
    #[cfg(not(feature = "fault-injection"))]
    let inv = inventory::inventory(&repo_path)?;
    report.foreign_local.clone_from(&inv.foreign);
    // Item estranho dentro das pastas de dados: o repositório não o grava,
    // mas, se um arquivo dele foi renomeado (ex.: maiúsculas), um commit
    // pode depender dele. Sem enviá-lo, os commits ficam retidos.
    for f in &inv.foreign {
        if ["objects/", "packs/", "index/", "manifests/", "commits/"]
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
    let remote = remote_files(p)?;

    // 1. Cabeçalho e estrutura.
    let header_file = inv
        .header
        .clone()
        .ok_or_else(|| dest_err("destination.local_unreadable", "repositório sem cabeçalho"))?;
    let problems_before = report.problems.len();
    send_file(p, &header, &header_file, &remote, report)?;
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
    for dir in copy_dirs(&header) {
        p.ensure_dir(&key(dir)?)?;
    }
    // 2. Chaves.
    // Progresso real (Fase 12a): arquivos conferidos ou enviados de todos
    // os que a cópia precisa ter.
    let send_total = (usize::from(inv.header.is_some())
        + inv.keys.len()
        + inv.objects.len()
        + inv.packs.len()
        + inv.index.len()
        + inv.manifests.len()
        + inv.commits.len()) as u64;
    let tick = |r: &SendReport, finished: bool| {
        let done = r.files_sent + r.files_already_there + u64::from(r.keys_replaced);
        if finished {
            panda_repository::progress::finish(
                panda_repository::progress::Stage::Send,
                done,
                Some(send_total),
                r.bytes_sent,
                None,
            );
        } else {
            panda_repository::progress::report(
                panda_repository::progress::Stage::Send,
                done,
                Some(send_total),
                r.bytes_sent,
                None,
            );
        }
    };
    let keys_before = report.keys_replaced;
    for f in &inv.keys {
        if f.class.is_mutable() {
            send_mutable(p, &header, f, report)?;
        } else {
            send_file(p, &header, f, &remote, report)?;
        }
    }
    if report.keys_replaced > keys_before {
        // Na hora: a linha do tempo da cópia separa as trocas de chave
        // feitas aqui das feitas por outro programa.
        catalog.record_audit(
            KEYS_SENT,
            true,
            Some(&format!(
                "{}: {} fatia(s) de chave substituída(s) na cópia",
                d.id,
                report.keys_replaced - keys_before
            )),
        )?;
    }
    // 3. Objetos (formato 4: pacotes e depois o índice deles) e manifests.
    for f in inv
        .objects
        .iter()
        .chain(&inv.packs)
        .chain(&inv.index)
        .chain(&inv.manifests)
    {
        send_file(p, &header, f, &remote, report)?;
        tick(report, false);
    }
    // 4. Commits: só se nada antes deu problema (um commit na cópia sem um
    // arquivo de que ele depende seria um snapshot falso).
    if report.problems.is_empty() {
        for f in &inv.commits {
            let before = report.files_sent;
            send_file(p, &header, f, &remote, report)?;
            report.commits_sent += report.files_sent - before;
        }
    }
    tick(report, true);
    // Destino imutável: a trava de tudo o que está na cópia (inclusive os
    // blocos antigos, usados pelos snapshots novos) não pode vencer. A data
    // de antes do envio + a menor trava relida neste envio = a real.
    if let (Dest::S3(s3), Some(lock)) = (&dest, lock_before) {
        keep_lock(catalog, &d.id, s3, &lock, report).map_err(|e| {
            dest_err(
                "destination.lock_not_renewed",
                format!(
                    "os arquivos foram enviados, mas a trava da cópia NÃO pôde ser estendida ({e}); sem extensão, os blocos antigos perdem a proteção no prazo. Confira a permissão s3:PutObjectRetention e envie de novo"
                ),
            )
        })?;
    }
    let removed = removed_here(catalog, &d.repository_id)?;
    finish_counts(p, &inv, &removed, report)
}

/// Mantém a trava da cópia de um destino imutável: se a menor data de
/// retenção garantida (gravada no catálogo e vista nos objetos deste envio)
/// ficou a menos de metade do prazo mínimo, estende a trava de todas as
/// versões até agora + 1,5 × o prazo. Assim, enquanto houver envios, nada
/// na cópia fica com menos de metade do prazo de proteção.
fn keep_lock(
    catalog: &Catalog,
    id: &str,
    s3: &S3Provider,
    lock: &DestinationLock,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    let now = time::OffsetDateTime::now_utc();
    let days = i64::from(lock.min_days);
    let half = time::Duration::hours(days * 12);
    let stored = lock.renewed_until.as_deref().and_then(parse_rfc3339);
    let floor = match (stored, s3.lock_floor()) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, _) => None,
    };
    if let Some(f) = floor
        && f >= now + half
    {
        // Sempre: o envio rebaixou a data antes de gravar.
        catalog.set_lock_renewed_until(id, &rfc3339(f))?;
        report.lock_until = Some(rfc3339(f));
        return Ok(());
    }
    let target = now + time::Duration::days(days) + half;
    let mut extended = 0;
    let mut failed: Vec<(String, StorageError)> = Vec::new();
    for v in s3.list_versions()? {
        if v.delete_marker || !is_copy_file(&v.name) {
            continue;
        }
        match s3.ensure_retention(&v.name, &v.version_id, &lock.mode, target) {
            Ok(true) => extended += 1,
            Ok(false) => {}
            // Servidor fora do ar: nada mais adianta agora.
            Err(e @ (StorageError::Unavailable(_) | StorageError::Busy)) => return Err(e.into()),
            Err(e) => failed.push((v.name, e)),
        }
    }
    report.locks_extended = extended;
    if let Some((name, e)) = failed.first() {
        catalog.record_audit(
            "destination.lock_extended",
            false,
            Some(&format!(
                "{id}: {extended} versão(ões) estendida(s), {} falharam (primeira: {name}: {e})",
                failed.len()
            )),
        )?;
        return Err(dest_err(
            "destination.lock_not_renewed",
            format!(
                "{} versão(ões) da cópia não tiveram a trava estendida (primeira: {name}: {e})",
                failed.len()
            ),
        ));
    }
    catalog.set_lock_renewed_until(id, &rfc3339(target))?;
    report.lock_until = Some(rfc3339(target));
    catalog.record_audit(
        "destination.lock_extended",
        true,
        Some(&format!(
            "{id}: trava de {extended} versão(ões) estendida até {}",
            rfc3339(target)
        )),
    )?;
    Ok(())
}

/// Auditoria: fatias de chave enviadas a um destino (ver [`copy_history`]).
const KEYS_SENT: &str = "destination.keys_sent";

/// Arquivo de que a restauração depende (cabeçalho, chaves, dados).
fn is_copy_file(name: &str) -> bool {
    name == HEADER_FILE
        || [
            "keys/",
            "objects/",
            "packs/",
            "index/",
            "manifests/",
            "commits/",
            "journal/",
        ]
        .iter()
        .any(|d| name.starts_with(d))
}

/// Um minuto da linha do tempo da cópia remota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMinute {
    /// `AAAA-MM-DDTHH:MMZ` (UTC).
    pub minute: String,
    /// Arquivos que apareceram (primeira versão).
    pub created: u64,
    /// Arquivos gravados por cima (versão nova de um que já existia).
    pub replaced: u64,
    /// Arquivos "apagados" (marca de exclusão; as versões continuam).
    pub deleted: u64,
    /// Fatias de chave substituídas (troca de senha: esperado).
    pub keys_changed: u64,
}

/// Linha do tempo de uma cópia S3 versionada (Fase 11b).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyHistory {
    pub destination_id: String,
    pub location: String,
    /// Versões e marcas listadas.
    pub versions: u64,
    pub minutes: Vec<HistoryMinute>,
    /// Primeira vez que um arquivo da cópia foi gravado por cima ou
    /// apagado (o app só cria arquivos novos; só as chaves mudam).
    pub first_change: Option<String>,
    /// Data para `--em`: um segundo antes da primeira alteração.
    pub suggested_as_of: Option<String>,
}

/// Linha do tempo da cópia remota: o que apareceu, foi gravado por cima ou
/// "apagado", minuto a minuto, pelas versões guardadas no bucket. O app só
/// cria arquivos novos (e troca fatias de chave): gravação por cima e
/// exclusão vêm de fora, e a data sugerida lê a cópia de antes delas.
pub fn copy_history(
    catalog: &Catalog,
    destination_id: &str,
    access: &DestAccess,
) -> Result<CopyHistory, EngineError> {
    let (d, _) = load(catalog, destination_id)?;
    let dest = open_dest(
        catalog,
        &d,
        &DestAccess {
            as_of: None,
            ..access.clone()
        },
    )?;
    let Dest::S3(s3) = &dest else {
        return Err(dest_err(
            "destination.history_unsupported",
            "a linha do tempo da cópia só existe em destino S3 (com versões)",
        ));
    };
    s3.check()?;
    let versions = s3.list_versions()?;
    // Versões de antes da prova do cadastro (pasta reaproveitada; mesma
    // régua: o relógio do servidor) não são da cópia.
    let since = catalog
        .destination_lock(&d.id)?
        .and_then(|l| parse_rfc3339(&l.proven_at));
    // Trocas de chave feitas por este computador (auditoria gravada logo
    // depois de enviá-las). Sem o catálogo, toda troca parece de fora.
    let prefix = format!("{}:", d.id);
    let ours: Vec<time::OffsetDateTime> = catalog
        .audit_events_of_kind(KEYS_SENT)?
        .into_iter()
        .filter(|e| e.detail.as_deref().is_some_and(|x| x.starts_with(&prefix)))
        .filter_map(|e| parse_rfc3339(&e.occurred_at))
        .collect();
    let by_us = |t: time::OffsetDateTime| {
        ours.iter()
            .any(|a| *a >= t - time::Duration::minutes(15) && *a <= t + time::Duration::minutes(30))
    };
    let mut by_name: HashMap<&str, Vec<&panda_storage::VersionEntry>> = HashMap::new();
    for v in &versions {
        if v.name.starts_with("tmp/") || v.name == LOCK_FILE {
            continue;
        }
        if since.is_some_and(|s| v.last_modified < s) {
            continue;
        }
        by_name.entry(v.name.as_str()).or_default().push(v);
    }
    let mut minutes: std::collections::BTreeMap<String, HistoryMinute> =
        std::collections::BTreeMap::new();
    let mut first_change: Option<time::OffsetDateTime> = None;
    for (name, mut vs) in by_name {
        // Mais antiga primeiro; na mesma data, a atual por último.
        vs.sort_by_key(|v| (v.last_modified, v.is_latest));
        for (i, v) in vs.iter().enumerate() {
            let t = v.last_modified.to_offset(time::UtcOffset::UTC);
            let minute = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}Z",
                t.year(),
                u8::from(t.month()),
                t.day(),
                t.hour(),
                t.minute()
            );
            let m = minutes
                .entry(minute.clone())
                .or_insert_with(|| HistoryMinute {
                    minute,
                    created: 0,
                    replaced: 0,
                    deleted: 0,
                    keys_changed: 0,
                });
            let change = if v.delete_marker {
                m.deleted += 1;
                true
            } else if i == 0 || vs[i - 1].delete_marker {
                m.created += 1;
                false
            } else if name.starts_with("keys/") && by_us(v.last_modified) {
                m.keys_changed += 1;
                false
            } else {
                m.replaced += 1;
                true
            };
            if change {
                first_change = Some(first_change.map_or(t, |f| f.min(t)));
            }
        }
    }
    Ok(CopyHistory {
        destination_id: d.id.clone(),
        location: d.location.clone(),
        versions: versions.len() as u64,
        minutes: minutes.into_values().collect(),
        first_change: first_change.map(rfc3339),
        suggested_as_of: first_change.map(|t| rfc3339(t - time::Duration::seconds(1))),
    })
}

fn forget_lock_date(catalog: &Catalog, id: &str) -> Result<(), EngineError> {
    if let Some(mut l) = catalog.destination_lock(id)? {
        l.renewed_until = None;
        catalog.set_destination_lock(id, &l)?;
    }
    Ok(())
}

/// Snapshots que a retenção já removeu deste repositório.
fn removed_here(catalog: &Catalog, repository_id: &str) -> Result<HashSet<String>, EngineError> {
    Ok(catalog
        .removals(repository_id)?
        .into_iter()
        .filter(|r| r.removed_at.is_some())
        .map(|r| r.snapshot_id)
        .collect())
}

fn finish_counts(
    p: &dyn StorageProvider,
    inv: &Inventory,
    removed: &HashSet<String>,
    report: &mut SendReport,
) -> Result<(), EngineError> {
    let local: HashSet<&str> = inv.commits.iter().map(|f| file_name(&f.rel)).collect();
    let on_copy = p.list(&key("commits")?)?;
    report.snapshots_on_copy = on_copy.len() as u64;
    for e in on_copy.iter().filter(|e| !local.contains(e.name.as_str())) {
        if removed.contains(&e.name) {
            report.snapshots_removed_here.push(e.name.clone());
        } else {
            report.snapshots_only_on_copy.push(e.name.clone());
        }
    }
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
    for dir in ["manifests", "commits", "keys", "index"] {
        add(dir, p.list(&key(dir)?)?);
    }
    for top in ["objects", "packs"] {
        for sub in p.list_dirs(&key(top)?)? {
            if let Ok(k) = Key::new(&format!("{top}/{sub}")) {
                let entries = p.list(&k)?;
                add(&format!("{top}/{sub}"), entries);
            }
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
            // Destino imutável que voltou um arquivo sem trava: o bucket
            // mudou; nada mais é enviado.
            | StorageError::NotLocked(_)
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
        // Vazio (nenhum arquivo do repositório tem 0 bytes): no S3, isolado
        // por um envio que reprovou a releitura; o destino decide (o S3 o
        // substitui; pasta e SFTP acusam conflito).
        Some(0) => {}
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
    /// Removidos daqui pela retenção e mantidos na cópia.
    pub snapshots_removed_here: Vec<String>,
    pub snapshots_on_copy: u64,
    /// Verificação completa (abrindo a cópia com a chave), se pedida.
    pub full: Option<VerifyReport>,
    /// Cópia SFTP na verificação completa: o download feito antes.
    pub downloaded: Option<DownloadReport>,
}

impl CopyCheck {
    /// A cópia está íntegra (pode faltar o que ainda não foi enviado).
    pub fn is_ok(&self) -> bool {
        self.size_mismatch.is_empty()
            && self.corrupt.is_empty()
            && self.full.as_ref().is_none_or(VerifyReport::is_ok)
            && self.downloaded.as_ref().is_none_or(|d| d.complete)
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
    verify_copy_with(catalog, destination_id, &DestAccess::default(), full, None)
}

/// Como [`verify_copy`], com a credencial do destino. Cópia SFTP com
/// verificação completa: é baixada antes para `download_to` (ver
/// [`download_copy`]), que fica lá.
pub fn verify_copy_with(
    catalog: &Catalog,
    destination_id: &str,
    access: &DestAccess,
    full: Option<&Credentials>,
    download_to: Option<&Path>,
) -> Result<CopyCheck, EngineError> {
    let (d, repo_path) = load(catalog, destination_id)?;
    if full.is_some() && is_remote(&d.kind) && download_to.is_none() {
        return Err(download_required());
    }
    let dest = open_dest(catalog, &d, access)?;
    let p = dest.p();
    p.check()?;
    let check = {
        let _lock = p.lock(&key(LOCK_FILE)?)?;
        same_repository(p, &repo_path)?;
        if marker_seen_by(&repo_path, p, false)?.is_some() {
            return Err(dest_err(
                "destination.is_the_repository",
                "o destino é a própria pasta do repositório (com outro nome de caminho); não há cópia",
            ));
        }
        let header = Repository::probe(&repo_path)?;
        let inv = inventory::inventory(&repo_path)?;
        let remote = remote_files(p)?;
        let mut check = CopyCheck {
            destination_id: d.id.clone(),
            location: d.location.clone(),
            not_yet_sent: Vec::new(),
            size_mismatch: Vec::new(),
            corrupt: Vec::new(),
            keys_outdated: Vec::new(),
            snapshots_only_on_copy: Vec::new(),
            snapshots_removed_here: Vec::new(),
            snapshots_on_copy: 0,
            full: None,
            downloaded: None,
        };
        let all = inv
            .header
            .iter()
            .chain(&inv.keys)
            .chain(&inv.objects)
            .chain(&inv.packs)
            .chain(&inv.index)
            .chain(&inv.manifests)
            .chain(&inv.commits);
        let check_total = (usize::from(inv.header.is_some())
            + inv.keys.len()
            + inv.objects.len()
            + inv.packs.len()
            + inv.index.len()
            + inv.manifests.len()
            + inv.commits.len()) as u64;
        for (i, f) in all.enumerate() {
            panda_repository::progress::report(
                panda_repository::progress::Stage::CopyCheck,
                i as u64,
                Some(check_total),
                0,
                None,
            );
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
                // Com a chave, a verificação completa de uma pasta relê e
                // decifra tudo o que os snapshots usam na própria cópia: não
                // lê duas vezes. No SFTP quem é decifrada é a pasta baixada
                // (que pode vir de um download anterior): o servidor é
                // relido e conferido aqui de qualquer forma.
                Some(_) if full.is_some() && !is_remote(&d.kind) => {}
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
        panda_repository::progress::finish(
            panda_repository::progress::Stage::CopyCheck,
            check_total,
            Some(check_total),
            0,
            None,
        );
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
            snapshots_removed_here: Vec::new(),
            temps_cleaned: 0,
            foreign_local: Vec::new(),
            locks_extended: 0,
            lock_until: None,
            problems: Vec::new(),
        };
        finish_counts(
            p,
            &inv,
            &removed_here(catalog, &d.repository_id)?,
            &mut counts,
        )?;
        check.snapshots_on_copy = counts.snapshots_on_copy;
        check.snapshots_only_on_copy = counts.snapshots_only_on_copy;
        check.snapshots_removed_here = counts.snapshots_removed_here;
        check
    };
    let mut check = check;
    drop(dest);
    if let Some(creds) = full {
        let repo = if is_remote(&d.kind) {
            // Baixada antes; uma cópia que não veio inteira não é aberta
            // (o relatório mostra o que faltou).
            let dir = download_to.ok_or_else(download_required)?;
            let dl = download_copy(catalog, &d.id, access, dir)?;
            check.corrupt.extend(
                dl.problems
                    .iter()
                    .filter(|p| p.code == "destination.copy_corrupt")
                    .map(|p| p.file.clone()),
            );
            let complete = dl.complete;
            check.downloaded = Some(dl);
            if complete {
                Some(open_copy_path(catalog, &d.repository_id, dir, creds)?)
            } else {
                None
            }
        } else {
            Some(open_copy_at(catalog, &d, creds)?)
        };
        if let Some(repo) = repo {
            check.full = Some(repo.verify(VerifyLevel::Full)?);
        }
    }
    let ok = check.is_ok();
    catalog.record_audit(
        "destination.verified",
        ok,
        Some(&format!(
            "{}: {} faltando, {} com tamanho diferente, {} corrompidos, completa={}{}",
            d.id,
            check.not_yet_sent.len(),
            check.size_mismatch.len(),
            check.corrupt.len(),
            full.is_some(),
            access
                .as_of
                .map(|t| format!(", cópia como era em {}", rfc3339(t)))
                .unwrap_or_default()
        )),
    )?;
    Ok(check)
}

/// O que um download da cópia fez.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadReport {
    pub destination_id: String,
    pub source: String,
    /// Pasta local que recebeu a cópia.
    pub target: String,
    pub files_downloaded: u64,
    pub bytes_downloaded: u64,
    /// Já estavam na pasta local (download retomado).
    pub files_already_there: u64,
    /// Snapshots com commit na pasta local ao fim.
    pub snapshots: u64,
    /// Snapshots da pasta baixada a que falta algum arquivo de que
    /// dependem (sumiu ou nunca chegou ao servidor). Só se sabe abrindo
    /// com a senha: preenchido ao restaurar ou conferir a cópia baixada.
    pub incomplete_snapshots: Vec<String>,
    pub problems: Vec<SendProblem>,
    /// Tudo baixado e conferido, commits incluídos.
    pub complete: bool,
}

/// Baixa a cópia de um destino para uma pasta local `target_dir` (vazia,
/// inexistente ou com um download anterior da mesma cópia, que é
/// retomado). É o envio ao contrário, com as mesmas regras: cada arquivo é
/// conferido sem chave (estrutura e BLAKE3) antes de ser gravado; gravação
/// com temporário, flush, releitura e nome final sem sobrescrever; commits
/// por último e só se nada antes deu problema. Não precisa do repositório
/// original (serve justamente quando ele se perdeu): a cópia é reconhecida
/// pelo identificador do repositório registrado no destino.
///
/// A pasta baixada é um repositório completo. Aberta como repositório (sem
/// `--copia`), ela passa a ser o repositório principal no catálogo.
pub fn download_copy(
    catalog: &Catalog,
    destination_id: &str,
    access: &DestAccess,
    target_dir: &Path,
) -> Result<DownloadReport, EngineError> {
    let (d, repo_path) = load(catalog, destination_id)?;
    let (abs, text) = absolute_text(target_dir)?;
    let overlap = |what: &str| {
        dest_err(
            "destination.download_overlaps",
            format!("a pasta do download não pode ser {what}, ficar dentro dele nem contê-lo"),
        )
    };
    let target_cmp = comparable(&abs);
    let repo_cmp = comparable(&repo_path);
    if inside(&target_cmp, &repo_cmp) || inside(&repo_cmp, &target_cmp) {
        return Err(overlap("o repositório original"));
    }
    if d.kind == KIND_FOLDER {
        let copy_cmp = comparable(Path::new(&d.location));
        if inside(&target_cmp, &copy_cmp) || inside(&copy_cmp, &target_cmp) {
            return Err(overlap("a própria cópia"));
        }
    }
    let dest = open_dest(catalog, &d, access)?;
    let mut rep = fetch_copy(
        catalog,
        dest.p(),
        CopySource {
            expected_id: Some(&d.repository_id),
            location: &d.location,
            originals: std::slice::from_ref(&repo_path),
        },
        &abs,
        text,
    )?;
    rep.destination_id = d.id.clone();
    catalog.record_audit(
        "destination.downloaded",
        rep.complete,
        Some(&format!(
            "{}: {} baixados, {} já existiam, {} problemas, {} snapshots",
            d.id,
            rep.files_downloaded,
            rep.files_already_there,
            rep.problems.len(),
            rep.snapshots
        )),
    )?;
    Ok(rep)
}

/// Cópia num servidor, sem cadastro neste computador (computador novo,
/// R135). A chave do servidor SFTP precisa ter sido confirmada antes
/// (impressão digital conferida com o administrador).
pub enum RemoteCopy {
    Sftp {
        target: SftpTarget,
        host_key: String,
        auth: SftpAuth,
    },
    S3 {
        target: S3Target,
        auth: S3Auth,
        /// Como a cópia era nesta data (bucket com versões).
        as_of: Option<time::OffsetDateTime>,
    },
}

impl RemoteCopy {
    pub fn location(&self) -> String {
        match self {
            Self::Sftp { target, .. } => target.location(),
            Self::S3 { target, .. } => target.location(),
        }
    }
}

/// Sem segredos: só o tipo e o endereço.
impl std::fmt::Debug for RemoteCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sftp { .. } => write!(f, "RemoteCopy::Sftp({})", self.location()),
            Self::S3 { as_of, .. } => {
                write!(f, "RemoteCopy::S3({}, {as_of:?})", self.location())
            }
        }
    }
}

/// Baixa uma cópia que está num servidor SFTP ou S3 sem que ela esteja
/// cadastrada (o catálogo ficou no computador perdido). Mesmas regras de
/// [`download_copy`] (cada arquivo conferido antes de gravar, commits por
/// último, download retomável), mais: só cópia de repositório cifrado, e a
/// pasta local não pode ser nem conter um repositório registrado. Não
/// cadastra nada; depois, a pasta baixada é aberta como repositório.
pub fn recover_copy(
    catalog: &Catalog,
    copy: &RemoteCopy,
    target_dir: &Path,
) -> Result<DownloadReport, EngineError> {
    let (abs, text) = absolute_text(target_dir)?;
    let originals: Vec<PathBuf> = catalog
        .repositories()?
        .into_iter()
        .map(|r| PathBuf::from(r.location))
        .collect();
    let target_cmp = comparable(&abs);
    for o in &originals {
        let o = comparable(o);
        if inside(&target_cmp, &o) || inside(&o, &target_cmp) {
            return Err(dest_err(
                "destination.download_overlaps",
                "a pasta do download não pode ser um repositório registrado, ficar dentro dele nem contê-lo",
            ));
        }
    }
    let dest = match copy {
        RemoteCopy::Sftp {
            target,
            host_key,
            auth,
        } => Dest::Sftp(Box::new(SftpProvider::connect(
            target.clone(),
            host_key,
            auth,
            TEMP_DIR,
        )?)),
        RemoteCopy::S3 {
            target,
            auth,
            as_of,
        } => {
            let p = S3Provider::connect(target.clone(), auth.clone(), TEMP_DIR)?;
            if let Some(t) = as_of {
                p.view_as_of(*t)?;
            }
            Dest::S3(Box::new(p))
        }
    };
    let location = copy.location();
    let rep = fetch_copy(
        catalog,
        dest.p(),
        CopySource {
            expected_id: None,
            location: &location,
            originals: &originals,
        },
        &abs,
        text,
    )?;
    catalog.record_audit(
        "copy.recovered",
        rep.complete,
        Some(&format!(
            "{location}: {} baixados, {} já existiam, {} problemas, {} snapshots",
            rep.files_downloaded,
            rep.files_already_there,
            rep.problems.len(),
            rep.snapshots
        )),
    )?;
    Ok(rep)
}

/// De onde vem a cópia baixada.
struct CopySource<'a> {
    /// Repositório esperado (destino cadastrado); `None` = recuperação sem
    /// cadastro, que só aceita cópia cifrada.
    expected_id: Option<&'a str>,
    location: &'a str,
    /// Repositórios locais que a pasta do download não pode ser.
    originals: &'a [PathBuf],
}

/// Parte comum do download: confere e baixa a cópia de `p` para `abs`.
fn fetch_copy(
    catalog: &Catalog,
    p: &dyn StorageProvider,
    src: CopySource<'_>,
    abs: &Path,
    text: String,
) -> Result<DownloadReport, EngineError> {
    let overlap = |what: &str| {
        dest_err(
            "destination.download_overlaps",
            format!("a pasta do download não pode ser {what}, ficar dentro dele nem contê-lo"),
        )
    };
    p.check()?;
    let _lock = p.lock(&key(LOCK_FILE)?)?;
    let header_bytes = match p.get(&key(HEADER_FILE)?, FileClass::Header.limit()) {
        Ok(b) => b,
        Err(StorageError::NotFound(_)) => {
            return Err(dest_err(
                "destination.copy_empty",
                "a cópia ainda não tem nada (nenhum envio terminou o cabeçalho)",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let header = Repository::header_from_bytes(&header_bytes)?;
    match src.expected_id {
        Some(id) if header.repository_id != id => {
            return Err(dest_err(
                "destination.other_repository",
                "o destino tem a cópia de OUTRO repositório; nada foi baixado",
            ));
        }
        // Sem cadastro (R135): cópia em servidor só existe cifrada. Uma
        // sem criptografia abriria sem senha, com o conteúdo que o
        // servidor quisesse.
        None if !header.is_encrypted() => {
            return Err(dest_err(
                "destination.copy_unencrypted",
                "a cópia no servidor não é de um repositório cifrado; nada foi baixado",
            ));
        }
        _ => {}
    }
    refuse_downgrade(catalog, src.location, &header)?;
    let t = FolderProvider::new(abs, TEMP_DIR)?;
    match t.check() {
        Ok(()) => match t.head(&key(HEADER_FILE)?)? {
            Some(_) => {
                if t.get(&key(HEADER_FILE)?, FileClass::Header.limit())? != header_bytes {
                    return Err(dest_err(
                        "destination.download_other",
                        "a pasta local já tem OUTRO repositório; escolha uma pasta vazia",
                    ));
                }
            }
            None if copy_root_is_empty(&t)? => {}
            None => {
                return Err(dest_err(
                    "destination.not_empty",
                    "a pasta local não está vazia e não é um download desta cópia; escolha uma pasta vazia",
                ));
            }
        },
        Err(StorageError::RootMissing) => {
            t.create_root()?;
            if t.medium() != Medium::Network
                && let Err(e) = panda_fs_windows::acl::restrict_to_current_user(abs)
            {
                tracing::info!(error = %e, "permissão restrita não aplicada na pasta do download");
            }
        }
        Err(e) => return Err(e.into()),
    }
    t.ensure_dir(&key(TEMP_DIR)?)?;
    // A pasta local é a própria cópia, ou o repositório, por outro nome?
    if marker_seen_by(abs, p, false)?.is_some() {
        return Err(overlap("a própria cópia"));
    }
    if marker_visible(abs, src.originals)?.is_some() {
        return Err(overlap("o repositório original"));
    }
    let mut rep = DownloadReport {
        destination_id: String::new(),
        source: src.location.to_owned(),
        target: text,
        files_downloaded: 0,
        bytes_downloaded: 0,
        files_already_there: 0,
        snapshots: 0,
        incomplete_snapshots: Vec::new(),
        problems: Vec::new(),
        complete: false,
    };
    t.clean_temp()?;
    let remote = remote_files(p)?;
    let local = remote_files(&t)?;
    let mut keys = Vec::new();
    let mut data = Vec::new();
    let mut later = Vec::new();
    let mut commits = Vec::new();
    let mut names: Vec<(&String, &u64)> = remote.iter().collect();
    names.sort();
    for (rel, &size) in names {
        match inventory::classify(rel) {
            Some(FileClass::Header) => {}
            Some(FileClass::Commit) => commits.push((rel.as_str(), size, FileClass::Commit)),
            // Pacotes antes do índice deles (ordem dos nomes: "index/" <
            // "packs/"): primeiro pacotes e objetos, depois índice e
            // manifests.
            Some(c @ (FileClass::Object | FileClass::Pack)) => {
                data.push((rel.as_str(), size, c));
            }
            Some(c @ (FileClass::Index | FileClass::Manifest)) => {
                later.push((rel.as_str(), size, c));
            }
            Some(c) => keys.push((rel.as_str(), size, c)),
            // Arquivo na raiz que não é do repositório (a reserva): ignorado.
            None if !rel.contains('/') => {}
            None => rep.problems.push(SendProblem {
                code: "destination.copy_foreign",
                file: rel.clone(),
                detail: "item fora do padrão do repositório na cópia; não baixado".into(),
            }),
        }
    }
    match t.put_new(&key(HEADER_FILE)?, &header_bytes)? {
        PutOutcome::Created => {
            rep.files_downloaded += 1;
            rep.bytes_downloaded += header_bytes.len() as u64;
        }
        PutOutcome::AlreadyIdentical => rep.files_already_there += 1,
    }
    for dir in copy_dirs(&header) {
        t.ensure_dir(&key(dir)?)?;
    }
    for &(rel, size, class) in keys.iter().chain(&data).chain(&later) {
        fetch_file(p, &t, &header, (rel, size, class), &local, &mut rep)?;
    }
    // Commits por último: um commit sem um arquivo de que ele depende seria
    // um snapshot falso na pasta baixada.
    if rep.problems.is_empty() {
        for &(rel, size, class) in &commits {
            fetch_file(p, &t, &header, (rel, size, class), &local, &mut rep)?;
        }
    }
    rep.snapshots = t.list(&key("commits")?)?.len() as u64;
    rep.complete = rep.problems.is_empty();
    Ok(rep)
}

/// Baixa um arquivo da cópia, conferido sem chave antes de gravar.
fn fetch_file(
    p: &dyn StorageProvider,
    t: &FolderProvider,
    header: &RepoHeader,
    (rel, size, class): (&str, u64, FileClass),
    local: &HashMap<String, u64>,
    rep: &mut DownloadReport,
) -> Result<(), EngineError> {
    let k = key(rel)?;
    let problem = |rep: &mut DownloadReport, code: &'static str, detail: String| {
        rep.problems.push(SendProblem {
            code,
            file: rel.to_owned(),
            detail,
        });
    };
    if !class.is_mutable() {
        match local.get(rel) {
            Some(&s) if s == size => {
                rep.files_already_there += 1;
                return Ok(());
            }
            Some(_) => {
                problem(
                    rep,
                    "destination.conflict",
                    "já existe na pasta local com outro tamanho; nada foi sobrescrito".into(),
                );
                return Ok(());
            }
            None => {}
        }
    }
    let bytes = match p.get(&k, class.limit()) {
        Ok(b) => b,
        Err(e) if is_fatal(&e) => return Err(e.into()),
        Err(e) => {
            problem(rep, e.code(), e.to_string());
            return Ok(());
        }
    };
    let file = RepoFile {
        class,
        rel: rel.to_owned(),
        path: t.root().join(rel),
        size: bytes.len() as u64,
    };
    if let Err(e) = inventory::check_file(header, &file, &bytes) {
        problem(
            rep,
            "destination.copy_corrupt",
            format!("arquivo corrompido na cópia, não baixado: {e}"),
        );
        return Ok(());
    }
    if class.is_mutable() {
        let current = match t.get(&k, class.limit()) {
            Ok(b) => Some(b),
            Err(StorageError::NotFound(_)) => None,
            Err(e) => return Err(e.into()),
        };
        match current {
            Some(c) if c == bytes => rep.files_already_there += 1,
            // Chaves da pasta local diferentes das da cópia (download de
            // outra cópia, ou senha trocada depois do último download):
            // nunca substituídas (as locais podem ser as mais novas).
            Some(_) => problem(
                rep,
                "destination.download_keys_differ",
                "a pasta local tem chaves diferentes das da cópia (veio de outra cópia ou a senha mudou); nada foi substituído: baixe numa pasta vazia".into(),
            ),
            None => {
                t.put_replace(&k, &bytes)?;
                rep.files_downloaded += 1;
                rep.bytes_downloaded += bytes.len() as u64;
            }
        }
        return Ok(());
    }
    match t.put_new(&k, &bytes) {
        Ok(PutOutcome::Created) => {
            rep.files_downloaded += 1;
            rep.bytes_downloaded += bytes.len() as u64;
        }
        Ok(PutOutcome::AlreadyIdentical) => rep.files_already_there += 1,
        Err(e) if is_fatal(&e) => return Err(e.into()),
        Err(e) => problem(rep, e.code(), e.to_string()),
    }
    Ok(())
}

fn download_required() -> EngineError {
    dest_err(
        "destination.download_required",
        "a cópia está num servidor (SFTP ou S3): para abri-la com a senha ela é baixada antes para uma pasta local; informe essa pasta (--baixar-em)",
    )
}

/// Abre a cópia (para restaurar ou verificar) **sem** mudar o local do
/// repositório no catálogo e sem sincronizar o catálogo com ela. Só pasta;
/// para SFTP ver [`open_copy_with`].
pub fn open_copy(
    catalog: &Catalog,
    destination_id: &str,
    creds: &Credentials,
) -> Result<Repository, EngineError> {
    open_copy_with(catalog, destination_id, &DestAccess::default(), creds, None).map(|(r, _)| r)
}

/// Como [`open_copy`]. Cópia SFTP: baixada antes para `download_to` (ver
/// [`download_copy`]) e aberta de lá; o relatório do download volta junto.
pub fn open_copy_with(
    catalog: &Catalog,
    destination_id: &str,
    access: &DestAccess,
    creds: &Credentials,
    download_to: Option<&Path>,
) -> Result<(Repository, Option<DownloadReport>), EngineError> {
    let (d, _) = load(catalog, destination_id)?;
    match d.kind.as_str() {
        KIND_SFTP | KIND_S3 => {
            let dir = download_to.ok_or_else(download_required)?;
            let dl = download_copy(catalog, &d.id, access, dir)?;
            if !dl.complete {
                return Err(dest_err(
                    "destination.download_incomplete",
                    format!(
                        "a cópia não foi baixada inteira ({} problema(s); primeiro: {}: {}); nada foi aberto",
                        dl.problems.len(),
                        dl.problems.first().map_or("", |p| p.file.as_str()),
                        dl.problems.first().map_or("", |p| p.detail.as_str())
                    ),
                ));
            }
            let repo = open_copy_path(catalog, &d.repository_id, dir, creds)?;
            let mut dl = dl;
            dl.incomplete_snapshots = incomplete_snapshots(&repo)?;
            Ok((repo, Some(dl)))
        }
        _ => Ok((open_copy_at(catalog, &d, creds)?, None)),
    }
}

/// Snapshots a que falta algum arquivo (conferência rápida: existência e
/// tamanho de tudo de que cada um depende).
fn incomplete_snapshots(repo: &Repository) -> Result<Vec<String>, EngineError> {
    Ok(repo
        .verify(VerifyLevel::Quick)?
        .snapshots
        .into_iter()
        .filter(|s| !s.problems.is_empty())
        .map(|s| s.snapshot_id)
        .collect())
}

fn open_copy_at(
    catalog: &Catalog,
    d: &DestinationRecord,
    creds: &Credentials,
) -> Result<Repository, EngineError> {
    open_copy_path(catalog, &d.repository_id, Path::new(&d.location), creds)
}

/// Abre uma cópia numa pasta local (destino pasta ou cópia baixada) sem
/// tocar no catálogo.
fn open_copy_path(
    catalog: &Catalog,
    repository_id: &str,
    path: &Path,
    creds: &Credentials,
) -> Result<Repository, EngineError> {
    let location = path.to_string_lossy();
    let probe = Repository::probe(path)?;
    if probe.repository_id != repository_id {
        return Err(dest_err(
            "destination.other_repository",
            "a pasta do destino tem a cópia de OUTRO repositório (ou outro disco na mesma letra)",
        ));
    }
    refuse_downgrade(catalog, &location, &probe)?;
    let (repo, recovery) = Repository::open_with(path, creds)?;
    refuse_downgrade(catalog, &location, repo.header())?;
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
    // Só pastas: um destino SFTP não é aberto como pasta local (um servidor
    // SFTP que sirva uma pasta desta máquina não é detectado aqui).
    let dests: Vec<DestinationRecord> = catalog
        .destinations(Some(repository_id))?
        .into_iter()
        .filter(|d| d.kind == KIND_FOLDER)
        .collect();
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
