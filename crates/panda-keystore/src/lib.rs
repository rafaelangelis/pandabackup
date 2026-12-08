//! Chave do catálogo (ADR-007).
//!
//! - 256 bits do CSPRNG do sistema operacional (`getrandom` → `ProcessPrng`/
//!   `BCryptGenRandom` no Windows).
//! - Persistida apenas protegida por DPAPI no escopo do usuário atual, com
//!   entropia adicional específica do aplicativo (separação de domínio).
//! - Em memória, zerada ao ser descartada; `Debug` nunca mostra o valor.
//!
//! Formato do arquivo `catalog.key` (versão 1), documentado em DATABASE.md:
//!
//! | Offset | Tamanho | Campo |
//! |---|---|---|
//! | 0 | 4 | magic `PBCK` |
//! | 4 | 1 | versão do formato = 1 |
//! | 5 | 1 | proteção: 1 = DPAPI usuário atual |
//! | 6 | 2 | reservado = 0 |
//! | 8 | 4 | tamanho do blob DPAPI (u32 LE) |
//! | 12 | n | blob DPAPI |

mod dpapi;

use std::fmt;
use std::path::Path;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub const KEY_LEN: usize = 32;
const MAGIC: &[u8; 4] = b"PBCK";
const FORMAT_VERSION: u8 = 1;
const PROTECTION_DPAPI_USER: u8 = 1;
const HEADER_LEN: usize = 12;
/// Limite de leitura do arquivo de chave (blob DPAPI de 32 bytes fica bem abaixo).
const MAX_FILE_LEN: u64 = 16 * 1024;
/// Entropia adicional do DPAPI: impede que outro programa do mesmo usuário
/// abra o blob por engano sem conhecer este contexto.
const DPAPI_ENTROPY: &[u8] = b"PANDA BACKUP / catalog key / v1";
const DPAPI_DESCRIPTION: &str = "PANDA BACKUP - chave do catalogo";

#[derive(Debug, thiserror::Error)]
pub enum KeyStoreError {
    #[error("arquivo de chave do catálogo não encontrado")]
    NotFound,
    #[error("o arquivo de chave do catálogo já existe; nunca é sobrescrito")]
    AlreadyExists,
    #[error("arquivo de chave do catálogo inválido: {0}")]
    Corrupt(&'static str),
    #[error("versão {0} do arquivo de chave não é suportada por esta versão do aplicativo")]
    UnsupportedVersion(u8),
    #[error(
        "o Windows não conseguiu desproteger a chave (DPAPI, código {0}); o arquivo pode ser de outro usuário ou outra máquina"
    )]
    DpapiUnprotect(u32),
    #[error("o Windows não conseguiu proteger a chave (DPAPI, código {0})")]
    DpapiProtect(u32),
    #[error("gerador aleatório do sistema indisponível")]
    Random,
    #[error(transparent)]
    Fs(#[from] panda_fs_windows::FsError),
}

/// Chave secreta de 256 bits. Zerada ao ser descartada.
#[derive(Clone, Zeroize, ZeroizeOnDrop, PartialEq, Eq)]
pub struct CatalogKey([u8; KEY_LEN]);

impl CatalogKey {
    pub fn generate() -> Result<Self, KeyStoreError> {
        let mut k = [0u8; KEY_LEN];
        getrandom::fill(&mut k).map_err(|_| KeyStoreError::Random)?;
        let key = Self(k);
        k.zeroize();
        if key.0.iter().all(|b| *b == 0) {
            // Probabilidade desprezível; indica falha do gerador.
            return Err(KeyStoreError::Random);
        }
        Ok(key)
    }

