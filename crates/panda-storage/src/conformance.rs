//! Suíte de conformidade: o que todo destino precisa cumprir (pasta, SFTP
//! e S3 rodam a mesma suíte).
//!
//! Uso nos testes de cada destino: [`run`] com um destino vazio e
//! acessível. Falha com `panic!` e mensagem dizendo qual regra quebrou.

use crate::{Key, PutOutcome, StorageError, StorageProvider};

fn ok<T>(r: Result<T, StorageError>, what: &str) -> T {
    match r {
        Ok(v) => v,
        Err(e) => panic!("conformidade: {what}: erro inesperado {} ({e})", e.code()),
    }
}

fn key(s: &str) -> Key {
    ok(Key::new(s), "chave de teste")
}

/// Roda todas as regras. `temp_dir` é a pasta de temporários do destino.
pub fn run(p: &dyn StorageProvider, temp_dir: &str) {
    keys_that_could_leave_the_root_are_refused();
    ok(p.check(), "destino acessível");
    let base = format!("conformidade-{}", uuid::Uuid::new_v4().simple());
    let (_, dirs_before) = ok(p.list_root(), "listar raiz");
    assert!(!dirs_before.contains(&base));
    new_files_are_written_verified_and_listed(p, &base);
    existing_files_are_never_overwritten(p, &base);
    replace_is_atomic_and_read_back(p, &base);
    missing_items_and_limits(p, &base);
    only_own_temporaries_are_cleaned(p, &base, temp_dir);
    lock_is_exclusive(p, &base);
}

fn keys_that_could_leave_the_root_are_refused() {
    for bad in [
        "",
        "..",
        "a/../b",
        "/a",
        "a/",
        "a//b",
        "C:",
        "c:/x",
        r"a\b",
        "a/./b",
        "a b",
        "a/b/c/d/e",
        "\u{e9}",
    ] {
        assert!(
            matches!(Key::new(bad), Err(StorageError::InvalidKey(_))),
            "conformidade: chave {bad:?} deveria ser recusada"
        );
    }
    for good in [
        "objects/ab/abcdef",
        "commits/0f9e-x",
        "PANDA-REPOSITORY",
        "keys/keyset",
    ] {
        assert!(
            Key::new(good).is_ok(),
            "conformidade: chave {good:?} deveria valer"
        );
    }
}

fn new_files_are_written_verified_and_listed(p: &dyn StorageProvider, base: &str) {
    let data: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let k = key(&format!("{base}/objetos/ab/arquivo-1"));
    assert_eq!(ok(p.put_new(&k, &data), "gravar novo"), PutOutcome::Created);
    assert_eq!(ok(p.head(&k), "tamanho"), Some(data.len() as u64));
    assert!(
        ok(p.get(&k, 4 * 1024 * 1024), "ler") == data,
        "conformidade: conteúdo relido difere"
    );
    let listed = ok(p.list(&key(&format!("{base}/objetos/ab"))), "listar");
    assert_eq!(listed.len(), 1, "conformidade: listagem {listed:?}");
    assert_eq!(listed[0].name, "arquivo-1");
    assert_eq!(listed[0].size, data.len() as u64);
    let dirs = ok(
        p.list_dirs(&key(&format!("{base}/objetos"))),
        "listar pastas",
    );
    assert_eq!(dirs, vec!["ab".to_owned()]);
    if !p.has_directories() {
        // S3: pastas vazias não existem; criar pasta não faz nada.
        ok(
            p.ensure_dir(&key(&format!("{base}/objetos/vazia"))),
            "criar pasta",
        );
        assert!(ok(p.list(&key(&format!("{base}/objetos"))), "listar").is_empty());
        return;
    }
    // Pasta vazia criada explicitamente aparece na listagem de pastas.
    ok(
        p.ensure_dir(&key(&format!("{base}/objetos/vazia"))),
        "criar pasta",
    );
    ok(
        p.ensure_dir(&key(&format!("{base}/objetos/vazia"))),
        "criar pasta de novo",
    );
    let dirs = ok(
        p.list_dirs(&key(&format!("{base}/objetos"))),
        "listar pastas",
    );
    assert_eq!(dirs, vec!["ab".to_owned(), "vazia".to_owned()]);
    // Pastas não aparecem como arquivos.
    assert!(ok(p.list(&key(&format!("{base}/objetos"))), "listar").is_empty());
}

