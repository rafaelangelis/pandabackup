//! Formato 3 (Fase 7): compressão, criptografia, senha, chave de
//! recuperação, troca de senha, adulterações e auditoria de nonces.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::collections::HashMap;

const APP: &str = "0.1.0-test";
const PW: &str = "senha-de-teste-123";
const P: ChunkParams = ChunkParams {
    min: 4096,
    avg: 16384,
    max: 65536,
};
const SECRET_MARK: &[u8] = b"MARCADOR-SECRETO-DO-CONTEUDO-7f3a";
const SECRET_NAME: &str = "nome-secreto-do-arquivo-91c2.txt";

fn new_repo_v3() -> (tempfile::TempDir, PathBuf, RecoveryKey) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let (_, rk) =
        Repository::init_encrypted(&root, APP, P, PW.as_bytes(), KdfParams::FLOOR).unwrap();
    (dir, root, rk)
}

fn open_pw(root: &Path, pw: &str) -> Result<Repository, RepoError> {
    Repository::open_with(root, &Credentials::password(pw)).map(|(r, _)| r)
}

fn noise(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed)
        .finalize_xof()
        .fill(&mut out);
    out
}

fn name(s: &str) -> Vec<Name> {
    vec![Name::Text(s.into())]
}

fn backup(repo: &mut Repository, files: &[(&str, &[u8])]) -> (String, CommitOutcome) {
    let id = uuid::Uuid::new_v4().to_string();
    let mut w = repo.begin_snapshot(&id, APP).unwrap();
    for (n, data) in files {
        w.add_file(name(n), &mut &data[..]).unwrap();
    }
    (id, w.commit().unwrap())
}

fn segments(repo: &Repository, snap: &str, file: &str) -> Vec<format::Segment> {
    let (_, m) = repo.read_snapshot(snap).unwrap();
    m.entries
        .iter()
        .find(|e| e.display_path() == file)
        .unwrap()
        .segments
        .clone()
}

fn read_back(repo: &Repository, snap: &str, file: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for s in segments(repo, snap, file) {
        out.extend(
            repo.read_object(Id::parse(&s.object_id).unwrap(), s.len)
                .unwrap(),
        );
    }
    out
}

/// Todos os arquivos (caminho relativo → conteúdo), menos o lock.
fn files(root: &Path) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().unwrap() != LOCK_FILE {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Altera um byte e recalcula o BLAKE3 do envelope: o arquivo continua
/// "íntegro" para quem não tem a chave; só a autenticação pode recusar.
fn tamper_and_rehash(path: &Path, at: usize) {
    let mut b = std::fs::read(path).unwrap();
    let body = b.len() - 32;
    b[at] ^= 0x01;
    let h = blake3::hash(&b[..body]);
    b[body..].copy_from_slice(h.as_bytes());
    std::fs::write(path, b).unwrap();
}

fn compressible(len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut i = 0u64;
    while v.len() < len {
        v.extend_from_slice(format!("linha {i} de um relatório repetitivo;\n").as_bytes());
        i += 1;
    }
    v.truncate(len);
    v
}

#[test]
fn init_creates_format_3_with_keys_and_no_secret_in_clear() {
    let (_d, root, rk) = new_repo_v3();
    let h = Repository::probe(&root).unwrap();
    assert_eq!(h.format_version, 3);
    assert!(h.is_encrypted());
    assert_eq!(h.stability, "experimental-encrypted");
    assert_eq!(h.algorithms.crypto, "xchacha20poly1305");
    assert_eq!(h.algorithms.codec, "zstd-3-if-smaller");
    assert!(h.algorithms.index_key.is_none());
    for f in [KEYSET_FILE, PASSWORD_FILE, RECOVERY_FILE] {
        assert!(root.join(KEYS_DIR).join(f).is_file(), "{f}");
    }
    assert!(!root.join(KEY_FILE).exists(), "formato 3 não tem index.key");
    let all = files(&root);
    let rk_text = rk.display();
    for (path, bytes) in &all {
        assert!(!contains(bytes, PW.as_bytes()), "senha em {path}");
        assert!(
            !contains(bytes, rk_text.as_bytes()),
            "chave de recuperação em {path}"
        );
        assert!(
            !contains(bytes, rk_text.replace('-', "").as_bytes()),
            "chave de recuperação em {path}"
        );
    }
}

#[test]
fn weak_password_and_bad_params_create_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let e = Repository::init_encrypted(&root, APP, P, b"curta", KdfParams::FLOOR).unwrap_err();
    assert_eq!(e.code(), "repo.weak_password");
    let weak = KdfParams {
        t: 1,
        ..KdfParams::FLOOR
    };
    let e = Repository::init_encrypted(&root, APP, P, PW.as_bytes(), weak).unwrap_err();
    assert_eq!(e.code(), "repo.crypto_error");
    assert!(!root.exists());
}