    /// Chave no formato de chave bruta do SQLCipher, `x'<64 hex>'`, em
    /// buffer zerado ao ser descartado. Sem cópias intermediárias em `String`.
    pub fn sqlcipher_raw_key(&self) -> Zeroizing<Vec<u8>> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = Zeroizing::new(Vec::with_capacity(3 + KEY_LEN * 2));
        out.extend_from_slice(b"x'");
        for b in &self.0 {
            out.push(HEX[usize::from(b >> 4)]);
            out.push(HEX[usize::from(b & 0x0f)]);
        }
        out.push(b'\'');
        out
    }

    #[cfg(test)]
    fn from_bytes(b: [u8; KEY_LEN]) -> Self {
        Self(b)
    }

    /// Chave de transporte (fase Agente, ADR-025): a adoção entrega o
    /// catálogo ao serviço cifrado com uma chave aleatória de uso único,
    /// que só passa pelo pipe local. Nunca use para gravar em disco.
    pub fn from_secret_bytes(b: &[u8]) -> Option<Self> {
        let arr: [u8; KEY_LEN] = b.try_into().ok()?;
        if arr.iter().all(|x| *x == 0) {
            return None;
        }
        Some(Self(arr))
    }

    /// Bytes da chave (só para a chave de transporte da adoção).
    pub fn expose_secret(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for CatalogKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CatalogKey([REDACTED])")
    }
}

// ------------------------------------------- chave lembrada de repositório

const REPO_KEY_MAGIC: &[u8; 4] = b"PBMK";
const REPO_KEY_ENTROPY: &[u8] = b"PANDA BACKUP / repository master key / v1 / ";
const REPO_KEY_DESCRIPTION: &str = "PANDA BACKUP - chave de repositorio lembrada";

fn repo_entropy(repository_id: &str) -> Vec<u8> {
    let mut e = REPO_KEY_ENTROPY.to_vec();
    e.extend_from_slice(repository_id.as_bytes());
    e
}

/// "Lembrar neste computador" (Fase 7): grava a chave mestra de um
/// repositório protegida por DPAPI (usuário atual), com entropia ligada ao
/// id do repositório. Substitui uma lembrança anterior do mesmo repositório.
/// Mesmo layout de `catalog.key`, magic `PBMK`.
pub fn remember_repo_key(
    path: &Path,
    repository_id: &str,
    key: &[u8; KEY_LEN],
) -> Result<(), KeyStoreError> {
    let blob = dpapi::protect(key, &repo_entropy(repository_id), REPO_KEY_DESCRIPTION)?;
    let blob_len =
        u32::try_from(blob.len()).map_err(|_| KeyStoreError::Corrupt("blob grande demais"))?;
    let mut file = Vec::with_capacity(HEADER_LEN + blob.len());
    file.extend_from_slice(REPO_KEY_MAGIC);
    file.push(FORMAT_VERSION);
    file.push(PROTECTION_DPAPI_USER);
    file.extend_from_slice(&[0, 0]);
    file.extend_from_slice(&blob_len.to_le_bytes());
    file.extend_from_slice(&blob);
    panda_fs_windows::atomic::write_replace(path, &file)?;
    let back = load_repo_key(path, repository_id)?;
    if back.as_slice() != key.as_slice() {
        return Err(KeyStoreError::Corrupt("releitura não confere"));
    }
    Ok(())
}

/// Lê a chave lembrada de um repositório.
pub fn load_repo_key(
    path: &Path,
    repository_id: &str,
) -> Result<Zeroizing<[u8; KEY_LEN]>, KeyStoreError> {
    if !path.exists() {
        return Err(KeyStoreError::NotFound);
    }
    let data = panda_fs_windows::atomic::read_limited(path, MAX_FILE_LEN)?;
    if data.len() < HEADER_LEN || &data[0..4] != REPO_KEY_MAGIC {
        return Err(KeyStoreError::Corrupt("assinatura desconhecida"));
    }
    if data[4] != FORMAT_VERSION {
        return Err(KeyStoreError::UnsupportedVersion(data[4]));
    }
    if data[5] != PROTECTION_DPAPI_USER || data[6..8] != [0, 0] {
        return Err(KeyStoreError::Corrupt("cabeçalho inválido"));
    }
    let len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    if data.len() != HEADER_LEN + len {
        return Err(KeyStoreError::Corrupt("tamanho do blob não confere"));
    }
    let plain = dpapi::unprotect(&data[HEADER_LEN..], &repo_entropy(repository_id))?;
    let key: [u8; KEY_LEN] = plain
        .as_slice()
        .try_into()
        .map_err(|_| KeyStoreError::Corrupt("tamanho da chave inválido"))?;
    Ok(Zeroizing::new(key))
}

// ------------------------------------------------ segredo de um destino

