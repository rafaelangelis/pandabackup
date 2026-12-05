use super::*;
use std::collections::HashSet;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn key(b: u8) -> SecretKey {
    SecretKey::from_bytes(&[b; KEY_LEN]).unwrap()
}

/// Vetor A.3.1 do draft-irtf-cfrg-xchacha-03 (conferido também com a
/// libsodium pelo PyNaCl 1.6.2).
#[test]
fn xchacha20poly1305_matches_the_published_vector() {
    let k = SecretKey::from_bytes(&hex(
        "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f",
    ))
    .unwrap();
    let nonce: [u8; NONCE_LEN] = hex("404142434445464748494a4b4c4d4e4f5051525354555657")
        .try_into()
        .unwrap();
    let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let sealed = seal_with_nonce(&k, &nonce, &aad, pt).unwrap();
    let expected = "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b4522f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff921f9664c97637da9768812f615c68b13b52ec0875924c1c7987947deafd8780acf49";
    assert_eq!(to_hex(&sealed[NONCE_LEN..]), expected);
    assert_eq!(&sealed[..NONCE_LEN], &nonce);
    assert_eq!(open(&k, &aad, &sealed).unwrap().as_slice(), pt);
}

/// RFC 5869, caso de teste 1 (conferido com o `hmac` do Python).
#[test]
fn hkdf_sha256_matches_rfc5869() {
    let hk = Hkdf::<Sha256>::new(Some(&hex("000102030405060708090a0b0c")), &[0x0b; 22]);
    let mut okm = [0u8; 42];
    hk.expand(&hex("f0f1f2f3f4f5f6f7f8f9"), &mut okm).unwrap();
    assert_eq!(
        to_hex(&okm),
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
    );
}

/// Argon2id com os parâmetros mínimos (64 MiB, t = 3, p = 1), conferido
/// com a libsodium (PyNaCl 1.6.2, `nacl.pwhash.argon2id.kdf`).
#[test]
fn argon2id_matches_libsodium() {
    let kek = derive_kek(b"senha de teste", &[0x5a; SALT_LEN], KdfParams::FLOOR).unwrap();
    assert_eq!(
        to_hex(kek.bytes()),
        "b254e4c2487ae9c842b49d34b4048b52004513902bb47a87fba7ee4f643ce2e8"
    );
}

#[test]
fn subkeys_are_deterministic_and_separated_by_purpose() {
    let m = key(9);
    assert_eq!(m.subkey(b"a"), m.subkey(b"a"));
    assert_ne!(m.subkey(b"a"), m.subkey(b"b"));
    assert_ne!(m.subkey(b"a"), key(8).subkey(b"a"));
    assert_ne!(m.subkey(b"a").bytes(), m.bytes());
}

#[test]
fn seal_open_rejects_any_change_wrong_key_and_wrong_context() {
    let k = key(1);
    let sealed = seal(&k, b"ctx", b"conteudo secreto").unwrap();
    assert_eq!(sealed.len(), 16 + AEAD_OVERHEAD);
    assert_eq!(
        open(&k, b"ctx", &sealed).unwrap().as_slice(),
        b"conteudo secreto"
    );
    assert_eq!(open(&k, b"ctx2", &sealed), Err(CryptoError::Auth));
    assert_eq!(open(&key(2), b"ctx", &sealed), Err(CryptoError::Auth));
    for i in 0..sealed.len() {
        for bit in 0..8 {
            let mut b = sealed.clone();
            b[i] ^= 1 << bit;
            assert_eq!(
                open(&k, b"ctx", &b),
                Err(CryptoError::Auth),
                "byte {i} bit {bit}"
            );
        }
    }
    for cut in 0..sealed.len() {
        assert_eq!(open(&k, b"ctx", &sealed[..cut]), Err(CryptoError::Auth));
    }
    let mut longer = sealed.clone();
    longer.push(0);
    assert_eq!(open(&k, b"ctx", &longer), Err(CryptoError::Auth));
}

#[test]
fn every_seal_uses_a_fresh_nonce() {
    let k = key(3);
    let mut seen = HashSet::new();
    let mut cts = HashSet::new();
    for _ in 0..20_000 {
        let s = seal(&k, b"", b"mesmo conteudo").unwrap();
        assert!(seen.insert(nonce_of(&s).unwrap()), "nonce repetido");
        assert!(cts.insert(s), "texto cifrado repetido");
    }
}