#[test]
fn opening_requires_the_right_secret_and_changes_nothing_when_refused() {
    let (_d, root, rk) = new_repo_v3();
    {
        let mut repo = open_pw(&root, PW).unwrap();
        backup(&mut repo, &[("a.txt", b"conteudo")]);
    }
    let before = files(&root);
    let e = Repository::open(&root).unwrap_err();
    assert_eq!(e.code(), "repo.locked");
    let e = open_pw(&root, "senha-errada-123").unwrap_err();
    assert_eq!(e.code(), "repo.wrong_password");
    let other = RecoveryKey::generate().unwrap();
    let e = Repository::open_with(&root, &Credentials::Recovery(other)).unwrap_err();
    assert_eq!(e.code(), "repo.wrong_recovery_key");
    assert_eq!(files(&root), before, "recusa não pode alterar nada");

    let master = open_pw(&root, PW).unwrap().master_key().unwrap().clone();
    let (repo, _) = Repository::open_with(&root, &Credentials::Recovery(rk)).unwrap();
    assert_eq!(repo.master_key(), Some(&master));
    drop(repo);
    let (repo, _) = Repository::open_with(&root, &Credentials::Master(master)).unwrap();
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    drop(repo);

    let (_d2, root2, _) = new_repo_v3();
    let foreign = open_pw(&root2, PW).unwrap().master_key().unwrap().clone();
    let e = Repository::open_with(&root, &Credentials::Master(foreign)).unwrap_err();
    assert_eq!(e.code(), "repo.remembered_key_rejected");
}

#[test]
fn content_and_names_are_encrypted_compressed_and_restore_byte_for_byte() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let mut text = compressible(300_000);
    text.extend_from_slice(SECRET_MARK);
    let random = noise(b"aleatorio", 200_000);
    let (snap, out) = backup(
        &mut repo,
        &[
            (SECRET_NAME, &text),
            ("aleatorio.bin", &random),
            ("vazio", b""),
        ],
    );
    assert_eq!(read_back(&repo, &snap, SECRET_NAME), text);
    assert_eq!(read_back(&repo, &snap, "aleatorio.bin"), random);
    assert!(read_back(&repo, &snap, "vazio").is_empty());
    assert_eq!(out.new_object_bytes, (text.len() + random.len()) as u64);

    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.format_version, 3);
    assert_eq!(v.referenced_object_bytes, out.new_object_bytes);
    // Texto repetitivo comprime: o disco guarda bem menos que o conteúdo.
    assert!(
        v.referenced_stored_bytes < v.referenced_object_bytes,
        "{v:?}"
    );
    assert!(v.nonces_checked >= v.stored_objects + 2 + 3);
    let quick = repo.verify(VerifyLevel::Quick).unwrap();
    assert!(quick.is_ok(), "{quick:?}");

    drop(repo);
    for (path, bytes) in files(&root) {
        assert!(
            !contains(&bytes, SECRET_MARK),
            "conteúdo em claro em {path}"
        );
        assert!(
            !contains(&bytes, SECRET_NAME.as_bytes()),
            "nome em claro em {path}"
        );
        assert!(!contains(&bytes, b"relat"), "texto em claro em {path}");
    }
}

