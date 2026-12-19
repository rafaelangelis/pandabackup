//! Compressão do formato 3 (Fase 7): Zstandard nível 3, guardado
//! comprimido **só** se ficar menor (REPOSITORY_FORMAT §5 e §12).
//! A descompressão tem limite: nunca produz mais que o tamanho esperado
//! (proteção contra "bomba de descompressão").

//!
//! Formato 5 (R140): os objetos são preenchidos antes de cifrar até o
//! tamanho **Padmé** (Nikitin et al., "Reducing Metadata Leakage from
//! Encrypted Files and Communication with PURBs", 2019): conteúdo ‖ 0x80 ‖
//! zeros, com o total arredondado de forma que o tamanho guardado só
//! revela O(log log n) bits. O preenchimento fica dentro da cifra e é
//! conferido na leitura (forma única).

use crate::envelope::{CODEC_NONE, CODEC_NONE_PADME, CODEC_ZSTD, CODEC_ZSTD_PADME};
use std::borrow::Cow;

pub const ZSTD_LEVEL: i32 = 3;

/// Comprime se valer a pena. Devolve o codec e os bytes a cifrar.
pub fn encode(plain: &[u8]) -> (u8, Cow<'_, [u8]>) {
    if plain.is_empty() {
        return (CODEC_NONE, Cow::Borrowed(plain));
    }
    match zstd::bulk::compress(plain, ZSTD_LEVEL) {
        Ok(c) if c.len() < plain.len() => (CODEC_ZSTD, Cow::Owned(c)),
        // Sem ganho (ou falha da biblioteca): guarda sem compressão.
        _ => (CODEC_NONE, Cow::Borrowed(plain)),
    }
}

/// Tamanho Padmé de `len`: `len` arredondado para cima zerando os
/// `E - S` bits de baixo, com `E = ⌊log2 len⌋` e `S = ⌊log2 E⌋ + 1`.
/// Acréscimo máximo de ~1/(2·log2 len) (≤ 12,5%; ~3% para 1 MiB).
pub fn padme(len: u64) -> u64 {
    if len < 2 {
        return len;
    }
    let e = u64::from(63 - len.leading_zeros());
    let s = u64::from(64 - e.leading_zeros());
    let mask = (1u64 << (e - s)) - 1;
    (len + mask) & !mask
}

/// Formato 5: como [`encode`], com o resultado preenchido até o tamanho
/// Padmé de `bytes + 1` (o 0x80 que marca o fim).
pub fn encode_padded(plain: &[u8]) -> (u8, Vec<u8>) {
    let (codec, stored) = encode(plain);
    let total = padme(stored.len() as u64 + 1) as usize;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&stored);
    out.push(0x80);
    out.resize(total, 0);
    let codec = if codec == CODEC_ZSTD {
        CODEC_ZSTD_PADME
    } else {
        CODEC_NONE_PADME
    };
    (codec, out)
}

/// Tira o preenchimento conferindo a forma única (marca 0x80, só zeros
/// depois, total = Padmé exato).
fn unpad(stored: &[u8]) -> Result<&[u8], &'static str> {
    let end = stored
        .iter()
        .rposition(|&b| b != 0)
        .ok_or("preenchimento inválido")?;
    if stored[end] != 0x80 || padme(end as u64 + 1) != stored.len() as u64 {
        return Err("preenchimento inválido");
    }
    Ok(&stored[..end])
}

