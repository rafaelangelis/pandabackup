//! Compressão do formato 3 (Fase 7): Zstandard nível 3, guardado
//! comprimido **só** se ficar menor (REPOSITORY_FORMAT §5 e §12).
//! A descompressão tem limite: nunca produz mais que o tamanho esperado
//! (proteção contra "bomba de descompressão").

use crate::envelope::{CODEC_NONE, CODEC_ZSTD};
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

/// Desfaz o codec. `max_len` limita o resultado; acima disso é erro.
pub fn decode(codec: u8, stored: &[u8], max_len: usize) -> Result<Vec<u8>, &'static str> {
    match codec {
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
