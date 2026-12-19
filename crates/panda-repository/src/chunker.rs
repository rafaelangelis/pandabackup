//! Repositório formato 2 (Fase 6): divisão do conteúdo por FastCDC 2020 e
//! identificador de pedaço por HMAC-SHA-256 com a chave do repositório.
//!
//! - **Divisão:** só a função de corte (`cut_gear`) e a escolha de máscaras
//!   vêm do crate `fastcdc` (versão fixada); a leitura é feita aqui, com
//!   buffer do tamanho máximo do pedaço (memória limitada). Cada entrada da
//!   tabela GEAR recebe um XOR com uma semente derivada da chave do
//!   repositório: as fronteiras dependem da chave, mas a sequência de
//!   tamanhos ainda pode reconhecer conteúdo conhecido (RISKS R43).
//!   **Formato 5** (R140): a tabela inteira (256 entradas de 64 bits) sai
//!   de um HMAC da chave, entrada por entrada; não há tabela pública nem
//!   semente de 64 bits para recuperar. Fronteiras fixadas por teste
//!   "golden".
//! - **Identificador:** `HMAC-SHA-256(chave, DOMAIN || pedaço)`, 32 bytes,
//!   sem truncamento. Não é o hash público do conteúdo; repositórios
//!   diferentes têm chaves diferentes.

use fastcdc::v2020::{Normalization, cut_gear, get_gear_with_seed, select_masks};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::borrow::Cow;
use std::io::Read;
use zeroize::Zeroizing;

use crate::envelope::Id;

/// Separação de domínio do identificador de pedaço.
const CHUNK_DOMAIN: &[u8] = b"panda-backup/chunk-id/v1\0";
/// Separação de domínio da semente da divisão.
const SEED_DOMAIN: &[u8] = b"panda-backup/cdc-seed/v1\0";
/// Separação de domínio da tabela GEAR derivada da chave (formato 5).
const GEAR_DOMAIN: &[u8] = b"panda-backup/cdc-gear/v2\0";
/// Separação de domínio do valor de conferência da chave (cabeçalho).
const CHECK_DOMAIN: &[u8] = b"panda-backup/key-check/v1\0";

pub const KEY_LEN: usize = 32;

/// Tamanhos mínimo, médio e máximo dos pedaços (bytes, pares).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkParams {
    pub min: u32,
    pub avg: u32,
    pub max: u32,
}

impl ChunkParams {
    /// Limites aceitos (os do `fastcdc` 2020, com teto de 8 MiB para manter
    /// a memória e o tamanho dos objetos do formato 1).
    pub fn validate(self) -> Result<(), String> {
        let even =
            self.min.is_multiple_of(2) && self.avg.is_multiple_of(2) && self.max.is_multiple_of(2);
        if !even {
            return Err("tamanhos de pedaço precisam ser pares".into());
        }
        if !(64..=1_048_576).contains(&self.min)
            || !(256..=4_194_304).contains(&self.avg)
            || !(1024..=8 * 1024 * 1024).contains(&self.max)
        {
            return Err("tamanhos de pedaço fora dos limites".into());
        }
        if !(self.min < self.avg && self.avg < self.max) {
            return Err("tamanhos de pedaço fora de ordem (mín < médio < máx)".into());
        }
        Ok(())
    }
}

/// Chave secreta do repositório (256 bits). Apagada da memória ao sair.
pub struct IndexKey(Zeroizing<[u8; KEY_LEN]>);

impl std::fmt::Debug for IndexKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IndexKey(<oculta>)")
    }
}

impl IndexKey {
    /// Chave nova do gerador seguro do sistema.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        getrandom::fill(&mut k[..])?;
        Ok(Self(k))
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(Self(Zeroizing::new(arr)))
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    fn mac(&self, domain: &[u8], data: &[u8]) -> [u8; 32] {
        // HMAC aceita chave de qualquer tamanho: não falha.
        let Ok(mut m) = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0[..]) else {
            unreachable!("HMAC aceita qualquer tamanho de chave")
        };
        m.update(domain);
        m.update(data);
        m.finalize().into_bytes().into()
    }

    /// Identificador do pedaço.
    pub fn chunk_id(&self, data: &[u8]) -> Id {
        Id(self.mac(CHUNK_DOMAIN, data))
    }

    /// Valor guardado no cabeçalho para reconhecer a chave certa (não
    /// revela a chave).
    pub fn check_value(&self) -> String {
        Id(self.mac(CHECK_DOMAIN, &[])).to_hex()
    }

    /// Semente da tabela GEAR (nunca zero: zero = tabela pública).
    pub fn cdc_seed(&self) -> u64 {
        let m = self.mac(SEED_DOMAIN, &[]);
        let mut b = [0u8; 8];
        b.copy_from_slice(&m[..8]);
        u64::from_le_bytes(b).max(1)
    }

    /// Formato 5: tabela GEAR inteira derivada da chave. Entrada `i` = os
    /// 8 primeiros bytes (LE) de `HMAC(chave, GEAR_DOMAIN ‖ i)`.
    pub fn cdc_gear(&self) -> Vec<u64> {
        (0..=255u8)
            .map(|i| {
                let m = self.mac(GEAR_DOMAIN, &[i]);
                let mut b = [0u8; 8];
                b.copy_from_slice(&m[..8]);
                u64::from_le_bytes(b)
            })
            .collect()
    }
}