#[test]
fn kdf_params_bounds() {
    assert!(KdfParams::FLOOR.validate().is_ok());
    let bad = [
        KdfParams {
            m_kib: 64 * 1024 - 1,
            ..KdfParams::FLOOR
        },
        KdfParams {
            t: 2,
            ..KdfParams::FLOOR
        },
        KdfParams {
            p: 0,
            ..KdfParams::FLOOR
        },
        KdfParams {
            m_kib: KdfParams::MAX_M_KIB + 1,
            ..KdfParams::FLOOR
        },
        KdfParams {
            t: KdfParams::MAX_T + 1,
            ..KdfParams::FLOOR
        },
        KdfParams {
            p: KdfParams::MAX_P + 1,
            ..KdfParams::FLOOR
        },
    ];
    for p in bad {
        assert!(
            matches!(p.validate(), Err(CryptoError::KdfParams(_))),
            "{p:?}"
        );
        assert!(derive_kek(b"x", &[0; SALT_LEN], p).is_err());
    }
}

#[test]
fn recovery_key_text_roundtrip_and_typos() {
    let rk = RecoveryKey::generate().unwrap();
    let text = rk.display();
    assert_eq!(text.len(), 56 + 13);
    assert_eq!(text.split('-').count(), 14);
    assert!(text.split('-').all(|g| g.len() == 4));
    assert_eq!(RecoveryKey::parse(&text).unwrap(), rk);
    let loose = text.replace('-', " ").to_lowercase();
    assert_eq!(RecoveryKey::parse(&loose).unwrap(), rk);
    // Qualquer caractere trocado é recusado (24 bits de conferência).
    let compact: Vec<char> = text.chars().filter(|c| *c != '-').collect();
    for i in 0..compact.len() {
        let mut c = compact.clone();
        c[i] = if c[i] == 'A' { 'B' } else { 'A' };
        let s: String = c.into_iter().collect();
        assert!(RecoveryKey::parse(&s).is_err(), "posição {i}");
    }
    assert!(RecoveryKey::parse(&compact[..55].iter().collect::<String>()).is_err());
    assert!(RecoveryKey::parse(&format!("{}A", text.as_str())).is_err());
    assert!(RecoveryKey::parse(&text.replace(compact[0], "0")).is_err());
    assert!(!format!("{rk:?}").contains(&text[..4]));
}

#[test]
fn recovery_key_last_bit_is_checked() {
    // 35 bytes = 280 bits = 56 caracteres exatos: sem bits de enchimento;
    // o último bit pertence à conferência.
    let rk = RecoveryKey::generate().unwrap();
    let mut s: Vec<char> = rk.display().chars().filter(|c| *c != '-').collect();
    let last = BASE32.iter().position(|b| char::from(*b) == s[55]).unwrap();
    s[55] = char::from(BASE32[last ^ 1]);
    assert!(RecoveryKey::parse(&s.into_iter().collect::<String>()).is_err());
}

#[test]
fn password_slot_opens_only_with_the_right_password_and_context() {
    let master = SecretKey::generate().unwrap();
    let slot = wrap_master(
        &master,
        &Unlock::Password(b"correta"),
        KdfParams::FLOOR,
        b"repo-1",
    )
    .unwrap();
    assert_eq!(slot.len(), SLOT_LEN);
    assert_eq!(
        slot_info(&slot).unwrap(),
        (SlotKind::Password, KdfParams::FLOOR)
    );
    let got = unwrap_master(&slot, &Unlock::Password(b"correta"), b"repo-1").unwrap();
    assert_eq!(got, master);
    assert_eq!(
        unwrap_master(&slot, &Unlock::Password(b"errada"), b"repo-1"),
        Err(CryptoError::Auth)
    );
    assert_eq!(
        unwrap_master(&slot, &Unlock::Password(b"correta"), b"repo-2"),
        Err(CryptoError::Auth)
    );
    // Sal, nonce, cifra e tag alterados.
    for i in [16, 31, 32, 55, 56, 80, SLOT_LEN - 1] {
        let mut b = slot.clone();
        b[i] ^= 1;
        assert_eq!(
            unwrap_master(&b, &Unlock::Password(b"correta"), b"repo-1"),
            Err(CryptoError::Auth),
            "byte {i}"
        );
    }
    // Parâmetros alterados: ou fora dos limites, ou a autenticação falha.
    let mut b = slot.clone();
    b[8] = 4; // t = 4
    assert_eq!(
        unwrap_master(&b, &Unlock::Password(b"correta"), b"repo-1"),
        Err(CryptoError::Auth)
    );
    let mut b = slot.clone();
    b[8] = 1; // t = 1, abaixo do mínimo
    assert!(matches!(slot_info(&b), Err(CryptoError::KdfParams(_))));
    // Dois slots da mesma chave/senha nunca são iguais (sal e nonce novos).
    let again = wrap_master(
        &master,
        &Unlock::Password(b"correta"),
        KdfParams::FLOOR,
        b"repo-1",
    )
    .unwrap();
    assert_ne!(again, slot);
}