#[test]
fn same_content_reuses_the_object_after_decrypting_and_comparing() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let data = noise(b"reuso", 150_000);
    let (_, first) = backup(&mut repo, &[("a", &data)]);
    let (snap2, second) = backup(&mut repo, &[("b", &data)]);
    assert_eq!(second.new_objects, 0);
    assert_eq!(second.reused_objects, first.new_objects);
    assert_eq!(read_back(&repo, &snap2, "b"), data);
}

#[test]
fn altered_ciphertext_is_refused_everywhere_and_never_overwritten() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let data = noise(b"alvo", 20_000);
    let (snap, _) = backup(&mut repo, &[("alvo", &data)]);
    let seg = segments(&repo, &snap, "alvo")[0].clone();
    let id = Id::parse(&seg.object_id).unwrap();
    let path = repo.paths().object(id);
    // Um bit no texto cifrado (depois do nonce), com BLAKE3 recalculado.
    tamper_and_rehash(&path, envelope::ENC_PREFIX_LEN + 30);
    let tampered = std::fs::read(&path).unwrap();
    assert_eq!(
        repo.read_object(id, seg.len).unwrap_err().code(),
        "repo.object_corrupt"
    );
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(!v.is_ok());
    assert!(
        v.snapshots[0]
            .problems
            .iter()
            .any(|p| p.code == "object.corrupt"),
        "{v:?}"
    );
    let id2 = uuid::Uuid::new_v4().to_string();
    let mut w = repo.begin_snapshot(&id2, APP).unwrap();
    let e = w.add_file(name("de novo"), &mut &data[..]).unwrap_err();
    assert_eq!(e.code(), "repo.object_corrupt");
    w.abandon().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), tampered, "nunca sobrescrito");

    // Tag, nonce e prefixo (codec/chave) também são autenticados. Cada
    // repositório divide em pontos diferentes: a posição da tag é medida
    // no próprio arquivo (usize::MAX = último byte da tag).
    for at in [envelope::ENC_PREFIX_LEN, 6, 8, usize::MAX] {
        let (_d, root, _) = new_repo_v3();
        let mut repo = open_pw(&root, PW).unwrap();
        let (snap, _) = backup(&mut repo, &[("alvo", &data)]);
        let seg = segments(&repo, &snap, "alvo")[0].clone();
        let id = Id::parse(&seg.object_id).unwrap();
        let file = repo.paths().object(id);
        let at = if at == usize::MAX {
            std::fs::metadata(&file).unwrap().len() as usize - 33
        } else {
            at
        };
        tamper_and_rehash(&file, at);
        assert!(repo.read_object(id, seg.len).is_err(), "byte {at}");
    }
}

