//! Envelope binário comum a todos os arquivos do repositório (formato v1).
//!
//! ```text
//! offset  tamanho  campo
//! 0       4        magic (identifica o tipo: PBRH, PBOB, PBMF, PBCR, PBJN, PBIK)
//! 4       2        versão do formato, u16 LE (= 1)
//! 6       1        codec do payload (0 = nenhum)
//! 7       1        criptografia do payload (0 = nenhuma)
//! 8       8        tamanho do payload em bytes, u64 LE
//! 16      n        payload
//! 16+n    32       BLAKE3-256 dos bytes [0, 16+n)
//! ```
//!
//! O BLAKE3 final é também o **identificador** do arquivo (objetos e
//! manifests são endereçados por ele). Ele detecta corrupção e truncamento,
//! mas **não** autentica autoria: sem chave secreta, quem altera o arquivo
//! pode recalcular o hash. Autenticação vem com a criptografia (Fase 7).

use std::fmt;

pub const FORMAT_VERSION: u16 = 1;
pub const PREFIX_LEN: usize = 16;
pub const HASH_LEN: usize = 32;
/// Bytes de um envelope além do payload.
pub const OVERHEAD: u64 = (PREFIX_LEN + HASH_LEN) as u64;

const CODEC_NONE: u8 = 0;
const CRYPTO_NONE: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    RepoHeader,
    Object,
    Manifest,
    Commit,
    Journal,
    /// Formato 2: chave do identificador de pedaço.
    IndexKey,
}

impl Kind {
    pub const fn magic(self) -> [u8; 4] {
        match self {
            Self::RepoHeader => *b"PBRH",
            Self::Object => *b"PBOB",
            Self::Manifest => *b"PBMF",
            Self::Commit => *b"PBCR",
            Self::Journal => *b"PBJN",
            Self::IndexKey => *b"PBIK",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::RepoHeader => "cabeçalho",
            Self::Object => "objeto",
            Self::Manifest => "manifest",
            Self::Commit => "registro de commit",
            Self::Journal => "journal",
            Self::IndexKey => "chave do repositório",
        }
    }
}

/// BLAKE3-256 de um envelope; exibido como 64 caracteres hex minúsculos.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub [u8; 32]);