/// Desfaz o codec. `max_len` limita o resultado; acima disso é erro.
pub fn decode(codec: u8, stored: &[u8], max_len: usize) -> Result<Vec<u8>, &'static str> {
    match codec {
        CODEC_NONE_PADME => decode(CODEC_NONE, unpad(stored)?, max_len),
        CODEC_ZSTD_PADME => decode(CODEC_ZSTD, unpad(stored)?, max_len),
        CODEC_NONE if stored.len() <= max_len => Ok(stored.to_vec()),
        CODEC_NONE => Err("conteúdo maior que o esperado"),
        CODEC_ZSTD => {
            // `decompress` falha se o resultado passar de `max_len`.
            let out = zstd::bulk::decompress(stored, max_len)
                .map_err(|_| "dados comprimidos inválidos ou maiores que o esperado")?;
            if out.len() > max_len {
                return Err("conteúdo maior que o esperado");
            }
            Ok(out)
        }
        _ => Err("codec desconhecido"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_only_when_smaller() {
        let text = b"linha repetida\n".repeat(1000);
        let (codec, stored) = encode(&text);
        assert_eq!(codec, CODEC_ZSTD);
        assert!(stored.len() < text.len() / 10);
        assert_eq!(decode(codec, &stored, text.len()).unwrap(), text);

        let mut noise = vec![0u8; 100_000];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for b in &mut noise {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        let (codec, stored) = encode(&noise);
        assert_eq!(codec, CODEC_NONE);
        assert_eq!(&*stored, &noise[..]);
        assert_eq!(encode(b"").0, CODEC_NONE);
    }

    #[test]
    fn padme_matches_the_paper_and_bounds_the_overhead() {
        // Conferidos com uma implementação independente (Python).
        for (n, want) in [
            (0, 0),
            (1, 1),
            (2, 2),
            (9, 10),
            (100, 104),
            (1000, 1024),
            (1_048_577, 1_081_344),
            (4_194_305, 4_325_376),
        ] {
            assert_eq!(padme(n), want, "padme({n})");
        }
        for n in (2u64..5000).chain([262_145, 1 << 20, (1 << 22) + 1]) {
            let p = padme(n);
            assert!(p >= n);
            // Idempotente e acréscimo dentro de 1/(2·log2 n) + arredondamento.
            assert_eq!(padme(p), p);
            if n >= 256 {
                assert!((p - n) as f64 <= n as f64 / 8.0, "{n} -> {p}");
            }
        }
    }

    #[test]
    fn padded_codec_round_trips_and_has_a_single_form() {
        let text = b"linha repetida\n".repeat(1000);
        let mut noise = vec![0u8; 70_000];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for b in &mut noise {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        for (plain, codec) in [
            (&text[..], CODEC_ZSTD_PADME),
            (&noise[..], CODEC_NONE_PADME),
            (&[0u8; 0][..], CODEC_NONE_PADME),
            (&[0u8; 5][..], CODEC_NONE_PADME),
        ] {
            let (c, stored) = encode_padded(plain);
            assert_eq!(c, codec);
            assert_eq!(stored.len() as u64, padme(stored.len() as u64));
            assert_eq!(decode(c, &stored, plain.len()).unwrap(), plain);
            // Outra forma do mesmo conteúdo é recusada.
            let mut longer = stored.clone();
            longer.push(0);
            assert!(decode(c, &longer, plain.len()).is_err());
            let mut bad = stored.clone();
            let last = bad.len() - 1;
            bad[last] = 1;
            assert!(decode(c, &bad, plain.len()).is_err());
            assert!(decode(c, &vec![0u8; stored.len()], plain.len()).is_err());
        }
        // Sem a marca 0x80 no lugar certo.
        assert!(decode(CODEC_NONE_PADME, &[0x80, 0, 0], 10).is_err());
    }

    #[test]
    fn decompression_is_bounded() {
        // 64 MiB de zeros cabem em poucos KiB: o limite impede expandir.
        let bomb = zstd::bulk::compress(&vec![0u8; 64 * 1024 * 1024], 19).unwrap();
        assert!(bomb.len() < 64 * 1024);
        assert!(decode(CODEC_ZSTD, &bomb, 1024 * 1024).is_err());
        // Logo acima do limite também é recusado (não só bombas enormes).
        let just_over = zstd::bulk::compress(&[0u8; 2000], 3).unwrap();
        assert!(decode(CODEC_ZSTD, &just_over, 1999).is_err());
        assert_eq!(decode(CODEC_ZSTD, &just_over, 2000).unwrap().len(), 2000);
        assert!(decode(CODEC_NONE, &[1, 2, 3], 2).is_err());
        assert!(decode(CODEC_ZSTD, b"nao e zstd", 100).is_err());
        assert!(decode(9, b"x", 100).is_err());
    }
}
