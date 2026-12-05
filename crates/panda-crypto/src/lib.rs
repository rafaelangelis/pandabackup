//! Criptografia do repositório do PANDA BACKUP (Fase 7, ADR-017).
//!
//! Só composição de primitivas de bibliotecas reconhecidas (RustCrypto):
//! XChaCha20-Poly1305 (AEAD), Argon2id (senha → KEK), HKDF-SHA-256
//! (subchaves por finalidade). Nenhuma primitiva é implementada aqui.
//!
//! Hierarquia (REPOSITORY_FORMAT §12):
//!
//! ```text
//! senha ──Argon2id(sal)──► KEK ─┐
//!                               ├─ AEAD ─► chave mestra (aleatória, 256 bits)
//! chave de recuperação ─HKDF──► ┘              │
//!                                 HKDF("keyset")▼
//!                         keyset cifrado: chave de índice, chave de
//!                         metadados, chaves de dados (com id, para rotação)
//! ```
//!
//! Nonces: 24 bytes aleatórios do gerador do sistema a cada cifragem. Com
//! 192 bits, a chance de repetição é desprezível mesmo com bilhões de
//! objetos, e não há contador para perder numa queda de energia.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::Sha256;
use std::fmt;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;
pub const SALT_LEN: usize = 16;
/// Bytes que a AEAD acrescenta: nonce + tag.
pub const AEAD_OVERHEAD: usize = NONCE_LEN + TAG_LEN;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    #[error("gerador aleatório do sistema indisponível")]
    Random,
    #[error("falha na autenticação: chave incorreta ou dados alterados")]
    Auth,
    #[error("parâmetros do Argon2id inválidos: {0}")]
    KdfParams(String),
    #[error("falha ao derivar a chave da senha (Argon2id)")]
    Kdf,
    #[error("chave de recuperação inválida: {0}")]
    RecoveryKey(&'static str),
    #[error("{0} com formato inválido")]
    Format(&'static str),
    #[error("{what} na versão {version}, que esta versão do aplicativo não conhece")]
    UnsupportedVersion { what: &'static str, version: u16 },
}

/// Preenche `buf` com bytes do gerador aleatório do sistema
/// (`ProcessPrng`/`BCryptGenRandom` no Windows).
pub fn random(buf: &mut [u8]) -> Result<(), CryptoError> {
    getrandom::fill(buf).map_err(|_| CryptoError::Random)
}

/// Segredo de 256 bits. Zerado ao ser descartado; `Debug` nunca o mostra.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey(Zeroizing<[u8; KEY_LEN]>);

impl SecretKey {
    pub fn generate() -> Result<Self, CryptoError> {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        random(k.as_mut())?;
        if k.iter().all(|b| *b == 0) {
            // Probabilidade desprezível; indica falha do gerador.
            return Err(CryptoError::Random);
        }
        Ok(Self(k))
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let arr: [u8; KEY_LEN] = b.try_into().ok()?;
        Some(Self(Zeroizing::new(arr)))
    }

    pub fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// Subchave por finalidade: HKDF-SHA-256 (sem sal; a chave de entrada
    /// já é uniforme), `info` = rótulo da finalidade.
    pub fn subkey(&self, info: &[u8]) -> Self {
        let hk = Hkdf::<Sha256>::new(None, self.0.as_ref());
        let mut out = Zeroizing::new([0u8; KEY_LEN]);
        // 32 bytes estão sempre dentro do limite do HKDF (255 × 32).
        let _ = hk.expand(info, out.as_mut());
        Self(out)
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(<oculta>)")
    }
}

/// Cifra com XChaCha20-Poly1305 e nonce aleatório novo. Devolve
/// `nonce || texto cifrado || tag`.
pub fn seal(key: &SecretKey, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let mut nonce = [0u8; NONCE_LEN];
    random(&mut nonce)?;
    seal_with_nonce(key, &nonce, aad, plaintext)
}

fn seal_with_nonce(
    key: &SecretKey,
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let cipher = XChaCha20Poly1305::new(key.bytes().into());
    let ct = cipher
        .encrypt(
            &XNonce::from(*nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| CryptoError::Auth)?;
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decifra `nonce || texto cifrado || tag`. Qualquer alteração (inclusive
/// no `aad`) → [`CryptoError::Auth`]; nada do conteúdo é devolvido.
pub fn open(key: &SecretKey, aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if sealed.len() < AEAD_OVERHEAD {
        return Err(CryptoError::Auth);
    }
    let (nonce, ct) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Auth)?;
    let cipher = XChaCha20Poly1305::new(key.bytes().into());
    cipher
        .decrypt(&XNonce::from(nonce), Payload { msg: ct, aad })
        .map(Zeroizing::new)
        .map_err(|_| CryptoError::Auth)
}

/// Nonce de um conteúdo selado por [`seal`] (para auditoria de unicidade).
pub fn nonce_of(sealed: &[u8]) -> Option<[u8; NONCE_LEN]> {
    sealed.get(..NONCE_LEN)?.try_into().ok()
}

// ---------------------------------------------------------------- Argon2id

/// Parâmetros do Argon2id, gravados em cada arquivo de senha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    /// Memória em KiB.
    pub m_kib: u32,
    /// Passadas.
    pub t: u32,
    /// Paralelismo (faixas).
    pub p: u32,
}

impl KdfParams {
    /// Mínimo aceito: segunda recomendação da RFC 9106 §4 (64 MiB, t = 3).
    pub const FLOOR: Self = Self {
        m_kib: 64 * 1024,
        t: 3,
        p: 1,
    };
    /// Memória usada pela calibração (256 MiB).
    pub const CALIBRATION_M_KIB: u32 = 256 * 1024;
    /// Tetos aceitos ao abrir: perto do que o aplicativo grava (a
    /// calibração usa 256 MiB, t ≤ 16, p = 1). O Argon2 roda antes de a tag
    /// ser conferida; um arquivo alterado não pode pedir mais que isso.
    pub const MAX_M_KIB: u32 = 1024 * 1024;
    pub const MAX_T: u32 = 16;
    pub const MAX_P: u32 = 4;

    /// Recusa parâmetros abaixo do mínimo ou acima dos limites (proteção
    /// contra arquivo alterado para gastar memória/tempo sem fim).
    pub fn validate(&self) -> Result<(), CryptoError> {
        let ok = (Self::FLOOR.m_kib..=Self::MAX_M_KIB).contains(&self.m_kib)
            && (Self::FLOOR.t..=Self::MAX_T).contains(&self.t)
            && (1..=Self::MAX_P).contains(&self.p);
        if ok {
            Ok(())
        } else {
            Err(CryptoError::KdfParams(format!(
                "m={} KiB, t={}, p={} fora dos limites (mínimo {} KiB, t={})",
                self.m_kib,
                self.t,
                self.p,
                Self::FLOOR.m_kib,
                Self::FLOOR.t
            )))
        }
    }

    /// Calibra neste computador: 256 MiB e o número de passadas que leva
    /// cerca de `target` (mínimo 3, máximo 16). Medido, nunca estimado.
    pub fn calibrate(target: Duration) -> Result<(Self, Duration), CryptoError> {
        let probe = Self {
            m_kib: Self::CALIBRATION_M_KIB,
            t: 1,
            p: 1,
        };
        let salt = [0x5au8; SALT_LEN];
        let started = Instant::now();
        let _ = argon2_raw(b"calibracao", &salt, probe)?;
        let one = started.elapsed().max(Duration::from_millis(1));
        let t = (target.as_secs_f64() / one.as_secs_f64()).ceil();
        let t = (t as u32).clamp(Self::FLOOR.t, 16);
        let params = Self {
            m_kib: Self::CALIBRATION_M_KIB,
            t,
            p: 1,
        };
        Ok((params, one * t))
    }
}

fn argon2_raw(password: &[u8], salt: &[u8], params: KdfParams) -> Result<SecretKey, CryptoError> {
    let p = argon2::Params::new(params.m_kib, params.t, params.p, Some(KEY_LEN))
        .map_err(|e| CryptoError::KdfParams(e.to_string()))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p);
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    a.hash_password_into(password, salt, out.as_mut())
        .map_err(|_| CryptoError::Kdf)?;
    Ok(SecretKey(out))
}

/// KEK = Argon2id(senha, sal, parâmetros). Parâmetros validados antes.
pub fn derive_kek(
    password: &[u8],
    salt: &[u8; SALT_LEN],
    params: KdfParams,
) -> Result<SecretKey, CryptoError> {
    params.validate()?;
    argon2_raw(password, salt, params)
}

// ------------------------------------------------------ chave de recuperação

const RECOVERY_CHECK_DOMAIN: &[u8] = b"panda-backup/recovery-check/v1\0";
const RECOVERY_CHECK_LEN: usize = 3;
const RECOVERY_CHARS: usize = 56;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Chave de recuperação: 256 bits aleatórios, exibida uma única vez como
/// 56 caracteres base32 (RFC 4648, sem `0`/`1`/`8`/`9`) em 14 grupos de 4,
/// com 24 bits de conferência contra erro de digitação.
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryKey(SecretKey);

impl RecoveryKey {
    pub fn generate() -> Result<Self, CryptoError> {
        SecretKey::generate().map(Self)
    }

    fn check(key: &[u8; KEY_LEN]) -> [u8; RECOVERY_CHECK_LEN] {
        let mut h = blake3::Hasher::new();
        h.update(RECOVERY_CHECK_DOMAIN);
        h.update(key);
        let mut out = [0u8; RECOVERY_CHECK_LEN];
        out.copy_from_slice(&h.finalize().as_bytes()[..RECOVERY_CHECK_LEN]);
        out
    }

    /// Texto para mostrar ao usuário (zerado ao ser descartado).
    pub fn display(&self) -> Zeroizing<String> {
        let mut raw = Zeroizing::new([0u8; KEY_LEN + RECOVERY_CHECK_LEN]);
        raw[..KEY_LEN].copy_from_slice(self.0.bytes());
        raw[KEY_LEN..].copy_from_slice(&Self::check(self.0.bytes()));
        let mut out = Zeroizing::new(String::with_capacity(RECOVERY_CHARS + 13));
        let mut acc: u64 = 0;
        let mut bits = 0u32;
        let mut n = 0usize;
        for b in raw.iter() {
            acc = (acc << 8) | u64::from(*b);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                let idx = ((acc >> bits) & 31) as usize;
                if n > 0 && n.is_multiple_of(4) {
                    out.push('-');
                }
                out.push(char::from(BASE32[idx]));
                n += 1;
            }
        }
        acc.zeroize();
        out
    }

    /// Lê o texto digitado: ignora hífens, espaços e maiúsculas/minúsculas;
    /// confere tamanho, alfabeto e os bits de conferência.
    pub fn parse(text: &str) -> Result<Self, CryptoError> {
        let mut raw = Zeroizing::new(Vec::with_capacity(KEY_LEN + RECOVERY_CHECK_LEN));
        let mut acc: u64 = 0;
        let mut bits = 0u32;
        let mut n = 0usize;
        for c in text.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let u = c.to_ascii_uppercase();
            let v = BASE32
                .iter()
                .position(|b| char::from(*b) == u)
                .ok_or(CryptoError::RecoveryKey("caractere fora do alfabeto"))?;
            n += 1;
            if n > RECOVERY_CHARS {
                return Err(CryptoError::RecoveryKey("comprimento errado"));
            }
            acc = (acc << 5) | v as u64;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                raw.push(((acc >> bits) & 0xff) as u8);
            }
        }
        acc.zeroize();
        if n != RECOVERY_CHARS || raw.len() != KEY_LEN + RECOVERY_CHECK_LEN {
            return Err(CryptoError::RecoveryKey("comprimento errado"));
        }
        let key: [u8; KEY_LEN] = raw[..KEY_LEN]
            .try_into()
            .map_err(|_| CryptoError::RecoveryKey("comprimento errado"))?;
        let key = Zeroizing::new(key);
        if raw[KEY_LEN..] != Self::check(&key) {
            return Err(CryptoError::RecoveryKey(
                "conferência não bate (erro de digitação?)",
            ));
        }
        Ok(Self(SecretKey(key)))
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(<oculta>)")
    }
}