const DEST_SECRET_MAGIC: &[u8; 4] = b"PBDS";
const DEST_SECRET_ENTROPY: &[u8] = b"PANDA BACKUP / destination secret / v1 / ";
const DEST_SECRET_DESCRIPTION: &str = "PANDA BACKUP - segredo de destino";
/// Senha SFTP ou frase de chave SSH (bem acima de qualquer uso real).
pub const MAX_DESTINATION_SECRET_LEN: usize = 1024;

fn dest_entropy(destination_id: &str) -> Vec<u8> {
    let mut e = DEST_SECRET_ENTROPY.to_vec();
    e.extend_from_slice(destination_id.as_bytes());
    e
}

/// Segredo de um destino (Fase 9b: senha SFTP ou frase da chave SSH),
/// protegido por DPAPI (usuário atual) com entropia ligada ao id do
/// destino. Mesmo layout de `catalog.key`, magic `PBDS`. Substitui o
/// anterior do mesmo destino.
pub fn remember_destination_secret(
    path: &Path,
    destination_id: &str,
    secret: &str,
) -> Result<(), KeyStoreError> {
    if secret.is_empty() || secret.len() > MAX_DESTINATION_SECRET_LEN {
        return Err(KeyStoreError::Corrupt("segredo vazio ou grande demais"));
    }
    let blob = dpapi::protect(
        secret.as_bytes(),
        &dest_entropy(destination_id),
        DEST_SECRET_DESCRIPTION,
    )?;
    let blob_len =
        u32::try_from(blob.len()).map_err(|_| KeyStoreError::Corrupt("blob grande demais"))?;
    let mut file = Vec::with_capacity(HEADER_LEN + blob.len());
    file.extend_from_slice(DEST_SECRET_MAGIC);
    file.push(FORMAT_VERSION);
    file.push(PROTECTION_DPAPI_USER);
    file.extend_from_slice(&[0, 0]);
    file.extend_from_slice(&blob_len.to_le_bytes());
    file.extend_from_slice(&blob);
    panda_fs_windows::atomic::write_replace(path, &file)?;
    if load_destination_secret(path, destination_id)?.as_str() != secret {
        return Err(KeyStoreError::Corrupt("releitura não confere"));
    }
    Ok(())
}

/// Lê o segredo de um destino.
pub fn load_destination_secret(
    path: &Path,
    destination_id: &str,
) -> Result<Zeroizing<String>, KeyStoreError> {
    if !path.exists() {
        return Err(KeyStoreError::NotFound);
    }
    let data = panda_fs_windows::atomic::read_limited(path, MAX_FILE_LEN)?;
    if data.len() < HEADER_LEN || &data[0..4] != DEST_SECRET_MAGIC {
        return Err(KeyStoreError::Corrupt("assinatura desconhecida"));
    }
    if data[4] != FORMAT_VERSION {
        return Err(KeyStoreError::UnsupportedVersion(data[4]));
    }
    if data[5] != PROTECTION_DPAPI_USER || data[6..8] != [0, 0] {
        return Err(KeyStoreError::Corrupt("cabeçalho inválido"));
    }
    let len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    if data.len() != HEADER_LEN + len {
        return Err(KeyStoreError::Corrupt("tamanho do blob não confere"));
    }
    let plain = dpapi::unprotect(&data[HEADER_LEN..], &dest_entropy(destination_id))?;
    let text =
        std::str::from_utf8(&plain).map_err(|_| KeyStoreError::Corrupt("segredo não é texto"))?;
    Ok(Zeroizing::new(text.to_owned()))
}