/// Divisor de conteúdo de um repositório (parâmetros + tabela com a semente).
#[derive(Clone)]
pub struct Chunker {
    params: ChunkParams,
    mask_s: u64,
    mask_l: u64,
    gear: Cow<'static, [u64]>,
    gear_ls: Cow<'static, [u64]>,
}

impl std::fmt::Debug for Chunker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chunker")
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

impl Chunker {
    /// `params` precisa ter passado por [`ChunkParams::validate`].
    pub fn new(params: ChunkParams, seed: u64) -> Self {
        let (mask_s, mask_l) = select_masks(params.avg as usize, Normalization::Level1);
        let (gear, gear_ls) = get_gear_with_seed(seed);
        Self {
            params,
            mask_s,
            mask_l,
            gear,
            gear_ls,
        }
    }

    /// Formato 5: tabela GEAR própria ([`IndexKey::cdc_gear`]). A segunda
    /// tabela do FastCDC 2020 é a primeira deslocada de 1 bit, como no
    /// `fastcdc` (`GEAR_LS[i] = GEAR[i] << 1`).
    pub fn with_gear(params: ChunkParams, gear: Vec<u64>) -> Self {
        assert_eq!(gear.len(), 256, "tabela GEAR com 256 entradas");
        let (mask_s, mask_l) = select_masks(params.avg as usize, Normalization::Level1);
        let gear_ls: Vec<u64> = gear.iter().map(|g| g << 1).collect();
        Self {
            params,
            mask_s,
            mask_l,
            gear: Cow::Owned(gear),
            gear_ls: Cow::Owned(gear_ls),
        }
    }

    pub fn params(&self) -> ChunkParams {
        self.params
    }

    /// Tamanho do próximo pedaço no começo de `data` (`data` cheio até o
    /// máximo, ou o resto do arquivo).
    pub fn cut(&self, data: &[u8]) -> usize {
        if data.is_empty() {
            return 0;
        }
        let p = self.params;
        let (_, n) = cut_gear(
            data,
            p.min as usize,
            p.avg as usize,
            p.max as usize,
            self.mask_s,
            self.mask_l,
            self.mask_s << 1,
            self.mask_l << 1,
            &self.gear,
            &self.gear_ls,
        );
        // `cut_gear` nunca devolve 0 com dados; por segurança, o resto todo.
        if n == 0 { data.len() } else { n }
    }