// ---------------------------------------------------- arquivos de acesso (slots)

const SLOT_VERSION: u8 = 1;
const SLOT_HEADER_LEN: usize = 16;
pub const SLOT_LEN: usize = SLOT_HEADER_LEN + SALT_LEN + NONCE_LEN + KEY_LEN + TAG_LEN;
const SLOT_AAD_DOMAIN: &[u8] = b"panda-backup/key-slot/v1\0";
const RECOVERY_KEK_INFO: &[u8] = b"panda-backup/recovery-kek/v1";

/// Tipo de acesso à chave mestra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Password,
    Recovery,
}

impl SlotKind {
    const fn code(self) -> u8 {
        match self {
            Self::Password => 1,
            Self::Recovery => 2,
        }
    }
}

/// Segredo que abre um slot.
pub enum Unlock<'a> {
    Password(&'a [u8]),
    Recovery(&'a RecoveryKey),
}

impl fmt::Debug for Unlock<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password(_) => f.write_str("Unlock::Password(<oculta>)"),
            Self::Recovery(_) => f.write_str("Unlock::Recovery(<oculta>)"),
        }
    }
}

/// Slot: a chave mestra cifrada por uma KEK.
///
/// ```text
/// 0  1  versão (1)        1  1  tipo (1 senha, 2 recuperação)
/// 2  2  reservado (0)     4 12  m_kib, t, p (u32 LE; zero na recuperação)
/// 16 16 sal               32 24 nonce            56 48 chave mestra cifrada + tag
/// ```
///
/// AAD = domínio ‖ bytes 0..32 ‖ `context` (id do repositório): um slot
/// copiado de outro repositório ou com parâmetros alterados não abre.
pub fn wrap_master(
    master: &SecretKey,
    unlock: &Unlock<'_>,
    params: KdfParams,
    context: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut salt = [0u8; SALT_LEN];
    random(&mut salt)?;
    let (kind, params) = match unlock {
        Unlock::Password(_) => {
            params.validate()?;
            (SlotKind::Password, params)
        }
        Unlock::Recovery(_) => (
            SlotKind::Recovery,
            KdfParams {
                m_kib: 0,
                t: 0,
                p: 0,
            },
        ),
    };
    let mut head = Vec::with_capacity(SLOT_LEN);
    head.push(SLOT_VERSION);
    head.push(kind.code());
    head.extend_from_slice(&[0, 0]);
    head.extend_from_slice(&params.m_kib.to_le_bytes());
    head.extend_from_slice(&params.t.to_le_bytes());
    head.extend_from_slice(&params.p.to_le_bytes());
    head.extend_from_slice(&salt);
    let kek = slot_kek(unlock, &salt, params)?;
    let aad = slot_aad(&head, context);
    let sealed = seal(&kek, &aad, master.bytes())?;
    head.extend_from_slice(&sealed);
    Ok(head)
}