#[test]
fn files_moved_between_names_or_repositories_fail_authentication() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let (snap_a, _) = backup(&mut repo, &[("a", &noise(b"a", 9000)[..])]);
    let (snap_b, _) = backup(&mut repo, &[("b", &noise(b"b", 9000)[..])]);
    let sa = segments(&repo, &snap_a, "a")[0].clone();
    let sb = segments(&repo, &snap_b, "b")[0].clone();
    let pa = repo.paths().object(Id::parse(&sa.object_id).unwrap());
    let pb = repo.paths().object(Id::parse(&sb.object_id).unwrap());
    // Objeto válido no lugar de outro: o contexto (nome) não confere.
    std::fs::copy(&pa, &pb).unwrap();
    let e = repo
        .read_object(Id::parse(&sb.object_id).unwrap(), sb.len)
        .unwrap_err();
    // Cada pedaço tem tamanho próprio: se o arquivo copiado é maior que o
    // limite do objeto esperado, é recusado pelo tamanho antes de decifrar
    // (`repo.corrupt`); senão, pela autenticação (`repo.object_corrupt`).
    assert!(
        ["repo.object_corrupt", "repo.corrupt"].contains(&e.code()),
        "{e}"
    );
    assert!(
        repo.verify(VerifyLevel::Full)
            .unwrap()
            .snapshots
            .iter()
            .flat_map(|s| s.problems.iter())
            .any(|p| p.code.starts_with("object."))
    );
    // Commit de um snapshot no lugar do de outro.
    let ca = repo.paths().commit(&snap_a);
    let cb = repo.paths().commit(&snap_b);
    std::fs::copy(&ca, &cb).unwrap();
    assert_eq!(
        repo.read_commit(&snap_b).unwrap_err().code(),
        "repo.auth_failed"
    );
    drop(repo);

    // Commit levado para outro repositório com as mesmas pastas.
    let (_d2, root2, _) = new_repo_v3();
    std::fs::copy(&ca, root2.join(COMMITS_DIR).join(&snap_a)).unwrap();
    let repo2 = open_pw(&root2, PW).unwrap();
    assert_eq!(
        repo2.read_commit(&snap_a).unwrap_err().code(),
        "repo.auth_failed"
    );
}

#[test]
fn manifest_and_commit_tampering_degrade_the_snapshot() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let (snap, out) = backup(&mut repo, &[("x", b"conteudo do x")]);
    let mpath = repo
        .paths()
        .manifest(Id::parse(&out.commit.manifest_id).unwrap());
    let mut b = std::fs::read(&mpath).unwrap();
    // Sem recalcular o BLAKE3: o nome do manifest é o hash, então qualquer
    // alteração aparece como corrupção antes mesmo da autenticação.
    let at = b.len() / 2;
    b[at] ^= 1;
    std::fs::write(&mpath, &b).unwrap();
    let v = repo.verify(VerifyLevel::Quick).unwrap();
    assert_eq!(v.snapshots[0].problems[0].code, "manifest.corrupt");
    tamper_and_rehash(&repo.paths().commit(&snap), envelope::ENC_PREFIX_LEN + 40);
    assert_eq!(
        repo.read_commit(&snap).unwrap_err().code(),
        "repo.auth_failed"
    );
}

#[test]
fn header_tampering_and_downgrade_are_refused() {
    let (_d, root, _) = new_repo_v3();
    let hpath = root.join(HEADER_FILE);
    let original = std::fs::read(&hpath).unwrap();
    let h = Repository::probe(&root).unwrap();

    // Cabeçalho válido, mas diferente (data alterada): o keyset está
    // ligado ao hash do cabeçalho.
    let mut changed = h.clone();
    changed.created_at = "2000-01-01T00:00:00.000000Z".into();
    let (bytes, _) = envelope::seal(Kind::RepoHeader, &to_json(&changed, "c").unwrap());
    std::fs::write(&hpath, bytes).unwrap();
    assert_eq!(open_pw(&root, PW).unwrap_err().code(), "repo.keys_invalid");

    // Rebaixado para "sem criptografia" (formato 2 com o mesmo id).
    let down = RepoHeader {
        format_version: 2,
        stability: format::STABILITY_EXPERIMENTAL.into(),
        algorithms: format::Algorithms::v2(P.min, P.avg, P.max, "ab".repeat(32)),
        ..h.clone()
    };
    let (bytes, _) = envelope::seal(Kind::RepoHeader, &to_json(&down, "c").unwrap());
    std::fs::write(&hpath, bytes).unwrap();
    assert_eq!(
        Repository::open(&root).unwrap_err().code(),
        "repo.downgraded"
    );

    // Formato 3 declarando outro algoritmo: recusado na validação.
    let mut odd = h.clone();
    odd.algorithms.crypto = "none".into();
    let (bytes, _) = envelope::seal(Kind::RepoHeader, &to_json(&odd, "c").unwrap());
    std::fs::write(&hpath, bytes).unwrap();
    assert_eq!(
        open_pw(&root, PW).unwrap_err().code(),
        "repo.invalid_record"
    );

    std::fs::write(&hpath, original).unwrap();
    assert!(open_pw(&root, PW).is_ok());
}