fn existing_files_are_never_overwritten(p: &dyn StorageProvider, base: &str) {
    let k = key(&format!("{base}/imutavel"));
    assert_eq!(
        ok(p.put_new(&k, b"original"), "gravar"),
        PutOutcome::Created
    );
    // Envio retomado: mesmo conteúdo.
    assert_eq!(
        ok(p.put_new(&k, b"original"), "regravar igual"),
        PutOutcome::AlreadyIdentical
    );
    // Mesmo tamanho, conteúdo diferente; e tamanho diferente.
    for other in [&b"ORIGINAL"[..], &b"outro conteudo maior"[..]] {
        match p.put_new(&k, other) {
            Err(StorageError::Conflict(_)) => {}
            r => {
                panic!("conformidade: sobrescrita de arquivo existente deveria ser conflito: {r:?}")
            }
        }
    }
    assert_eq!(
        ok(p.get(&k, 1024), "ler"),
        b"original",
        "conformidade: arquivo foi alterado"
    );
}

fn replace_is_atomic_and_read_back(p: &dyn StorageProvider, base: &str) {
    let k = key(&format!("{base}/chaves/fatia"));
    ok(p.put_replace(&k, b"versao-1"), "criar mutável");
    ok(p.put_replace(&k, b"versao-2-mais-longa"), "substituir");
    assert_eq!(ok(p.get(&k, 1024), "ler"), b"versao-2-mais-longa");
    ok(p.put_replace(&k, b"v3"), "substituir por menor");
    assert_eq!(ok(p.get(&k, 1024), "ler"), b"v3");
}

fn missing_items_and_limits(p: &dyn StorageProvider, base: &str) {
    let missing = key(&format!("{base}/nao-existe"));
    assert_eq!(ok(p.head(&missing), "tamanho de inexistente"), None);
    match p.get(&missing, 1024) {
        Err(StorageError::NotFound(_)) => {}
        r => panic!("conformidade: ler inexistente deveria ser NotFound: {r:?}"),
    }
    assert!(
        ok(
            p.list(&key(&format!("{base}/pasta-inexistente"))),
            "listar inexistente"
        )
        .is_empty()
    );
    let k = key(&format!("{base}/grande"));
    ok(p.put_new(&k, &[7u8; 4096]), "gravar");
    match p.get(&k, 100) {
        Err(StorageError::TooLarge(..)) => {}
        r => panic!("conformidade: leitura acima do limite deveria ser recusada: {r:?}"),
    }
}

fn only_own_temporaries_are_cleaned(p: &dyn StorageProvider, base: &str, temp_dir: &str) {
    // Um arquivo qualquer na pasta de temporários (não é do envio).
    let foreign = key(&format!("{temp_dir}/{base}-de-outro.tmp"));
    ok(p.put_new(&foreign, b"nao apagar"), "gravar arquivo alheio");
    ok(p.clean_temp(), "limpar temporários");
    assert_eq!(
        ok(p.head(&foreign), "arquivo alheio"),
        Some(10),
        "conformidade: a limpeza apagou um arquivo que não era temporário do envio"
    );
    // Gravações completas não deixam temporários.
    assert_eq!(ok(p.clean_temp(), "limpar de novo"), 0);
}

fn lock_is_exclusive(p: &dyn StorageProvider, base: &str) {
    let k = key(&format!("{base}/reserva.lock"));
    let first = ok(p.lock(&k), "reservar");
    match p.lock(&k) {
        Err(StorageError::Busy) => {}
        r => panic!("conformidade: segunda reserva deveria falhar como Busy: {r:?}"),
    }
    drop(first);
    drop(ok(p.lock(&k), "reservar depois de liberar"));
}
