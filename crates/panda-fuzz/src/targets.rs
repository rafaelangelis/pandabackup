//! Alvos de fuzzing. Cada um recebe bytes quaisquer e só entra em pânico
//! se achar um defeito: pânico do próprio código lido (índice fora do
//! limite, estouro, `unwrap`) ou uma propriedade violada (dado alterado
//! aceito como se fosse o gravado, saída maior que o limite).
//!
//! Os mesmos alvos rodam no executor estável (`cargo test -p panda-fuzz`)
//! e no cargo-fuzz (`fuzz/`).

use panda_agent::child::{CONTROL, parse_control};
use panda_agent::proto::{self, ToClient, ToService};
use panda_crypto::{RecoveryKey, SecretKey};
use panda_fs_windows::identity::FileIdentity;
use panda_fs_windows::token::Sid;
use panda_repository::format::{CommitRecord, Manifest, Name};
use panda_repository::{
    ChunkParams, Credentials, Id, IndexKey, KdfParams, Repository, fuzzing as repo,
};
use panda_storage::fuzzing as storage;
use panda_storage::{S3Target, SftpTarget};

/// Nome e função de cada alvo.
pub type Target = (&'static str, fn(&[u8]));

pub const ALL: &[Target] = &[
    ("repo_record", repo_record),
    ("repo_header", repo_header),
    ("codec", codec),
    ("envelope", envelope),
    ("agent_frame", agent_frame),
    ("agent_control", agent_control),
    ("s3_listing", s3_listing),
    ("text_inputs", text_inputs),
    ("usn_records", usn_records),
    ("repo_pack", repo_pack),
];

/// Limite de descompressão usado no alvo `codec`.
pub const CODEC_MAX: usize = 1 << 16;
/// Prefixo das listagens do S3 nos alvos.
pub const S3_PREFIX: &str = "pasta/";
/// Marca das linhas de controle no alvo `agent_control`.
pub const NONCE: &str = "0f1e2d3c";

// ---------------------------------------------------------------- fixture

const APP: &str = "0.1.0-fuzz";
const PW: &str = "senha-do-fuzzing-123";
const PARAMS: ChunkParams = ChunkParams {
    min: 4096,
    avg: 16384,
    max: 65536,
};

/// Um objeto gravado: arquivo como está no disco e o conteúdo.
pub struct Object {
    pub id: Id,
    pub len: u32,
    pub file: Vec<u8>,
    pub plain: Vec<u8>,
}

/// Um repositório de verdade com um snapshot e os arquivos dele.
pub struct RepoFixture {
    pub repo: Repository,
    /// Formato 3 (cifrado e autenticado)?
    pub encrypted: bool,
    pub snapshot: String,
    pub header: Vec<u8>,
    pub commit: Vec<u8>,
    pub commit_rec: CommitRecord,
    pub manifest_id: Id,
    pub manifest: Vec<u8>,
    pub manifest_rec: Manifest,
    pub objects: Vec<Object>,
    /// `index.key`, `keys/keyset`, `keys/password`, `keys/recovery` (os
    /// que existem no formato).
    pub key_files: Vec<Vec<u8>>,
    /// Formato 4: pacotes e arquivos de `index\` (id, conteúdo).
    pub packs: Vec<(Id, Vec<u8>)>,
    pub index_files: Vec<(Id, Vec<u8>)>,
}

pub struct Fixture {
    _dir: tempfile::TempDir,
    pub repos: Vec<RepoFixture>,
}

impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Object")
            .field("id", &self.id.to_hex())
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for RepoFixture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoFixture")
            .field("encrypted", &self.encrypted)
            .field("snapshot", &self.snapshot)
            .field("objects", &self.objects)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Fixture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fixture")
            .field("repos", &self.repos)
            .finish_non_exhaustive()
    }
}

thread_local! {
    static FIXTURE: Fixture = Fixture::new();
}

/// Usa a fixture desta thread (criada na primeira vez).
pub fn with_fixture<R>(f: impl FnOnce(&Fixture) -> R) -> R {
    FIXTURE.with(f)
}

#[allow(clippy::expect_used)]
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("pasta temporária da fixture");
        let repos = vec![
            build(&dir.path().join("formato2"), 2),
            build(&dir.path().join("formato3"), 3),
            build(&dir.path().join("formato4"), 4),
            build(&dir.path().join("formato5"), 5),
        ];
        Self { _dir: dir, repos }
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) ^ ((i >> 9) as u8))
        .collect()
}