/// Sem catálogo, um atacante pode forjar um repositório formato 2 por cima
/// de um formato 3 (cabeçalho + `index.key` próprios, **com outro id**),
/// para que os próximos backups sejam gravados sem cifra. Recusado pela
/// própria pasta (chaves ou registros cifrados), sem alterar nada.
#[test]
fn forged_unencrypted_header_is_refused_and_changes_nothing() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let data = noise(b"forjado", 100_000);
    let (snap, _) = backup(&mut repo, &[(SECRET_NAME, &data[..])]);
    drop(repo);
    let before = files(&root);

    // Cabeçalho e chave de um formato 2 qualquer (id diferente).
    let other = tempfile::tempdir().unwrap();
    let oroot = other.path().join("r2");
    Repository::init_with(&oroot, APP, NewRepoFormat::V2(P)).unwrap();
    let hpath = root.join(HEADER_FILE);
    let original = std::fs::read(&hpath).unwrap();
    std::fs::copy(oroot.join(HEADER_FILE), &hpath).unwrap();
    std::fs::copy(oroot.join(KEY_FILE), root.join(KEY_FILE)).unwrap();

    let e = Repository::open(&root).unwrap_err();
    assert_eq!(e.code(), "repo.downgraded", "{e}");
    assert!(e.to_string().contains("keys"), "{e}");

    // Mesmo sem a pasta de chaves: os registros cifrados denunciam.
    let keys_away = root.parent().unwrap().join("keys-fora");
    std::fs::rename(root.join(KEYS_DIR), &keys_away).unwrap();
    let e = Repository::open(&root).unwrap_err();
    assert_eq!(e.code(), "repo.downgraded", "{e}");
    // Revisão R45: sem chaves e sem nenhum registro, os objetos cifrados
    // ainda denunciam.
    let away = root.parent().unwrap().join("registros-fora");
    std::fs::create_dir(&away).unwrap();
    for d in ["commits", "journal", "manifests"] {
        if root.join(d).exists() {
            std::fs::rename(root.join(d), away.join(d)).unwrap();
        }
    }
    let e = Repository::open(&root).unwrap_err();
    assert_eq!(e.code(), "repo.downgraded", "{e}");
    assert!(e.to_string().contains("objetos"), "{e}");
    for d in ["commits", "journal", "manifests"] {
        if away.join(d).exists() {
            std::fs::rename(away.join(d), root.join(d)).unwrap();
        }
    }
    std::fs::rename(&keys_away, root.join(KEYS_DIR)).unwrap();

    // Nada foi apagado nem alterado (fora o que o "atacante" gravou), e
    // nenhum arquivo novo apareceu além da chave dele.
    let after = files(&root);
    for (k, v) in &before {
        if k.ends_with(HEADER_FILE) {
            continue;
        }
        assert_eq!(after.get(k), Some(v), "{k} mudou ou sumiu");
    }
    assert_eq!(after.len(), before.len() + 1);

    // Desfeito o ataque, tudo abre e confere.
    std::fs::write(&hpath, original).unwrap();
    std::fs::remove_file(root.join(KEY_FILE)).unwrap();
    let repo = open_pw(&root, PW).unwrap();
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
    assert_eq!(read_back(&repo, &snap, SECRET_NAME), data);
}

