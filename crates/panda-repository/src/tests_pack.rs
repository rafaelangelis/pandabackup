//! Formatos com pacotes: o formato 4 (Fase 14b) e o 5 (R140) passam pelos
//! mesmos casos (`tests_pack_cases.rs`); os específicos do 5 ficam aqui.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod v4 {
    const FORMAT: u16 = crate::format::REPO_FORMAT_V4;
    include!("tests_pack_cases.rs");
}

mod v5 {
    const FORMAT: u16 = crate::format::REPO_FORMAT_V5;
    include!("tests_pack_cases.rs");
}

mod formato_5 {
    use crate::*;
    use std::collections::BTreeSet;

    const APP: &str = "0.1.0-test";
    const PW: &str = "senha-de-teste-123";
    const P: ChunkParams = ChunkParams {
        min: 4096,
        avg: 16384,
        max: 65536,
    };

    fn new_repo(format_version: u16) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        Repository::init_encrypted_format(
            &root,
            APP,
            P,
            PW.as_bytes(),
            KdfParams::FLOOR,
            format_version,
        )
        .unwrap();
        (dir, root)
    }

    fn open(root: &Path) -> Repository {
        Repository::open_with(root, &Credentials::password(PW))
            .unwrap()
            .0
    }

    fn noise(seed: &[u8], len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        blake3::Hasher::new()
            .update(seed)
            .finalize_xof()
            .fill(&mut out);
        out
    }

    /// Os mesmos arquivos (alguns comprimíveis) em cada repositório.
    fn files() -> Vec<(String, Vec<u8>)> {
        let mut v: Vec<(String, Vec<u8>)> = (0..40)
            .map(|i| {
                (
                    format!("p{i}.bin"),
                    noise(format!("r140-{i}").as_bytes(), 17 + i * 211),
                )
            })
            .collect();
        v.push(("grande.bin".into(), noise(b"r140-grande", 700_000)));
        v.push(("texto.txt".into(), b"linha de texto\n".repeat(5000)));
        v
    }

    /// Faz um backup e devolve, por arquivo, os tamanhos dos pedaços e os
    /// tamanhos guardados (conteúdo cifrado sem o envelope).
    fn backup(root: &Path) -> (Vec<Vec<u32>>, Vec<u64>, Repository, String) {
        let mut repo = open(root);
        let id = uuid::Uuid::new_v4().to_string();
        let mut w = repo.begin_snapshot(&id, APP).unwrap();
        for (n, data) in files() {
            w.add_file(vec![Name::Text(n)], &mut &data[..]).unwrap();
        }
        w.commit().unwrap();
        let (_, m) = repo.read_snapshot(&id).unwrap();
        let mut cuts = Vec::new();
        let mut stored = Vec::new();
        let mut seen = BTreeSet::new();
        for e in m.entries.iter().filter(|e| !e.is_dir()) {
            cuts.push(e.segments.iter().map(|s| s.len).collect());
            for s in &e.segments {
                let oid = Id::parse(&s.object_id).unwrap();
                if seen.insert(oid) {
                    let env = repo.packed_envelope(oid).unwrap();
                    stored.push(env.len() as u64 - envelope::ENC_OVERHEAD);
                }
            }
        }
        (cuts, stored, repo, id)
    }

    #[test]
    fn objects_are_padded_to_padme_sizes_only_in_format_5() {
        let (_d5, r5) = new_repo(format::REPO_FORMAT_V5);
        let (_, stored5, repo5, snap) = backup(&r5);
        // AEAD acrescenta nonce e tag fora do conteúdo: o que sobra é o
        // conteúdo preenchido, sempre no tamanho Padmé.
        assert!(!stored5.is_empty());
        for n in &stored5 {
            assert_eq!(codec::padme(*n), *n, "tamanho {n} fora do Padmé");
        }
        // E tudo volta igual ao original.
        let (_, m) = repo5.read_snapshot(&snap).unwrap();
        let want: std::collections::BTreeMap<_, _> = files().into_iter().collect();
        for e in m.entries.iter().filter(|e| !e.is_dir()) {
            let mut out = Vec::new();
            for s in &e.segments {
                out.extend(
                    repo5
                        .read_object(Id::parse(&s.object_id).unwrap(), s.len)
                        .unwrap(),
                );
            }
            assert_eq!(&out, &want[&e.display_path()], "{}", e.display_path());
        }
        let check = repo5.verify(VerifyLevel::Full).unwrap();
        assert!(check.problems.is_empty(), "{:?}", check.problems);
        // No formato 4 os tamanhos são os exatos (sem preenchimento).
        let (_d4, r4) = new_repo(format::REPO_FORMAT_V4);
        let (_, stored4, _, _) = backup(&r4);
        assert!(stored4.iter().any(|n| codec::padme(*n) != *n));
    }

    #[test]
    fn the_same_files_are_cut_differently_in_each_format_5_repository() {
        let (_d1, r1) = new_repo(format::REPO_FORMAT_V5);
        let (_d2, r2) = new_repo(format::REPO_FORMAT_V5);
        let (c1, _, _, _) = backup(&r1);
        let (c2, _, _, _) = backup(&r2);
        // O arquivo grande tem vários pedaços: as fronteiras dependem da
        // tabela de cada chave.
        let big = |c: &Vec<Vec<u32>>| c.iter().find(|s| s.len() > 3).cloned().unwrap();
        assert_ne!(big(&c1), big(&c2));
        assert_eq!(big(&c1).iter().map(|&n| u64::from(n)).sum::<u64>(), 700_000);
    }

    #[test]
    fn the_codec_must_match_the_format() {
        for (fmt, padded) in [
            (format::REPO_FORMAT_V5, false),
            (format::REPO_FORMAT_V4, true),
        ] {
            let (_d, root) = new_repo(fmt);
            let repo = open(&root);
            let data = noise(b"codec", 5000);
            let id = repo.chunk_id(&data, Id([0; 32]));
            let name = id.to_hex();
            let (codec_id, stored) = if padded {
                codec::encode_padded(&data)
            } else {
                let (c, s) = codec::encode(&data);
                (c, s.into_owned())
            };
            let ks = repo.keyset.as_ref().unwrap();
            let (key_id, key) = ks.current_data_key();
            let (bytes, _) = envelope::seal_encrypted(
                Kind::Object,
                codec_id,
                key_id,
                key,
                &envelope::context(Kind::Object, repo.id(), &name),
                &stored,
            )
            .unwrap();
            // Autêntico (chave e contexto certos), mas com o codec do outro
            // formato: recusado antes de decifrar.
            let err = repo
                .open_record(Kind::Object, &name, &bytes, data.len())
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    RepoError::Envelope(EnvelopeError::UnsupportedCodec { .. })
                ),
                "formato {fmt}: {err:?}"
            );
            // O mesmo com o codec certo abre.
            let (bytes, _) = repo.seal_record(Kind::Object, &name, &data).unwrap();
            assert_eq!(
                repo.open_record(Kind::Object, &name, &bytes, data.len())
                    .unwrap()
                    .0,
                data
            );
        }
    }

    #[test]
    fn the_header_rules_of_format_5() {
        let (_d, root) = new_repo(format::REPO_FORMAT_V5);
        let h = Repository::probe(&root).unwrap();
        assert!(h.validate().is_ok());
        assert!(h.is_encrypted() && h.is_packed() && h.is_padded());
        let mut v5_with_v4_algorithms = h.clone();
        let c = h.algorithms.chunk_params().unwrap();
        v5_with_v4_algorithms.algorithms = format::Algorithms::v4(c.min, c.avg, c.max);
        assert!(v5_with_v4_algorithms.validate().is_err());
        let mut v4_with_v5_algorithms = h.clone();
        v4_with_v5_algorithms.format_version = format::REPO_FORMAT_V4;
        assert!(v4_with_v5_algorithms.validate().is_err());
        let (_d4, r4) = new_repo(format::REPO_FORMAT_V4);
        assert!(!Repository::probe(&r4).unwrap().is_padded());
        // Só 3, 4 e 5 podem ser criados cifrados.
        let d = tempfile::tempdir().unwrap();
        for bad in [1u16, 2, 6] {
            let r = Repository::init_encrypted_format(
                &d.path().join(format!("r{bad}")),
                APP,
                P,
                PW.as_bytes(),
                KdfParams::FLOOR,
                bad,
            );
            assert!(matches!(r, Err(RepoError::UnsupportedNewFormat(_))));
        }
    }
}