#[allow(clippy::expect_used)]
fn build(root: &std::path::Path, format: u16) -> RepoFixture {
    let encrypted = format >= 3;
    let creds = if encrypted {
        Repository::init_encrypted_format(
            root,
            APP,
            PARAMS,
            PW.as_bytes(),
            KdfParams::FLOOR,
            format,
        )
        .expect("repositório cifrado");
        Credentials::password(PW)
    } else {
        Repository::init(root, APP).expect("repositório");
        Credentials::None
    };
    let (mut repo, _) = Repository::open_with(root, &creds).expect("abrir");
    let snapshot = uuid::Uuid::new_v4().to_string();
    let files: [(&str, Vec<u8>); 4] = [
        ("leia-me.txt", b"conteudo de teste do fuzzing\r\n".to_vec()),
        ("dados.bin", pattern(150_000, 7)),
        ("vazio", Vec::new()),
        ("ação ñ.txt", "texto com acentos: ç ã é".as_bytes().to_vec()),
    ];
    let mut w = repo.begin_snapshot(&snapshot, APP).expect("snapshot");
    for (n, data) in &files {
        w.add_file(vec![Name::Text((*n).into())], &mut data.as_slice())
            .expect("arquivo");
    }
    w.commit().expect("commit");

    let commit_rec = repo.read_commit(&snapshot).expect("commit");
    let (_, manifest_rec) = repo.read_snapshot(&snapshot).expect("snapshot");
    let manifest_id = Id::parse(&commit_rec.manifest_id).expect("id do manifest");
    let paths = repo.paths();
    let read = |p: std::path::PathBuf| std::fs::read(p).expect("arquivo do repositório");
    let mut objects = Vec::new();
    for e in &manifest_rec.entries {
        for s in &e.segments {
            let id = Id::parse(&s.object_id).expect("id do objeto");
            if objects.iter().any(|o: &Object| o.id == id) {
                continue;
            }
            let file = if format >= 4 {
                repo::packed_envelope(&repo, id).expect("pedaço no pacote")
            } else {
                read(paths.object(id))
            };
            objects.push(Object {
                id,
                len: s.len,
                file,
                plain: repo.read_object(id, s.len).expect("objeto"),
            });
        }
    }
    let key_files = [
        root.join(panda_repository::KEY_FILE),
        root.join(panda_repository::KEYS_DIR)
            .join(panda_repository::KEYSET_FILE),
        root.join(panda_repository::KEYS_DIR)
            .join(panda_repository::PASSWORD_FILE),
        root.join(panda_repository::KEYS_DIR)
            .join(panda_repository::RECOVERY_FILE),
    ]
    .into_iter()
    .filter(|p| p.is_file())
    .map(read)
    .collect();
    let list = |dir: std::path::PathBuf| -> Vec<(Id, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Some(id) = p.file_name().and_then(|n| n.to_str()).and_then(Id::parse)
                {
                    out.push((id, read(p)));
                }
            }
        }
        out.sort_by_key(|(id, _)| *id);
        out
    };
    let packs = list(paths.packs.clone());
    let index_files = list(paths.index.clone());
    let header = read(root.join(panda_repository::HEADER_FILE));
    let commit = read(paths.commit(&snapshot));
    let manifest = read(paths.manifest(manifest_id));
    RepoFixture {
        header,
        commit,
        manifest,
        repo,
        encrypted,
        snapshot,
        commit_rec,
        manifest_id,
        manifest_rec,
        objects,
        key_files,
        packs,
        index_files,
    }
}

// ------------------------------------------------------------------ alvos