#[test]
fn recovery_key_can_be_replaced() {
    let (_d, root, old) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let data = noise(b"rec", 20_000);
    let (snap, _) = backup(&mut repo, &[("r", &data)]);
    drop(repo);
    let before = files(&root);
    let mut repo = open_pw(&root, PW).unwrap();
    let new = RecoveryKey::generate().unwrap();
    repo.replace_recovery_key(&new).unwrap();
    drop(repo);
    let after = files(&root);
    let changed: Vec<&String> = before
        .keys()
        .filter(|k| before.get(*k) != after.get(*k))
        .collect();
    assert_eq!(changed, vec![&format!("{KEYS_DIR}\\{RECOVERY_FILE}")]);
    assert_eq!(
        Repository::open_with(&root, &Credentials::Recovery(old))
            .unwrap_err()
            .code(),
        "repo.wrong_recovery_key"
    );
    let (repo, _) = Repository::open_with(&root, &Credentials::Recovery(new)).unwrap();
    assert_eq!(read_back(&repo, &snap, "r"), data);
    drop(repo);
    assert!(open_pw(&root, PW).is_ok(), "a senha continua valendo");
}

#[test]
fn key_files_missing_altered_or_foreign_are_refused_and_never_recreated() {
    let (_d, root, rk) = new_repo_v3();
    let keys = root.join(KEYS_DIR);
    let (_d2, root2, _) = new_repo_v3();
    for f in [KEYSET_FILE, PASSWORD_FILE] {
        let p = keys.join(f);
        let saved = std::fs::read(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(
            open_pw(&root, PW).unwrap_err().code(),
            "repo.keys_missing",
            "{f}"
        );
        assert!(!p.exists(), "{f} nunca é recriado");
        // Alterado (BLAKE3 recalculado: só a autenticação recusa).
        std::fs::write(&p, &saved).unwrap();
        tamper_and_rehash(&p, saved.len() - 40);
        let code = open_pw(&root, PW).unwrap_err().code();
        assert!(
            code == "repo.keys_invalid" || code == "repo.wrong_password",
            "{f}: {code}"
        );
        // De outro repositório.
        std::fs::copy(root2.join(KEYS_DIR).join(f), &p).unwrap();
        let code = open_pw(&root, PW).unwrap_err().code();
        assert!(
            code == "repo.keys_invalid" || code == "repo.wrong_password",
            "{f}: {code}"
        );
        std::fs::write(&p, &saved).unwrap();
        assert!(open_pw(&root, PW).is_ok());
    }
    // Sem o arquivo da senha, a chave de recuperação ainda abre.
    let p = keys.join(PASSWORD_FILE);
    let saved = std::fs::read(&p).unwrap();
    std::fs::remove_file(&p).unwrap();
    assert!(Repository::open_with(&root, &Credentials::Recovery(rk)).is_ok());
    std::fs::write(&p, saved).unwrap();
}

#[test]
fn changing_the_password_touches_only_the_password_file() {
    let (_d, root, rk) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let data = noise(b"dados", 50_000);
    let (snap, _) = backup(&mut repo, &[("d", &data)]);
    drop(repo);
    let before = files(&root);
    let mut repo = open_pw(&root, PW).unwrap();
    assert_eq!(
        repo.change_password(b"curta", KdfParams::FLOOR)
            .unwrap_err()
            .code(),
        "repo.weak_password"
    );
    repo.change_password(b"senha-nova-456789", KdfParams::FLOOR)
        .unwrap();
    drop(repo);
    let after = files(&root);
    let changed: Vec<&String> = before
        .keys()
        .filter(|k| before.get(*k) != after.get(*k))
        .collect();
    assert_eq!(changed, vec![&format!("{KEYS_DIR}\\{PASSWORD_FILE}")]);
    assert_eq!(before.len(), after.len());
    assert_eq!(
        open_pw(&root, PW).unwrap_err().code(),
        "repo.wrong_password"
    );
    let repo = open_pw(&root, "senha-nova-456789").unwrap();
    assert_eq!(read_back(&repo, &snap, "d"), data);
    assert_eq!(repo.password_kdf_params().unwrap(), KdfParams::FLOOR);
    drop(repo);
    // Esqueceu a senha: a chave de recuperação abre e define outra.
    let (mut repo, _) = Repository::open_with(&root, &Credentials::Recovery(rk)).unwrap();
    repo.change_password(b"terceira-senha-000", KdfParams::FLOOR)
        .unwrap();
    drop(repo);
    assert!(open_pw(&root, "terceira-senha-000").is_ok());
}

#[test]
fn interrupted_init_is_replaced_but_unknown_files_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    // Restos de uma criação interrompida: chaves sem cabeçalho.
    let (_d2, other, _) = new_repo_v3();
    std::fs::create_dir_all(root.join(KEYS_DIR)).unwrap();
    for f in [KEYSET_FILE, PASSWORD_FILE] {
        std::fs::copy(other.join(KEYS_DIR).join(f), root.join(KEYS_DIR).join(f)).unwrap();
    }
    Repository::init_encrypted(&root, APP, P, PW.as_bytes(), KdfParams::FLOOR).unwrap();
    assert!(open_pw(&root, PW).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join(KEYS_DIR)).unwrap();
    std::fs::write(root.join(KEYS_DIR).join("outro.txt"), b"x").unwrap();
    let e = Repository::init_encrypted(&root, APP, P, PW.as_bytes(), KdfParams::FLOOR).unwrap_err();
    assert_eq!(e.code(), "repo.not_empty");
    assert!(root.join(KEYS_DIR).join("outro.txt").exists());
}