fn slot_kek(
    unlock: &Unlock<'_>,
    salt: &[u8; SALT_LEN],
    params: KdfParams,
) -> Result<SecretKey, CryptoError> {
    match unlock {
        Unlock::Password(pw) => derive_kek(pw, salt, params),
        Unlock::Recovery(rk) => {
            let hk = Hkdf::<Sha256>::new(Some(salt), rk.0.bytes());
            let mut out = Zeroizing::new([0u8; KEY_LEN]);
            let _ = hk.expand(RECOVERY_KEK_INFO, out.as_mut());
            Ok(SecretKey(out))
        }
    }
}

fn slot_aad(head: &[u8], context: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(SLOT_AAD_DOMAIN.len() + head.len() + context.len());
    aad.extend_from_slice(SLOT_AAD_DOMAIN);
    aad.extend_from_slice(head);
    aad.extend_from_slice(context);
    aad
}

/// Lê o cabeçalho de um slot (tipo e parâmetros) sem abri-lo.
pub fn slot_info(slot: &[u8]) -> Result<(SlotKind, KdfParams), CryptoError> {
    if slot.len() != SLOT_LEN {
        return Err(CryptoError::Format("arquivo de acesso"));
    }
    if slot[0] != SLOT_VERSION {
        return Err(CryptoError::UnsupportedVersion {
            what: "arquivo de acesso",
            version: u16::from(slot[0]),
        });
    }
    if slot[2..4] != [0, 0] {
        return Err(CryptoError::Format("arquivo de acesso"));
    }
    let u = |i: usize| u32::from_le_bytes([slot[i], slot[i + 1], slot[i + 2], slot[i + 3]]);
    let params = KdfParams {
        m_kib: u(4),
        t: u(8),
        p: u(12),
    };
    let kind = match slot[1] {
        1 => {
            params.validate()?;
            SlotKind::Password
        }
        2 if params.m_kib == 0 && params.t == 0 && params.p == 0 => SlotKind::Recovery,
        _ => return Err(CryptoError::Format("arquivo de acesso")),
    };
    Ok((kind, params))
}

