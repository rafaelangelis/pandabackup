//! Mutador determinístico do executor estável.
//!
//! Não substitui o fuzzing guiado por cobertura (`fuzz/`, cargo-fuzz): só
//! garante, a cada execução da suíte, que entradas corrompidas de muitos
//! jeitos (bit trocado, cortes, repetições, inteiros nos limites, pedaços
//! de outra entrada válida, marcas de JSON/XML) não derrubam a leitura.
//! Mesma semente → mesmas entradas: uma falha se repete com a semente
//! impressa.

/// xorshift64* (não criptográfico; só para sortear mutações).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Número em `0..n` (`0` se `n == 0`).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    pub fn byte(&mut self) -> u8 {
        self.next_u64().to_le_bytes()[0]
    }
}

/// Trechos que costumam quebrar leitores de JSON, XML, texto e binário.
const TOKENS: &[&[u8]] = &[
    b"\0",
    b"\xff",
    b"\x7f",
    b"\x80",
    b"{",
    b"}",
    b"[",
    b"]",
    b"\"",
    b":",
    b",",
    b"null",
    b"true",
    b"-1",
    b"0",
    b"1e999",
    b"-0.0",
    b"18446744073709551616",
    b"\\u0000",
    b"\\ud800",
    b"<",
    b">",
    b"</",
    b"&amp;",
    b"&#0;",
    b"&#xD800;",
    b"\n",
    b"\r\n",
    b"/",
    b"..",
    b"\x1e",
    b"\xed\xa0\x80",
    b"\xf4\x90\x80\x80",
];

const LIMITS: &[u64] = &[
    0,
    1,
    0x7f,
    0x80,
    0xff,
    0x7fff,
    0xffff,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x1_0000_0000,
    i64::MAX as u64,
    u64::MAX,
];

/// Uma entrada nova a partir de `input`, com 1 a 4 mutações; `other` (outra
/// entrada válida) entra em parte das mutações.
pub fn mutate(rng: &mut Rng, input: &[u8], other: &[u8]) -> Vec<u8> {
    let mut v = input.to_vec();
    for _ in 0..1 + rng.below(4) {
        apply(rng, &mut v, other);
    }
    v
}

fn apply(rng: &mut Rng, v: &mut Vec<u8>, other: &[u8]) {
    let len = v.len();
    match rng.below(10) {
        // Um bit trocado.
        0 if len > 0 => {
            let i = rng.below(len);
            v[i] ^= 1 << rng.below(8);
        }
        // Um byte qualquer.
        1 if len > 0 => {
            let i = rng.below(len);
            v[i] = rng.byte();
        }
        // Um trecho especial inserido.
        2 => {
            let t = TOKENS[rng.below(TOKENS.len())];
            let at = rng.below(len + 1);
            v.splice(at..at, t.iter().copied());
        }
        // Um trecho apagado.
        3 if len > 0 => {
            let a = rng.below(len);
            let n = 1 + rng.below((len - a).min(64));
            v.drain(a..a + n);
        }
        // Um trecho repetido.
        4 if len > 0 => {
            let a = rng.below(len);
            let n = 1 + rng.below((len - a).min(64));
            let piece = v[a..a + n].to_vec();
            let at = rng.below(len + 1);
            v.splice(at..at, piece);
        }
        // Cortado.
        5 => v.truncate(rng.below(len + 1)),
        // Bytes aleatórios no fim.
        6 => {
            for _ in 0..1 + rng.below(32) {
                v.push(rng.byte());
            }
        }
        // Pedaço de outra entrada válida.
        7 if !other.is_empty() => {
            let a = rng.below(other.len());
            let n = 1 + rng.below((other.len() - a).min(256));
            let at = rng.below(len + 1);
            let end = (at + n).min(len);
            v.splice(at..end, other[a..a + n].iter().copied());
        }
        // Inteiro nos limites (2, 4 ou 8 bytes, little-endian).
        8 if len > 0 => {
            let x = LIMITS[rng.below(LIMITS.len())].to_le_bytes();
            let w = [2usize, 4, 8][rng.below(3)];
            let at = rng.below(len);
            for (k, b) in x.iter().take(w).enumerate() {
                if let Some(slot) = v.get_mut(at + k) {
                    *slot = *b;
                }
            }
        }
        // Um dígito ASCII trocado (números em JSON e XML).
        _ => {
            let digits: Vec<usize> = (0..len).filter(|&i| v[i].is_ascii_digit()).collect();
            if !digits.is_empty() {
                let i = digits[rng.below(digits.len())];
                v[i] = b'0' + (rng.byte() % 10);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_inputs() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        let x: Vec<Vec<u8>> = (0..50)
            .map(|_| mutate(&mut a, b"{\"a\":1}", b"<x>"))
            .collect();
        let y: Vec<Vec<u8>> = (0..50)
            .map(|_| mutate(&mut b, b"{\"a\":1}", b"<x>"))
            .collect();
        assert_eq!(x, y);
        assert!(x.iter().any(|m| m.as_slice() != b"{\"a\":1}"));
    }

    #[test]
    fn empty_inputs_are_fine() {
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            let _ = mutate(&mut r, b"", b"");
        }
    }
}