/// Registros do repositório lidos como a leitura normal faz:
/// `[repositório][tipo][índice] bytes do arquivo`.
///
/// Propriedade: um objeto alterado nunca é aceito com conteúdo diferente
/// do gravado (o identificador é o HMAC do conteúdo, que a mutação não
/// consegue recalcular). No formato 3 (AEAD) o mesmo vale para commit e
/// manifest. No formato 2 eles só têm hash sem chave, que um fuzzer guiado
/// por comparações pode recalcular; o formato protege contra corrupção
/// acidental, não contra adulteração proposital (SECURITY.md §6), e ali
/// só se exige que nada entre em pânico.
pub fn repo_record(data: &[u8]) {
    let [r, k, i, rest @ ..] = data else {
        return;
    };
    with_fixture(|fx| {
        let f = &fx.repos[usize::from(*r) % fx.repos.len()];
        match k % 3 {
            0 => {
                let o = &f.objects[usize::from(*i) % f.objects.len()];
                if let Ok(plain) = repo::object(&f.repo, o.id, o.len, rest) {
                    assert!(
                        plain == o.plain,
                        "objeto alterado aceito com conteúdo diferente do gravado"
                    );
                }
            }
            1 => {
                if let Ok(c) = repo::commit(&f.repo, &f.snapshot, rest) {
                    assert!(
                        !f.encrypted || c == f.commit_rec,
                        "registro de commit alterado aceito no formato autenticado"
                    );
                }
            }
            _ => {
                if let Ok(m) = repo::manifest(&f.repo, f.manifest_id, &f.snapshot, rest) {
                    assert!(
                        !f.encrypted || m == f.manifest_rec,
                        "manifest alterado aceito no formato autenticado"
                    );
                }
            }
        }
    });
}

/// Formato 4: `[tipo][índice] bytes` como pacote (com e sem chave, com o
/// nome do pacote original), como arquivo de `index\` ou (tipo % 3 == 2)
/// como pacote com o nome certo para os bytes, para chegar à leitura da
/// estrutura (revisão R45: um tamanho absurdo derrubava o processo ali).
///
/// Propriedades: um pacote só é aceito (com ou sem chave) se for idêntico
/// ao gravado (o nome é o BLAKE3 do conteúdo); com o nome certo, com a
/// chave, só um pacote gravado é aceito; um arquivo de índice alterado
/// nunca é aceito com conteúdo diferente (AEAD); nada derruba o processo.
pub fn repo_pack(data: &[u8]) {
    let [k, i, rest @ ..] = data else {
        return;
    };
    with_fixture(|fx| {
        let Some(f) = fx.repos.iter().find(|f| !f.packs.is_empty()) else {
            return;
        };
        if k % 3 == 2 {
            let _ = repo::pack_own_name(None, rest);
            if repo::pack_own_name(Some(&f.repo), rest).is_ok() {
                assert!(
                    f.packs.iter().any(|(_, p)| p.as_slice() == rest),
                    "pacote que não foi gravado aceito com chave"
                );
            }
        } else if k % 3 == 0 {
            let (id, original) = &f.packs[usize::from(*i) % f.packs.len()];
            if repo::pack_keyless(&id.to_hex(), rest).is_ok() {
                assert!(
                    rest == original.as_slice(),
                    "pacote alterado aceito sem chave"
                );
            }
            if repo::pack(&f.repo, *id, rest).is_ok() {
                assert!(
                    rest == original.as_slice(),
                    "pacote alterado aceito com chave"
                );
            }
        } else {
            let (id, original) = &f.index_files[usize::from(*i) % f.index_files.len()];
            if let (Ok(got), Ok(want)) = (
                repo::repo_index(&f.repo, *id, rest),
                repo::repo_index(&f.repo, *id, original),
            ) {
                assert!(got == want, "índice alterado aceito com conteúdo diferente");
            }
        }
    });
}

/// Cabeçalho `PANDA-REPOSITORY`.
pub fn repo_header(data: &[u8]) {
    let _ = repo::header(data);
}

/// Descompressão: `[codec] bytes`. A saída nunca passa do limite.
pub fn codec(data: &[u8]) {
    let [c, rest @ ..] = data else {
        return;
    };
    if let Ok(v) = repo::codec(*c, rest, CODEC_MAX) {
        assert!(v.len() <= CODEC_MAX, "descompressão passou do limite");
    }
}

/// Leitores de envelope (claro e cifrado) em todos os tipos.
pub fn envelope(data: &[u8]) {
    repo::envelopes(data);
}

/// Pipe do serviço: quadros vindos de um usuário qualquer da máquina (o
/// serviço roda com mais privilégio que quem conecta).
pub fn agent_frame(data: &[u8]) {
    let mut r = data;
    for _ in 0..8 {
        match proto::read_frame::<ToService>(&mut r) {
            Ok(ToService::Pedido { args, pasta, .. }) => {
                let _ = proto::check_args(&args);
                if let Some(p) = pasta {
                    let _ = proto::check_dir(&p);
                }
            }
            Ok(ToService::Resposta { .. }) => {}
            Err(_) => break,
        }
    }
    let mut r = data;
    for _ in 0..8 {
        if proto::read_frame::<ToClient>(&mut r).is_err() {
            break;
        }
    }
}