/// Abre um slot e devolve a chave mestra. Senha/chave errada ou slot
/// alterado → [`CryptoError::Auth`].
pub fn unwrap_master(
    slot: &[u8],
    unlock: &Unlock<'_>,
    context: &[u8],
) -> Result<SecretKey, CryptoError> {
    let (kind, params) = slot_info(slot)?;
    let expected = match unlock {
        Unlock::Password(_) => SlotKind::Password,
        Unlock::Recovery(_) => SlotKind::Recovery,
    };
    if kind != expected {
        return Err(CryptoError::Format("arquivo de acesso"));
    }
    let salt: [u8; SALT_LEN] = slot[SLOT_HEADER_LEN..SLOT_HEADER_LEN + SALT_LEN]
        .try_into()
        .map_err(|_| CryptoError::Format("arquivo de acesso"))?;
    let kek = slot_kek(unlock, &salt, params)?;
    let head = &slot[..SLOT_HEADER_LEN + SALT_LEN];
    let plain = open(
        &kek,
        &slot_aad(head, context),
        &slot[SLOT_HEADER_LEN + SALT_LEN..],
    )?;
    SecretKey::from_bytes(&plain).ok_or(CryptoError::Auth)
}

// ------------------------------------------------------------------ keyset

const KEYSET_VERSION: u16 = 1;
const KEYSET_WRAP_INFO: &[u8] = b"panda-backup/keyset-wrap/v1";
const KEYSET_AAD_DOMAIN: &[u8] = b"panda-backup/keyset/v1\0";
const MAX_DATA_KEYS: usize = 1024;

