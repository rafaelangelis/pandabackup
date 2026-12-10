//! Portas para o fuzzing (crate `panda-fuzz`, Fase 13a). Não são API:
//! chamam exatamente a leitura que o repositório faz com os bytes vindos
//! do disco, sem passar pelo sistema de arquivos.

use crate::envelope::{self, Kind};
use crate::format::{CommitRecord, Manifest};
use crate::{Id, RepoError, RepoHeader, Repository};

/// Todos os tipos de envelope.
pub const KINDS: [Kind; 9] = [
    Kind::RepoHeader,
    Kind::Object,
    Kind::Manifest,
    Kind::Commit,
    Kind::Journal,
    Kind::IndexKey,
    Kind::Keyset,
    Kind::PasswordSlot,
    Kind::RecoverySlot,
];

/// Cabeçalho `PANDA-REPOSITORY`.
pub fn header(bytes: &[u8]) -> Result<RepoHeader, RepoError> {
    crate::header_from_bytes(bytes)
}

/// Registro de commit de `snapshot_id`.
pub fn commit(
    repo: &Repository,
    snapshot_id: &str,
    bytes: &[u8],
) -> Result<CommitRecord, RepoError> {
    repo.commit_from_bytes(snapshot_id, bytes)
}

/// Manifest `id` do snapshot `snapshot_id`.
pub fn manifest(
    repo: &Repository,
    id: Id,
    snapshot_id: &str,
    bytes: &[u8],
) -> Result<Manifest, RepoError> {
    repo.manifest_from_bytes(id, snapshot_id, bytes)
}

/// Objeto `id` com `len` bytes de conteúdo.
pub fn object(repo: &Repository, id: Id, len: u32, bytes: &[u8]) -> Result<Vec<u8>, RepoError> {
    repo.decode_object(id, len, bytes)
}

/// Descompressão com o limite de tamanho.
pub fn codec(codec: u8, stored: &[u8], max_len: usize) -> Result<Vec<u8>, &'static str> {
    crate::codec::decode(codec, stored, max_len)
}

/// Os dois leitores de envelope (claro e cifrado), em todos os tipos.
pub fn envelopes(bytes: &[u8]) {
    for kind in KINDS {
        let _ = envelope::open(kind, bytes);
        if let Ok(v) = envelope::parse_encrypted(kind, bytes) {
            let _ = v.nonce();
        }
    }
}

/// Compressão como o repositório grava (para as sementes do alvo `codec`).
pub fn codec_encode(plain: &[u8]) -> (u8, Vec<u8>) {
    let (c, stored) = crate::codec::encode(plain);
    (c, stored.into_owned())
}