/// Linhas de controle na saída de erro do processo filho do serviço: só a
/// marca certa vale.
pub fn agent_control(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mark = format!("{CONTROL}PANDA:{NONCE}:");
    for line in text.lines() {
        if parse_control(line, NONCE).is_some() {
            assert!(line.starts_with(&mark), "linha sem a marca aceita");
        }
    }
}

/// Respostas do S3 e reservas lidas do destino (servidor não confiável).
/// Os nomes listados nunca são vazios nem atravessam pastas.
pub fn s3_listing(data: &[u8]) {
    let _ = storage::lease_owner(data);
    let _ = storage::lease_gone(data);
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some((files, dirs, _, _)) = storage::s3_list(text, S3_PREFIX) {
        for n in files.iter().map(|(n, _)| n).chain(&dirs) {
            assert!(!n.is_empty() && !n.contains('/'), "nome inválido: {n:?}");
        }
    }
    if let Some((names, _)) = storage::s3_versions(text, S3_PREFIX) {
        assert!(names.iter().all(|n| !n.is_empty()), "versão sem nome");
    }
    let _ = storage::s3_error_code(text);
    let _ = storage::http_date(text);
}

/// Textos e chaves digitados ou lidos de arquivos: chave de recuperação,
/// identificadores, endereços de destino, SID.
pub fn text_inputs(data: &[u8]) {
    let _ = SecretKey::from_bytes(data);
    let _ = IndexKey::from_bytes(data);
    let _ = Sid::from_bytes(data);
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = RecoveryKey::parse(text);
    let _ = Id::parse(text);
    let _ = FileIdentity::parse(text);
    let _ = SftpTarget::parse(text);
    let _ = S3Target::parse(text, "us-east-1", None);
    let _ = Sid::parse(text);
}

/// Registros do USN Journal.
pub fn usn_records(data: &[u8]) {
    let _ = panda_fs_windows::usn::fuzz_parse_records(data);
}

// --------------------------------------------------------------- sementes