/// Gera uma chave nova e grava `path` atomicamente. Falha com
/// [`KeyStoreError::AlreadyExists`] se o arquivo já existir.
pub fn create_new(path: &Path) -> Result<CatalogKey, KeyStoreError> {
    if path.exists() {
        return Err(KeyStoreError::AlreadyExists);
    }
    let key = CatalogKey::generate()?;
    let blob = dpapi::protect(&key.0, DPAPI_ENTROPY, DPAPI_DESCRIPTION)?;
    let blob_len =
        u32::try_from(blob.len()).map_err(|_| KeyStoreError::Corrupt("blob grande demais"))?;
    let mut file = Vec::with_capacity(HEADER_LEN + blob.len());
    file.extend_from_slice(MAGIC);
    file.push(FORMAT_VERSION);
    file.push(PROTECTION_DPAPI_USER);
    file.extend_from_slice(&[0, 0]);
    file.extend_from_slice(&blob_len.to_le_bytes());
    file.extend_from_slice(&blob);
    match panda_fs_windows::atomic::write_new(path, &file) {
        Ok(()) => {}
        Err(panda_fs_windows::FsError::AlreadyExists) => return Err(KeyStoreError::AlreadyExists),
        Err(e) => return Err(e.into()),
    }
    // Confirma que o que foi persistido volta à mesma chave antes de usá-la.
    let reread = load(path)?;
    if reread != key {
        return Err(KeyStoreError::Corrupt("releitura não confere"));
    }
    Ok(key)
}

/// Lê e desprotege a chave de `path`.
pub fn load(path: &Path) -> Result<CatalogKey, KeyStoreError> {
    if !path.exists() {
        return Err(KeyStoreError::NotFound);
    }
    let data = panda_fs_windows::atomic::read_limited(path, MAX_FILE_LEN)?;
    parse(&data)
}

