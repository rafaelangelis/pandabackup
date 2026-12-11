//! Portas para o fuzzing (crate `panda-fuzz`, Fase 13a). Não são API:
//! chamam exatamente a leitura que o repositório faz com os bytes vindos
//! do disco, sem passar pelo sistema de arquivos.

use crate::envelope::{self, Kind};
use crate::format::{CommitRecord, Manifest};
use crate::{Id, RepoError, RepoHeader, Repository};

/// Todos os tipos de envelope.
pub const KINDS: [Kind; 11] = [
    Kind::RepoHeader,
    Kind::Object,
    Kind::Manifest,
    Kind::Commit,
    Kind::Journal,
    Kind::IndexKey,
    Kind::Keyset,
    Kind::PasswordSlot,
    Kind::RecoverySlot,
    Kind::PackIndex,
    Kind::RepoIndex,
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

/// Formato 4: pacote `id` lido com a chave (estrutura, BLAKE3, índice e
/// pedaços autenticados).
pub fn pack(
    repo: &Repository,
    id: Id,
    bytes: &[u8],
) -> Result<Vec<crate::pack::PackEntry>, RepoError> {
    repo.open_pack(id, bytes)
}

/// Formato 4: conferência sem chave de um pacote chamado `name`.
pub fn pack_keyless(name: &str, bytes: &[u8]) -> Result<(), RepoError> {
    crate::pack::check_pack_bytes(name, bytes)
}

/// Formato 4: o mesmo, mas com o nome certo para os bytes (BLAKE3), para
/// o fuzzing passar da conferência do nome e chegar à estrutura (revisão
/// R45). Com a chave, devolve as entradas do pacote.
pub fn pack_own_name(
    repo: Option<&Repository>,
    bytes: &[u8],
) -> Result<Vec<crate::pack::PackEntry>, RepoError> {
    let id = Id(*blake3::hash(bytes).as_bytes());
    crate::pack::check_pack_bytes(&id.to_hex(), bytes)?;
    match repo {
        Some(r) => r.open_pack(id, bytes),
        None => Ok(Vec::new()),
    }
}

/// Formato 4: arquivo de `index\` chamado `id`.
pub fn repo_index(
    repo: &Repository,
    id: Id,
    bytes: &[u8],
) -> Result<Vec<crate::pack::PackMeta>, RepoError> {
    repo.decode_index_file(id, bytes)
}

/// Formato 4: envelope de um pedaço como está no pacote (sementes).
pub fn packed_envelope(repo: &Repository, id: Id) -> Result<Vec<u8>, RepoError> {
    repo.packed_envelope(id)
}