impl Id {
    pub fn to_hex(self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    /// Aceita apenas a forma canônica: 64 caracteres hex minúsculos.
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        blake3::Hash::from_hex(s).ok().map(|h| Self(*h.as_bytes()))
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({})", self.to_hex())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvelopeError {
    #[error("{0}: arquivo curto demais (truncado?)")]
    TooShort(&'static str),
    #[error("{0}: tipo de arquivo inesperado")]
    WrongMagic(&'static str),
    #[error("{kind}: versão de formato {version} não suportada por esta versão do aplicativo")]
    UnsupportedVersion { kind: &'static str, version: u16 },
    #[error("{kind}: codec {codec} não suportado")]
    UnsupportedCodec { kind: &'static str, codec: u8 },
    #[error("{kind}: criptografia {crypto} não suportada")]
    UnsupportedCrypto { kind: &'static str, crypto: u8 },
    #[error("{0}: tamanho declarado não confere com o arquivo (truncado ou corrompido)")]
    LengthMismatch(&'static str),
    #[error("{0}: hash não confere (conteúdo corrompido)")]
    HashMismatch(&'static str),
}

/// Monta o envelope e devolve os bytes e o identificador.
pub fn seal(kind: Kind, payload: &[u8]) -> (Vec<u8>, Id) {
    let mut out = Vec::with_capacity(payload.len() + PREFIX_LEN + HASH_LEN);
    out.extend_from_slice(&kind.magic());
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.push(CODEC_NONE);
    out.push(CRYPTO_NONE);
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(payload);
    let hash = blake3::hash(&out);
    out.extend_from_slice(hash.as_bytes());
    (out, Id(*hash.as_bytes()))
}

/// Valida o envelope por completo e devolve o payload e o identificador.
pub fn open(kind: Kind, bytes: &[u8]) -> Result<(&[u8], Id), EnvelopeError> {
    let name = kind.name();
    if bytes.len() < PREFIX_LEN + HASH_LEN {
        return Err(EnvelopeError::TooShort(name));
    }
    if bytes[0..4] != kind.magic() {
        return Err(EnvelopeError::WrongMagic(name));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != FORMAT_VERSION {
        return Err(EnvelopeError::UnsupportedVersion {
            kind: name,
            version,
        });
    }
    if bytes[6] != CODEC_NONE {
        return Err(EnvelopeError::UnsupportedCodec {
            kind: name,
            codec: bytes[6],
        });
    }
    if bytes[7] != CRYPTO_NONE {
        return Err(EnvelopeError::UnsupportedCrypto {
            kind: name,
            crypto: bytes[7],
        });
    }
    let mut len_bytes = [0u8; 8];
    len_bytes.copy_from_slice(&bytes[8..16]);
    let declared = u64::from_le_bytes(len_bytes);
    let actual = (bytes.len() - PREFIX_LEN - HASH_LEN) as u64;
    if declared != actual {
        return Err(EnvelopeError::LengthMismatch(name));
    }
    let body_end = bytes.len() - HASH_LEN;
    let hash = blake3::hash(&bytes[..body_end]);
    if hash.as_bytes()[..] != bytes[body_end..] {
        return Err(EnvelopeError::HashMismatch(name));
    }
    Ok((&bytes[PREFIX_LEN..body_end], Id(*hash.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_id_is_hash_of_prefix_and_payload() {
        let (bytes, id) = seal(Kind::Object, b"conteudo");
        assert_eq!(bytes.len() as u64, 8 + OVERHEAD);
        let (payload, id2) = open(Kind::Object, &bytes).unwrap();
        assert_eq!(payload, b"conteudo");
        assert_eq!(id, id2);
        assert_eq!(id.0, *blake3::hash(&bytes[..bytes.len() - 32]).as_bytes());
        assert_eq!(Id::parse(&id.to_hex()), Some(id));
    }

    #[test]
    fn empty_payload_is_valid() {
        let (bytes, _) = seal(Kind::Object, b"");
        assert_eq!(open(Kind::Object, &bytes).unwrap().0, b"");
    }

    #[test]
    fn every_single_bit_flip_is_detected() {
        let (bytes, _) = seal(Kind::Manifest, b"{\"a\":1}");
        for i in 0..bytes.len() {
            for bit in 0..8 {
                let mut b = bytes.clone();
                b[i] ^= 1 << bit;
                assert!(open(Kind::Manifest, &b).is_err(), "byte {i} bit {bit}");
            }
        }
    }

    #[test]
    fn truncation_and_extension_are_detected() {
        let (bytes, _) = seal(Kind::Object, &[7u8; 100]);
        for cut in 0..bytes.len() {
            assert!(open(Kind::Object, &bytes[..cut]).is_err(), "corte em {cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(
            open(Kind::Object, &longer),
            Err(EnvelopeError::LengthMismatch("objeto"))
        );
    }

    #[test]
    fn kind_version_codec_and_crypto_are_enforced() {
        let (bytes, _) = seal(Kind::Object, b"x");
        assert_eq!(
            open(Kind::Manifest, &bytes),
            Err(EnvelopeError::WrongMagic("manifest"))
        );
        let reseal = |mutate: &dyn Fn(&mut Vec<u8>)| {
            let mut b = bytes[..bytes.len() - 32].to_vec();
            mutate(&mut b);
            let h = blake3::hash(&b);
            b.extend_from_slice(h.as_bytes());
            open(Kind::Object, &b).map(|_| ())
        };
        assert!(matches!(
            reseal(&|b| b[4] = 2),
            Err(EnvelopeError::UnsupportedVersion { version: 2, .. })
        ));
        assert!(matches!(
            reseal(&|b| b[6] = 1),
            Err(EnvelopeError::UnsupportedCodec { codec: 1, .. })
        ));
        assert!(matches!(
            reseal(&|b| b[7] = 1),
            Err(EnvelopeError::UnsupportedCrypto { crypto: 1, .. })
        ));
    }

    #[test]
    fn id_parse_accepts_only_canonical_hex() {
        let hex = "ab".repeat(32);
        assert!(Id::parse(&hex).is_some());
        assert!(Id::parse(&hex.to_uppercase()).is_none());
        assert!(Id::parse(&hex[..62]).is_none());
        assert!(Id::parse(&format!("{}zz", &hex[..62])).is_none());
    }
}