fn parse(data: &[u8]) -> Result<CatalogKey, KeyStoreError> {
    if data.len() < HEADER_LEN {
        return Err(KeyStoreError::Corrupt("arquivo truncado"));
    }
    if &data[0..4] != MAGIC {
        return Err(KeyStoreError::Corrupt("assinatura desconhecida"));
    }
    if data[4] != FORMAT_VERSION {
        return Err(KeyStoreError::UnsupportedVersion(data[4]));
    }
    if data[5] != PROTECTION_DPAPI_USER {
        return Err(KeyStoreError::Corrupt("tipo de proteção desconhecido"));
    }
    if data[6..8] != [0, 0] {
        return Err(KeyStoreError::Corrupt("campo reservado não zerado"));
    }
    let len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    if data.len() != HEADER_LEN + len {
        return Err(KeyStoreError::Corrupt("tamanho do blob não confere"));
    }
    let plain = dpapi::unprotect(&data[HEADER_LEN..], DPAPI_ENTROPY)?;
    if plain.len() != KEY_LEN {
        return Err(KeyStoreError::Corrupt("tamanho da chave inválido"));
    }
    let mut k = [0u8; KEY_LEN];
    k.copy_from_slice(&plain);
    let key = CatalogKey(k);
    k.zeroize();
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_repo_key_roundtrip_bound_to_repository() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r.key");
        let key = [0x5c; KEY_LEN];
        remember_repo_key(&p, "repo-a", &key).unwrap();
        assert_eq!(*load_repo_key(&p, "repo-a").unwrap(), key);
        // Outro repositório (outra entropia): o DPAPI recusa.
        assert!(matches!(
            load_repo_key(&p, "repo-b"),
            Err(KeyStoreError::DpapiUnprotect(_))
        ));
        let raw = std::fs::read(&p).unwrap();
        assert!(!raw.windows(KEY_LEN).any(|w| w == key));
        // Substituir é permitido (lembrar de novo).
        remember_repo_key(&p, "repo-a", &[0x11; KEY_LEN]).unwrap();
        assert_eq!(*load_repo_key(&p, "repo-a").unwrap(), [0x11; KEY_LEN]);
        let mut bad = std::fs::read(&p).unwrap();
        bad[0] = b'X';
        std::fs::write(&p, bad).unwrap();
        assert!(load_repo_key(&p, "repo-a").is_err());
        assert!(matches!(
            load_repo_key(&dir.path().join("nao"), "repo-a"),
            Err(KeyStoreError::NotFound)
        ));
    }

    #[test]
    fn destination_secret_roundtrip_bound_to_destination() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.segredo");
        let secret = "senha-SFTP-çã-123";
        remember_destination_secret(&p, "dest-a", secret).unwrap();
        assert_eq!(
            load_destination_secret(&p, "dest-a").unwrap().as_str(),
            secret
        );
        assert!(matches!(
            load_destination_secret(&p, "dest-b"),
            Err(KeyStoreError::DpapiUnprotect(_))
        ));
        let raw = std::fs::read(&p).unwrap();
        assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()));
        // Uma chave de repositório lembrada não é lida como segredo de
        // destino (e vice-versa).
        let r = dir.path().join("r.key");
        remember_repo_key(&r, "dest-a", &[1; KEY_LEN]).unwrap();
        assert!(load_destination_secret(&r, "dest-a").is_err());
        assert!(load_repo_key(&p, "dest-a").is_err());
        remember_destination_secret(&p, "dest-a", "outra").unwrap();
        assert_eq!(
            load_destination_secret(&p, "dest-a").unwrap().as_str(),
            "outra"
        );
        assert!(remember_destination_secret(&p, "dest-a", "").is_err());
        assert!(
            remember_destination_secret(&p, "dest-a", &"x".repeat(MAX_DESTINATION_SECRET_LEN + 1))
                .is_err()
        );
        assert_eq!(
            load_destination_secret(&p, "dest-a").unwrap().as_str(),
            "outra"
        );
    }

    #[test]
    fn debug_never_shows_key() {
        let k = CatalogKey::from_bytes([0xAB; KEY_LEN]);
        let s = format!("{k:?}");
        assert!(!s.to_lowercase().contains("ab"), "{s}");
    }

    #[test]
    fn raw_key_format() {
        let mut b = [0u8; KEY_LEN];
        b[0] = 0x2b;
        b[31] = 0xf0;
        let raw = CatalogKey::from_bytes(b).sqlcipher_raw_key();
        let s = std::str::from_utf8(&raw).unwrap();
        assert_eq!(s.len(), 67);
        assert!(s.starts_with("x'2b00"));
        assert!(s.ends_with("00f0'"));
    }

    #[test]
    fn generated_keys_differ() {
        assert_ne!(
            CatalogKey::generate().unwrap(),
            CatalogKey::generate().unwrap()
        );
    }

    #[test]
    fn create_then_load_roundtrip_and_file_has_no_plain_key() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("catalog.key");
        let k = create_new(&p).unwrap();
        assert_eq!(load(&p).unwrap(), k);
        let file = std::fs::read(&p).unwrap();
        assert!(
            !file.windows(KEY_LEN).any(|w| w == k.0),
            "chave em claro no arquivo"
        );
        let hex = std::str::from_utf8(&k.sqlcipher_raw_key()[2..66])
            .unwrap()
            .to_owned();
        assert!(!String::from_utf8_lossy(&file).contains(&hex));
    }

    #[test]
    fn create_new_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("catalog.key");
        let k = create_new(&p).unwrap();
        assert!(matches!(create_new(&p), Err(KeyStoreError::AlreadyExists)));
        assert_eq!(load(&p).unwrap(), k);
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load(&dir.path().join("x.key")),
            Err(KeyStoreError::NotFound)
        ));
    }

    #[test]
    fn corrupted_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("catalog.key");
        create_new(&p).unwrap();
        let good = std::fs::read(&p).unwrap();

        let mut cases: Vec<(Vec<u8>, &str)> = vec![
            (good[..6].to_vec(), "truncado"),
            ([b"XXXX", &good[4..]].concat(), "magic"),
            (good[..good.len() - 1].to_vec(), "blob truncado"),
        ];
        let mut flipped = good.clone();
        let last = flipped.len() - 5;
        flipped[last] ^= 0x01;
        cases.push((flipped, "bit alterado no blob"));
        let mut newer = good.clone();
        newer[4] = 99;
        cases.push((newer, "versão futura"));

        for (bytes, label) in cases {
            std::fs::write(&p, &bytes).unwrap();
            let err = load(&p).unwrap_err();
            assert!(
                !matches!(err, KeyStoreError::NotFound | KeyStoreError::Fs(_)),
                "{label}: {err:?}"
            );
        }
    }

    #[test]
    fn dpapi_blob_requires_app_entropy() {
        let blob = dpapi::protect(b"segredo", DPAPI_ENTROPY, "t").unwrap();
        assert!(dpapi::unprotect(&blob, b"outra entropia").is_err());
        assert_eq!(
            &*dpapi::unprotect(&blob, DPAPI_ENTROPY).unwrap(),
            b"segredo"
        );
    }
}