#[test]
fn recovery_slot_every_change_is_refused() {
    let master = SecretKey::generate().unwrap();
    let rk = RecoveryKey::generate().unwrap();
    let slot = wrap_master(&master, &Unlock::Recovery(&rk), KdfParams::FLOOR, b"r").unwrap();
    assert_eq!(slot_info(&slot).unwrap().0, SlotKind::Recovery);
    assert_eq!(
        unwrap_master(&slot, &Unlock::Recovery(&rk), b"r").unwrap(),
        master
    );
    let other = RecoveryKey::generate().unwrap();
    assert_eq!(
        unwrap_master(&slot, &Unlock::Recovery(&other), b"r"),
        Err(CryptoError::Auth)
    );
    for i in 0..slot.len() {
        let mut b = slot.clone();
        b[i] ^= 0x10;
        assert!(
            unwrap_master(&b, &Unlock::Recovery(&rk), b"r").is_err(),
            "byte {i}"
        );
    }
    // Senha não abre slot de recuperação (e vice-versa).
    assert!(unwrap_master(&slot, &Unlock::Password(b"x"), b"r").is_err());
    assert!(unwrap_master(&slot[..SLOT_LEN - 1], &Unlock::Recovery(&rk), b"r").is_err());
}

#[test]
fn keyset_roundtrip_rotation_and_binding() {
    let master = SecretKey::generate().unwrap();
    let mut ks = Keyset::generate().unwrap();
    assert_ne!(ks.index, ks.metadata);
    let (id1, k1) = ks.current_data_key();
    let k1 = k1.clone();
    assert_eq!(id1, 1);
    let sealed = ks.seal(&master, b"ctx").unwrap();
    assert_eq!(Keyset::open(&master, &sealed, b"ctx").unwrap(), ks);
    assert_eq!(
        Keyset::open(&master, &sealed, b"outro"),
        Err(CryptoError::Auth)
    );
    assert_eq!(
        Keyset::open(&SecretKey::generate().unwrap(), &sealed, b"ctx"),
        Err(CryptoError::Auth)
    );
    assert_eq!(ks.rotate_data_key().unwrap(), 2);
    let (id2, k2) = ks.current_data_key();
    assert_eq!(id2, 2);
    assert_ne!(*k2, k1);
    assert_eq!(ks.data_key(1), Some(&k1));
    assert_eq!(ks.data_key_ids(), vec![1, 2]);
    let back = Keyset::open(&master, &ks.seal(&master, b"ctx").unwrap(), b"ctx").unwrap();
    assert_eq!(back, ks);
    assert!(!format!("{ks:?}").contains(&to_hex(&k1.bytes()[..4])));
}

#[test]
fn keyset_decode_refuses_malformed_content() {
    let ks = Keyset::generate().unwrap();
    let good = ks.encode().to_vec();
    assert!(Keyset::decode(&good).is_ok());
    let mut v = good.clone();
    v[0] = 2;
    assert!(matches!(
        Keyset::decode(&v),
        Err(CryptoError::UnsupportedVersion { .. })
    ));
    let mut v = good.clone();
    v[2] = 9; // atual inexistente
    assert!(Keyset::decode(&v).is_err());
    let mut v = good.clone();
    v[74] = 0; // id zero
    assert!(Keyset::decode(&v).is_err());
    assert!(Keyset::decode(&good[..good.len() - 1]).is_err());
    let mut v = good.clone();
    v[6] = 0; // nenhuma chave de dados
    assert!(Keyset::decode(&v).is_err());
}

#[test]
fn unlock_debug_never_shows_the_secret() {
    let pw = b"senha-super-secreta-1";
    let shown = format!("{:?}", Unlock::Password(pw));
    assert!(!shown.contains("senha"), "{shown}");
    assert!(!shown.contains("115"), "bytes da senha em {shown}");
    let rk = RecoveryKey::generate().unwrap();
    let shown = format!("{:?}", Unlock::Recovery(&rk));
    assert!(!shown.contains(rk.display().as_str()), "{shown}");
    // Tetos perto do que o aplicativo grava.
    const { assert!(KdfParams::MAX_M_KIB <= 1024 * 1024) };
    const { assert!(KdfParams::MAX_T <= 16 && KdfParams::MAX_P <= 4) };
    const { assert!(KdfParams::CALIBRATION_M_KIB <= KdfParams::MAX_M_KIB) };
}