    /// Lê `reader` até o fim e entrega cada pedaço a `each`, em ordem. O
    /// buffer tem o tamanho máximo do pedaço. Erro externo = erro de `each`;
    /// interno = falha ao ler a origem.
    pub fn split<E>(
        &self,
        reader: &mut dyn Read,
        buf: &mut Vec<u8>,
        mut each: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<Result<u64, std::io::Error>, E> {
        let max = self.params.max as usize;
        if buf.len() != max {
            *buf = vec![0u8; max];
        }
        let mut len = 0usize;
        let mut eof = false;
        let mut total = 0u64;
        loop {
            while !eof && len < max {
                match reader.read(&mut buf[len..]) {
                    Ok(0) => eof = true,
                    Ok(n) => len += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Ok(Err(e)),
                }
            }
            if len == 0 {
                return Ok(Ok(total));
            }
            let n = self.cut(&buf[..len]);
            each(&buf[..n])?;
            total += n as u64;
            buf.copy_within(n..len, 0);
            len -= n;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Dados pseudoaleatórios determinísticos (BLAKE3 em modo XOF).
    pub(crate) fn noise(seed: &[u8], len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        blake3::Hasher::new()
            .update(seed)
            .finalize_xof()
            .fill(&mut out);
        out
    }

    fn sizes(c: &Chunker, data: &[u8]) -> Vec<usize> {
        let mut v = Vec::new();
        let mut buf = Vec::new();
        c.split::<()>(&mut &data[..], &mut buf, |p| {
            v.push(p.len());
            Ok(())
        })
        .unwrap()
        .unwrap();
        v
    }

    const P: ChunkParams = ChunkParams {
        min: 4096,
        avg: 16384,
        max: 65536,
    };

    #[test]
    fn params_are_checked() {
        assert!(P.validate().is_ok());
        for bad in [
            ChunkParams { min: 4095, ..P },
            ChunkParams { min: 32, ..P },
            ChunkParams { avg: 4096, ..P },
            ChunkParams {
                max: 16 * 1024 * 1024,
                ..P
            },
            ChunkParams {
                min: 65536,
                avg: 16384,
                max: 131072,
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn chunks_cover_the_input_within_limits() {
        let c = Chunker::new(P, 7);
        let data = noise(b"a", 1_000_003);
        let s = sizes(&c, &data);
        assert_eq!(s.iter().sum::<usize>(), data.len());
        let (last, rest) = s.split_last().unwrap();
        assert!(rest.iter().all(|&n| (4096..=65536).contains(&n)), "{s:?}");
        assert!(*last <= 65536);
        // Vazio: nenhum pedaço. Menor que o mínimo: um pedaço.
        assert!(sizes(&c, &[]).is_empty());
        assert_eq!(sizes(&c, &data[..100]), [100]);
        // Zeros (sem fronteira natural): pedaços do tamanho máximo.
        let z = vec![0u8; 200_000];
        assert_eq!(sizes(&c, &z), [65536, 65536, 65536, 3392]);
    }

    #[test]
    fn reading_in_small_pieces_gives_the_same_chunks() {
        struct Trickle<'a>(&'a [u8]);
        impl Read for Trickle<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = b.len().min(self.0.len()).min(777);
                b[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let c = Chunker::new(P, 7);
        let data = noise(b"b", 500_000);
        let mut v = Vec::new();
        c.split::<()>(&mut Trickle(&data), &mut Vec::new(), |p| {
            v.push(p.len());
            Ok(())
        })
        .unwrap()
        .unwrap();
        assert_eq!(v, sizes(&c, &data));
    }

    #[test]
    fn a_local_change_moves_only_nearby_boundaries() {
        let c = Chunker::new(P, 7);
        let data = noise(b"c", 2_000_000);
        let mut edited = data.clone();
        edited.splice(1_000_000..1_000_000, *b"inserido no meio");
        let a = sizes(&c, &data);
        let b = sizes(&c, &edited);
        // Mesmas fronteiras antes da mudança; depois dela, as fronteiras
        // voltam a coincidir (deslocadas pelos bytes inseridos).
        let cuts = |s: &[usize]| {
            s.iter()
                .scan(0usize, |acc, n| {
                    *acc += n;
                    Some(*acc)
                })
                .collect::<Vec<_>>()
        };
        let (ca, cb) = (cuts(&a), cuts(&b));
        let before: Vec<_> = ca.iter().filter(|&&x| x < 1_000_000).collect();
        assert!(before.iter().all(|x| cb.contains(x)));
        let after_a: Vec<_> = ca
            .iter()
            .filter(|&&x| x > 1_100_000)
            .map(|x| x + 16)
            .collect();
        assert!(after_a.iter().all(|x| cb.contains(x)));
    }

    #[test]
    fn seed_changes_the_boundaries() {
        let data = noise(b"d", 1_000_000);
        assert_ne!(
            sizes(&Chunker::new(P, 7), &data),
            sizes(&Chunker::new(P, 8), &data)
        );
    }

    #[test]
    fn errors_from_the_source_and_from_the_consumer_are_separate() {
        struct Fails;
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disco"))
            }
        }
        let c = Chunker::new(P, 7);
        let r = c.split::<&str>(&mut Fails, &mut Vec::new(), |_| Ok(()));
        assert!(matches!(r, Ok(Err(_))));
        let data = noise(b"e", 100_000);
        let r = c.split::<&str>(&mut &data[..], &mut Vec::new(), |_| Err("repo"));
        assert_eq!(r.unwrap_err(), "repo");
    }

    #[test]
    fn chunk_ids_are_keyed_and_not_the_public_hash() {
        let k1 = IndexKey::from_bytes(&[1u8; 32]).unwrap();
        let k2 = IndexKey::from_bytes(&[2u8; 32]).unwrap();
        let data = b"conteudo";
        assert_eq!(k1.chunk_id(data), k1.chunk_id(data));
        assert_ne!(k1.chunk_id(data), k2.chunk_id(data));
        assert_ne!(k1.chunk_id(data).0, *blake3::hash(data).as_bytes());
        assert_ne!(k1.chunk_id(b"conteudO"), k1.chunk_id(data));
        assert_ne!(k1.check_value(), k2.check_value());
        assert_ne!(k1.cdc_seed(), k2.cdc_seed());
        assert_eq!(format!("{k1:?}"), "IndexKey(<oculta>)");
        assert!(IndexKey::from_bytes(&[0u8; 31]).is_none());
        let g1 = IndexKey::generate().unwrap();
        let g2 = IndexKey::generate().unwrap();
        assert_ne!(g1.bytes(), g2.bytes());
    }

    /// Golden: fronteiras e identificadores fixados. Se mudar (outra versão
    /// do `fastcdc`, outra semente, outro domínio), repositórios existentes
    /// deixam de reaproveitar pedaços — isso exige novo formato.
    #[test]
    fn golden_boundaries_and_ids() {
        let key = IndexKey::from_bytes(&[7u8; 32]).unwrap();
        let c = Chunker::new(P, key.cdc_seed());
        let data = noise(b"golden", 300_000);
        let s = sizes(&c, &data);
        let first = key.chunk_id(&data[..s[0]]).to_hex();
        assert_eq!(s, GOLDEN_SIZES);
        assert_eq!(key.cdc_seed(), GOLDEN_SEED);
        assert_eq!(first, GOLDEN_ID0);
        assert_eq!(key.check_value(), GOLDEN_CHECK);
        // A tabela pública (semente 0) dá outras fronteiras.
        assert_ne!(sizes(&Chunker::new(P, 0), &data), GOLDEN_SIZES);
    }

    /// Formato 5 (R140): a tabela vem toda da chave. Chaves diferentes dão
    /// tabelas sem nenhuma entrada em comum e fronteiras diferentes; a
    /// tabela não é a pública nem a pública XOR uma semente.
    #[test]
    fn keyed_gear_table_is_independent_of_the_public_one() {
        let k1 = IndexKey::from_bytes(&[7u8; 32]).unwrap();
        let k2 = IndexKey::from_bytes(&[8u8; 32]).unwrap();
        let (g1, g2) = (k1.cdc_gear(), k2.cdc_gear());
        assert_eq!(g1.len(), 256);
        assert_eq!(g1, k1.cdc_gear());
        assert!(g1.iter().zip(&g2).all(|(a, b)| a != b));
        let (public, _) = fastcdc::v2020::get_gear_with_seed(0);
        // Na tabela com semente, `entrada XOR pública` é a mesma em todas;
        // aqui não há um XOR comum.
        let x0 = g1[0] ^ public[0];
        assert!(g1.iter().zip(public.iter()).any(|(a, b)| a ^ b != x0));
        let data = noise(b"golden", 300_000);
        let s1 = sizes(&Chunker::with_gear(P, g1), &data);
        let s2 = sizes(&Chunker::with_gear(P, g2), &data);
        assert_ne!(s1, s2);
        assert_ne!(s1, GOLDEN_SIZES);
        assert_eq!(s1.iter().sum::<usize>(), data.len());
        assert!(
            s1[..s1.len() - 1]
                .iter()
                .all(|&n| (4096..=65536).contains(&n))
        );
    }

    /// Golden do formato 5: tabela e fronteiras fixadas (mudar = outro formato).
    #[test]
    fn golden_keyed_gear() {
        let key = IndexKey::from_bytes(&[7u8; 32]).unwrap();
        let g = key.cdc_gear();
        assert_eq!([g[0], g[1], g[255]], GOLDEN_GEAR);
        let data = noise(b"golden", 300_000);
        assert_eq!(sizes(&Chunker::with_gear(P, g), &data), GOLDEN_GEAR_SIZES);
    }

    /// Conferidos com o `hmac` do Python (fora do Rust).
    const GOLDEN_GEAR: [u64; 3] = [
        5790581441252626125,
        17492441519971370142,
        14913909211335909482,
    ];
    const GOLDEN_GEAR_SIZES: [usize; 15] = [
        20478, 27252, 28461, 20461, 32295, 18021, 17940, 44020, 7599, 19672, 5430, 17830, 9391,
        19755, 11395,
    ];

    const GOLDEN_SIZES: [usize; 16] = [
        24716, 21336, 24536, 10986, 5678, 20797, 9758, 23222, 42702, 8291, 24806, 15731, 17301,
        19169, 20216, 10755,
    ];
    /// Conferidos também com o `hmac` do Python (fora do Rust).
    const GOLDEN_SEED: u64 = 13092037610552256966;
    const GOLDEN_ID0: &str = "1d9ac88802d157e6eafe7039f057d09de7d9bc4cc34d45ffc62407a79eb78b77";
    const GOLDEN_CHECK: &str = "d972d501392b01bddedfda281a188361d2cd25413e35ab3117dabe60198261db";

    /// Vetor conhecido do HMAC-SHA-256 (RFC 4231, caso 2), conferindo a
    /// biblioteca, mais o nosso domínio.
    #[test]
    fn hmac_matches_rfc_4231() {
        let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(b"Jefe").unwrap();
        m.update(b"what do ya want for nothing?");
        let got: [u8; 32] = m.finalize().into_bytes().into();
        assert_eq!(
            Id(got).to_hex(),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }
}