/// Chaves do repositório, todas aleatórias e independentes. Guardadas só
/// cifradas pela chave mestra.
#[derive(Clone, PartialEq, Eq)]
pub struct Keyset {
    /// Identificador de pedaço (HMAC) e semente da divisão.
    pub index: SecretKey,
    /// Manifests, commits e journal.
    pub metadata: SecretKey,
    /// Chaves de conteúdo por id (rotação: novas gravações usam a atual,
    /// as antigas continuam lendo).
    data: Vec<(u32, SecretKey)>,
    current: u32,
}

impl fmt::Debug for Keyset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Keyset(<ocultas>, {} chave(s) de dados, atual {})",
            self.data.len(),
            self.current
        )
    }
}

impl Keyset {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            index: SecretKey::generate()?,
            metadata: SecretKey::generate()?,
            data: vec![(1, SecretKey::generate()?)],
            current: 1,
        })
    }

    pub fn current_data_key(&self) -> (u32, &SecretKey) {
        let key = self
            .data
            .iter()
            .find(|(id, _)| *id == self.current)
            .map(|(_, k)| k);
        match key {
            Some(k) => (self.current, k),
            // `decode` garante que a atual existe; nunca chega aqui.
            None => (self.data[0].0, &self.data[0].1),
        }
    }

    pub fn data_key(&self, id: u32) -> Option<&SecretKey> {
        self.data.iter().find(|(i, _)| *i == id).map(|(_, k)| k)
    }

    pub fn data_key_ids(&self) -> Vec<u32> {
        self.data.iter().map(|(i, _)| *i).collect()
    }

    /// Rotação: acrescenta uma chave de dados nova e a torna a atual. As
    /// anteriores continuam no keyset para ler o que já foi gravado.
    pub fn rotate_data_key(&mut self) -> Result<u32, CryptoError> {
        if self.data.len() >= MAX_DATA_KEYS {
            return Err(CryptoError::Format("keyset (chaves demais)"));
        }
        let next = self.data.iter().map(|(i, _)| *i).max().unwrap_or(0) + 1;
        self.data.push((next, SecretKey::generate()?));
        self.current = next;
        Ok(next)
    }

    fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(10 + 64 + self.data.len() * 36));
        out.extend_from_slice(&KEYSET_VERSION.to_le_bytes());
        out.extend_from_slice(&self.current.to_le_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        out.extend_from_slice(self.index.bytes());
        out.extend_from_slice(self.metadata.bytes());
        for (id, k) in &self.data {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(k.bytes());
        }
        out
    }

    fn decode(b: &[u8]) -> Result<Self, CryptoError> {
        const BAD: CryptoError = CryptoError::Format("keyset");
        if b.len() < 10 + 2 * KEY_LEN {
            return Err(BAD);
        }
        let version = u16::from_le_bytes([b[0], b[1]]);
        if version != KEYSET_VERSION {
            return Err(CryptoError::UnsupportedVersion {
                what: "keyset",
                version,
            });
        }
        let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let current = u(2);
        let count = u(6) as usize;
        if count == 0 || count > MAX_DATA_KEYS || b.len() != 10 + 2 * KEY_LEN + count * 36 {
            return Err(BAD);
        }
        let index = SecretKey::from_bytes(&b[10..42]).ok_or(BAD)?;
        let metadata = SecretKey::from_bytes(&b[42..74]).ok_or(BAD)?;
        let mut data: Vec<(u32, SecretKey)> = Vec::with_capacity(count);
        for i in 0..count {
            let at = 74 + i * 36;
            let id = u(at);
            if id == 0 || data.iter().any(|(x, _)| *x == id) {
                return Err(BAD);
            }
            data.push((id, SecretKey::from_bytes(&b[at + 4..at + 36]).ok_or(BAD)?));
        }
        if !data.iter().any(|(i, _)| *i == current) {
            return Err(BAD);
        }
        Ok(Self {
            index,
            metadata,
            data,
            current,
        })
    }

    fn aad(context: &[u8]) -> Vec<u8> {
        let mut aad = KEYSET_AAD_DOMAIN.to_vec();
        aad.extend_from_slice(context);
        aad
    }

    /// Cifra o keyset com uma subchave da chave mestra. `context` liga o
    /// keyset ao repositório (id e hash do cabeçalho).
    pub fn seal(&self, master: &SecretKey, context: &[u8]) -> Result<Vec<u8>, CryptoError> {
        seal(
            &master.subkey(KEYSET_WRAP_INFO),
            &Self::aad(context),
            &self.encode(),
        )
    }

    pub fn open(master: &SecretKey, sealed: &[u8], context: &[u8]) -> Result<Self, CryptoError> {
        let plain = open(
            &master.subkey(KEYSET_WRAP_INFO),
            &Self::aad(context),
            sealed,
        )?;
        Self::decode(&plain)
    }
}

#[cfg(test)]
mod tests;