#[test]
fn data_key_rotation_keeps_old_objects_readable() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let old = noise(b"antes", 30_000);
    let (s1, _) = backup(&mut repo, &[("antes", &old)]);
    assert_eq!(repo.rotate_data_key_for_tests().unwrap(), 2);
    let new = noise(b"depois", 30_000);
    let (s2, _) = backup(&mut repo, &[("depois", &new)]);
    let key_id = |snap: &str, f: &str| {
        let s = segments(&repo, snap, f)[0].clone();
        let b = std::fs::read(repo.paths().object(Id::parse(&s.object_id).unwrap())).unwrap();
        u32::from_le_bytes([b[8], b[9], b[10], b[11]])
    };
    assert_eq!(key_id(&s1, "antes"), 1);
    assert_eq!(key_id(&s2, "depois"), 2);
    drop(repo);
    let repo = open_pw(&root, PW).unwrap();
    assert_eq!(read_back(&repo, &s1, "antes"), old);
    assert_eq!(read_back(&repo, &s2, "depois"), new);
    assert!(repo.verify(VerifyLevel::Full).unwrap().is_ok());
}

#[test]
fn object_with_wrong_key_slot_or_oversized_content_is_refused() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    let (snap, _) = backup(&mut repo, &[("f", &noise(b"f", 5000)[..])]);
    let seg = segments(&repo, &snap, "f")[0].clone();
    let id = Id::parse(&seg.object_id).unwrap();
    let path = repo.paths().object(id);
    let good = std::fs::read(&path).unwrap();
    // Chave de metadados (id 0) num objeto.
    let mut b = good.clone();
    b[8..12].copy_from_slice(&0u32.to_le_bytes());
    let body = b.len() - 32;
    let h = blake3::hash(&b[..body]);
    b[body..].copy_from_slice(h.as_bytes());
    std::fs::write(&path, &b).unwrap();
    assert!(repo.read_object(id, seg.len).is_err());
    // Conteúdo autêntico, mas que descomprime para mais que o tamanho do
    // pedaço (bomba): recusado sem expandir.
    let (bomb, _) = repo
        .seal_record(Kind::Object, &id.to_hex(), &vec![0u8; 8 * 1024 * 1024])
        .unwrap();
    assert!(bomb.len() < 64 * 1024);
    std::fs::write(&path, &bomb).unwrap();
    assert!(repo.read_object(id, seg.len).is_err());
    // Só um pouco maior que o pedaço também.
    let (over, _) = repo
        .seal_record(Kind::Object, &id.to_hex(), &vec![0u8; seg.len as usize * 2])
        .unwrap();
    std::fs::write(&path, &over).unwrap();
    assert!(repo.read_object(id, seg.len).is_err());
    // Objeto CORRETAMENTE cifrado e autenticado, mas com a chave de
    // metadados (id 0): a regra "objeto só com chave de dados" recusa.
    std::fs::write(&path, &good).unwrap();
    let first = repo.read_object(id, seg.len).unwrap();
    let ks = repo.keyset.as_ref().unwrap();
    let (forged, _) = envelope::seal_encrypted(
        Kind::Object,
        envelope::CODEC_NONE,
        0,
        &ks.metadata,
        &envelope::context(Kind::Object, repo.id(), &id.to_hex()),
        &first,
    )
    .unwrap();
    std::fs::write(&path, &forged).unwrap();
    assert!(repo.read_object(id, seg.len).is_err());
    // A causa é a regra da chave (antes de decifrar), não outra.
    assert!(matches!(
        repo.open_record(Kind::Object, &id.to_hex(), &forged, seg.len as usize),
        Err(RepoError::Envelope(EnvelopeError::UnknownKey(_)))
    ));
    std::fs::write(&path, &good).unwrap();
    assert!(repo.read_object(id, seg.len).is_ok());
}