/// Entradas válidas de cada alvo (o ponto de partida das mutações e o
/// corpus inicial do cargo-fuzz).
pub fn seeds(target: &str) -> Vec<Vec<u8>> {
    match target {
        "repo_record" => with_fixture(|fx| {
            let mut out = Vec::new();
            for (r, f) in fx.repos.iter().enumerate() {
                let r = r as u8;
                for (i, o) in f.objects.iter().enumerate() {
                    out.push([&[r, 0, i as u8][..], &o.file].concat());
                }
                out.push([&[r, 1, 0][..], &f.commit].concat());
                out.push([&[r, 2, 0][..], &f.manifest].concat());
            }
            out
        }),
        "repo_header" => with_fixture(|fx| fx.repos.iter().map(|f| f.header.clone()).collect()),
        "repo_pack" => with_fixture(|fx| {
            let mut out = Vec::new();
            for f in &fx.repos {
                for (i, (_, b)) in f.packs.iter().enumerate() {
                    out.push([&[0, i as u8][..], b].concat());
                }
                for (i, (_, b)) in f.index_files.iter().enumerate() {
                    out.push([&[1, i as u8][..], b].concat());
                }
            }
            out
        }),
        "codec" => {
            let mut out = Vec::new();
            for plain in [
                b"texto que se repete texto que se repete texto".repeat(40),
                pattern(5000, 3),
                Vec::new(),
            ] {
                let (c, stored) = repo::codec_encode(&plain);
                out.push([&[c][..], &stored].concat());
            }
            out
        }
        "envelope" => with_fixture(|fx| {
            let mut out = Vec::new();
            for f in &fx.repos {
                out.push(f.header.clone());
                out.push(f.commit.clone());
                out.push(f.manifest.clone());
                out.extend(f.objects.iter().take(2).map(|o| o.file.clone()));
                out.extend(f.key_files.iter().cloned());
            }
            out
        }),
        "agent_frame" => {
            let mut b = Vec::new();
            let _ = proto::write_frame(
                &mut b,
                &ToService::Pedido {
                    versao: proto::VERSION,
                    args: vec!["snapshot".into(), "list".into(), "--json".into()],
                    pasta: Some(r"C:\Users\fulano\Documentos".into()),
                },
            );
            let _ = proto::write_frame(
                &mut b,
                &ToService::Resposta {
                    texto: "sim".into(),
                },
            );
            let mut c = Vec::new();
            let _ = proto::write_frame(
                &mut c,
                &ToClient::Pergunta {
                    texto: "Senha:".into(),
                    segredo: true,
                },
            );
            let _ = proto::write_frame(&mut c, &ToClient::Fim { codigo: 0 });
            vec![b, c]
        }
        "agent_control" => vec![
            format!("{CONTROL}PANDA:{NONCE}:P1:Senha do repositório:").into_bytes(),
            format!("{CONTROL}PANDA:{NONCE}:P0:Continuar? (s/n)\n{CONTROL}PANDA:{NONCE}:RM")
                .into_bytes(),
            b"linha comum da saida de erro".to_vec(),
        ],
        "s3_listing" => vec![
            format!(
                "<?xml version=\"1.0\"?><ListBucketResult><Name>b</Name><Prefix>{S3_PREFIX}</Prefix>\
<Contents><Key>{S3_PREFIX}a&amp;b.txt</Key><Size>12</Size></Contents>\
<Contents><Key>{S3_PREFIX}c</Key><Size>0</Size></Contents>\
<CommonPrefixes><Prefix>{S3_PREFIX}sub/</Prefix></CommonPrefixes>\
<IsTruncated>true</IsTruncated><NextContinuationToken>tok==</NextContinuationToken></ListBucketResult>"
            )
            .into_bytes(),
            format!(
                "<ListVersionsResult><Version><Key>{S3_PREFIX}x</Key><VersionId>v1</VersionId>\
<IsLatest>true</IsLatest><LastModified>2026-12-10T03:00:00.000Z</LastModified><Size>5</Size></Version>\
<DeleteMarker><Key>{S3_PREFIX}y</Key><VersionId>v2</VersionId><IsLatest>false</IsLatest>\
<LastModified>2026-12-09T03:00:00Z</LastModified></DeleteMarker>\
<IsTruncated>true</IsTruncated><NextKeyMarker>{S3_PREFIX}y</NextKeyMarker>\
<NextVersionIdMarker>v2</NextVersionIdMarker></ListVersionsResult>"
            )
            .into_bytes(),
            b"<Error><Code>AccessDenied</Code><Message>x</Message></Error>".to_vec(),
            b"Wed, 10 Dec 2026 03:00:00 GMT".to_vec(),
            b"PANDA-LEASE-1\nabc\nPC\n0123456789abcdef\n4242\n".to_vec(),
        ],
        "text_inputs" => {
            let mut out = vec![
                b"fulano@servidor.exemplo:2222/backups/pc".to_vec(),
                b"sftp://[::1]:22/x".to_vec(),
                b"https://s3.us-east-1.amazonaws.com/meu-bucket/prefixo".to_vec(),
                b"http://127.0.0.1:9000/b".to_vec(),
                b"S-1-5-21-1004336348-1177238915-682003330-1001".to_vec(),
                b"00000000deadbeef:000000000000000000000000000004d2".to_vec(),
                vec![0x5a; 32],
                vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0],
            ];
            if let Ok(k) = RecoveryKey::generate() {
                out.push(k.display().as_bytes().to_vec());
            }
            out.push(Id([7; 32]).to_hex().into_bytes());
            out
        }
        "usn_records" => {
            let mut v2 = vec![0u8; 64];
            v2[0..4].copy_from_slice(&64u32.to_le_bytes());
            v2[4..6].copy_from_slice(&2u16.to_le_bytes());
            v2[8..16].copy_from_slice(&7u64.to_le_bytes());
            let mut v3 = vec![0u8; 80];
            v3[0..4].copy_from_slice(&80u32.to_le_bytes());
            v3[4..6].copy_from_slice(&3u16.to_le_bytes());
            v3[8..24].copy_from_slice(&9u128.to_le_bytes());
            vec![[v2.clone(), v3.clone()].concat(), v3, v2]
        }
        _ => Vec::new(),
    }
}