#[test]
fn nonce_audit_covers_every_encrypted_file_and_finds_repeats() {
    let (_d, root, _) = new_repo_v3();
    let mut repo = open_pw(&root, PW).unwrap();
    for i in 0..5u8 {
        backup(&mut repo, &[("f", &noise(&[i], 70_000)[..])]);
    }
    let a = repo.nonce_audit().unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    // Objetos + 5 manifests + 5 commits + 3 arquivos de chave.
    assert_eq!(a.nonces, v.stored_objects + 5 + 5 + 3);
    assert!(a.duplicates.is_empty() && a.unreadable.is_empty());
    // Mesmo conteúdo cifrado duas vezes nunca repete nonce.
    let (x, _) = repo.seal_record(Kind::Object, "x", b"igual").unwrap();
    let (y, _) = repo.seal_record(Kind::Object, "x", b"igual").unwrap();
    assert_ne!(x, y);
    // A auditoria percebe um nonce repetido (arquivo duplicado sob outro nome).
    let (snap, _) = backup(&mut repo, &[("g", &noise(b"g", 5000)[..])]);
    let id = Id::parse(&segments(&repo, &snap, "g")[0].object_id).unwrap();
    let fake = repo.paths().objects.join("ff").join("f".repeat(64));
    std::fs::create_dir_all(fake.parent().unwrap()).unwrap();
    std::fs::copy(repo.paths().object(id), &fake).unwrap();
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(
        v.problems.iter().any(|p| p.code == "crypto.nonce_reused"),
        "{v:?}"
    );
}

#[test]
fn crash_before_commit_leaves_only_orphans_and_recovers() {
    let (_d, root, _) = new_repo_v3();
    {
        let mut repo = open_pw(&root, PW).unwrap();
        backup(&mut repo, &[("ok", b"concluido")]);
        let id = uuid::Uuid::new_v4().to_string();
        let mut w = repo.begin_snapshot(&id, APP).unwrap();
        w.add_file(name("meio"), &mut &noise(b"m", 40_000)[..])
            .unwrap();
        // Processo "cai": writer descartado sem commit (journal fica).
        std::mem::forget(w);
    }
    let (repo, report) = Repository::open_with(&root, &Credentials::password(PW)).unwrap();
    assert_eq!(report.abandoned.len(), 1);
    let v = repo.verify(VerifyLevel::Full).unwrap();
    assert!(v.is_ok(), "{v:?}");
    assert!(v.orphan_objects > 0);
    let gc = repo.gc_simulate().unwrap();
    assert!(gc.blocked.is_empty());
    assert_eq!(gc.orphan_objects.len() as u64, v.orphan_objects);
}
