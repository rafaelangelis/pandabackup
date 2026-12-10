//! Destinos: cópias do repositório em outro lugar (Fase 9: pasta; Fase 9b:
//! servidor SFTP; Fase 9c: bucket S3).

use crate::repo_cmds::open_catalog;
use crate::secrets;
use crate::{CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{Catalog, DestinationRecord, SendResult};
use panda_engine::EngineError;
use panda_engine::destination::{
    self, CopyCheck, DestAccess, DownloadReport, KIND_S3, KIND_SFTP, SendOptions, SendReport,
    is_remote,
};
use panda_fs_windows::AppDirs;
use panda_fs_windows::medium::Medium;
use panda_storage::{Addressing, S3Auth, S3Target, SftpAuth, SftpTarget};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand, Debug)]
pub enum DestCmd {
    /// Cadastra uma pasta (disco local, removível ou de rede), uma pasta
    /// num servidor SFTP ou uma pasta num bucket S3 para receber uma cópia
    /// do repositório. Nada é enviado no cadastro.
    Adicionar {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Pasta da cópia: vazia ou inexistente (a pasta acima dela precisa
        /// existir). Ex.: E:\PandaCopia ou \\servidor\backup\panda.
        #[arg(
            long,
            value_name = "PASTA",
            required_unless_present_any = ["sftp", "s3"],
            conflicts_with_all = ["sftp", "s3"]
        )]
        pasta: Option<PathBuf>,
        /// Só pelo serviço, para pasta de rede (\\servidor\pasta\...):
        /// usuário com permissão na pasta compartilhada (SERVIDOR\usuario
        /// ou usuario@dominio). A senha é pedida, conferida na hora e
        /// guardada protegida pela conta do serviço. Terminal de
        /// administrador.
        #[arg(long, value_name = "USUARIO", requires = "pasta")]
        usuario_rede: Option<String>,
        /// Pasta num servidor SFTP: usuario@servidor[:porta]/caminho (vazia
        /// ou inexistente). Só repositório cifrado. Sem --chave, pede a
        /// senha do servidor, que fica guardada (protegida pelo Windows)
        /// só para este usuário neste computador.
        #[arg(
            long,
            value_name = "USUARIO@SERVIDOR[:PORTA]/CAMINHO",
            conflicts_with = "s3"
        )]
        sftp: Option<String>,
        /// Arquivo da chave SSH (ed25519) para entrar no servidor. Se ela
        /// tiver frase, a frase é pedida e guardada como a senha.
        #[arg(long, value_name = "ARQUIVO", requires = "sftp")]
        chave: Option<PathBuf>,
        /// Impressão digital da chave do servidor, conferida com o
        /// administrador (SHA256:...). Sem ela, a impressão é mostrada e é
        /// preciso digitar "sim". Obrigatória com --senha-stdin.
        #[arg(long, value_name = "SHA256:...", requires = "sftp")]
        impressao: Option<String>,
        /// Pasta num bucket S3: https://servidor[:porta]/bucket[/pasta]
        /// (vazia). O bucket precisa existir e o servidor precisa respeitar
        /// gravações condicionais (conferido no cadastro). Só repositório
        /// cifrado. Pede o segredo da chave de acesso, que fica guardado
        /// (protegido pelo Windows) só para este usuário neste computador.
        #[arg(
            long,
            value_name = "HTTPS://SERVIDOR/BUCKET[/PASTA]",
            requires_all = ["regiao", "chave_acesso"]
        )]
        s3: Option<String>,
        /// Região do bucket S3 (ex.: us-east-1, sa-east-1, auto).
        #[arg(long, value_name = "REGIAO", requires = "s3")]
        regiao: Option<String>,
        /// Identificador da chave de acesso S3 (Access Key ID). O segredo é
        /// pedido à parte, sem aparecer na tela.
        #[arg(long, value_name = "ID", requires = "s3")]
        chave_acesso: Option<String>,
        /// Como o bucket entra no endereço: caminho (servidor/bucket) ou
        /// subdominio (bucket.servidor). Sem ela: subdomínio na AWS,
        /// caminho nos demais.
        #[arg(long, value_name = "caminho|subdominio", requires = "s3")]
        enderecamento: Option<String>,
        /// Destino S3 imutável: o bucket precisa ter versionamento e Object
        /// Lock com retenção padrão de pelo menos DIAS dias (configurados
        /// pelo dono do bucket). A trava é provada no cadastro, conferida em
        /// cada arquivo enviado e estendida pelos envios; a chave de acesso
        /// precisa de s3:PutObjectRetention. Pasta do bucket vazia.
        #[arg(long, value_name = "DIAS", requires = "s3")]
        imutavel_dias: Option<u32>,
    },
    /// Lista os destinos e o resultado do último envio.
    Listar {
        /// Só os deste repositório.
        repo: Option<PathBuf>,
    },
    /// Envia para o destino o que falta na cópia (retoma envio
    /// interrompido). Não precisa da senha: os arquivos vão cifrados.
    Enviar {
        /// Destino (identificador, começo dele ou a pasta).
        destino: String,
    },
    /// Confere a cópia. Sem senha: relê cada arquivo da cópia e confere a
    /// integridade (BLAKE3), mais o que falta enviar. Completa: abre a
    /// cópia com a senha e decifra tudo. Código de saída 2 se houver
    /// problema.
    Verificar {
        destino: String,
        #[arg(long)]
        completo: bool,
        /// Servidor SFTP ou S3: a conferência completa baixa a cópia para esta
        /// pasta local (vazia, inexistente ou de um download anterior da
        /// mesma cópia, que é retomado) e decifra tudo nela.
        #[arg(long, value_name = "PASTA", requires = "completo")]
        baixar_em: Option<PathBuf>,
    },
    /// Baixa a cópia de um destino para uma pasta local, conferindo cada
    /// arquivo. A pasta baixada é um repositório completo. Código de saída
    /// 2 se algo não veio.
    Baixar {
        destino: String,
        /// Pasta local: vazia, inexistente ou de um download anterior da
        /// mesma cópia (que é retomado).
        pasta: PathBuf,
        /// Destino S3 com versões: baixa a cópia como ela era nesta data
        /// ("AAAA-MM-DD HH:MM", hora local, ou a data sugerida por
        /// `destino historico`), por ex. antes de um ataque.
        #[arg(long, value_name = "DATA")]
        em: Option<String>,
    },
    /// Computador novo: baixa uma cópia que está num servidor SFTP ou num
    /// bucket S3 SEM cadastro (o cadastro ficou no computador perdido),
    /// conferindo cada arquivo. Só cópia de repositório cifrado. Não
    /// cadastra nada; depois abra a pasta com `repo abrir`. Código de
    /// saída 2 se algo não veio.
    Recuperar {
        /// Pasta local: vazia, inexistente ou de um download anterior da
        /// mesma cópia (que é retomado).
        pasta: PathBuf,
        /// Cópia num servidor SFTP: usuario@servidor[:porta]/caminho. Sem
        /// --chave, pede a senha do servidor (não é guardada).
        #[arg(
            long,
            value_name = "USUARIO@SERVIDOR[:PORTA]/CAMINHO",
            required_unless_present = "s3",
            conflicts_with = "s3"
        )]
        sftp: Option<String>,
        /// Arquivo da chave SSH (ed25519) para entrar no servidor.
        #[arg(long, value_name = "ARQUIVO", requires = "sftp")]
        chave: Option<PathBuf>,
        /// Impressão digital da chave do servidor, conferida com o
        /// administrador (SHA256:...). Sem ela, a impressão é mostrada e é
        /// preciso digitar "sim". Obrigatória com --senha-stdin.
        #[arg(long, value_name = "SHA256:...", requires = "sftp")]
        impressao: Option<String>,
        /// Cópia num bucket S3: https://servidor[:porta]/bucket[/pasta]. Pede
        /// o segredo da chave de acesso (não é guardado).
        #[arg(
            long,
            value_name = "HTTPS://SERVIDOR/BUCKET[/PASTA]",
            requires_all = ["regiao", "chave_acesso"]
        )]
        s3: Option<String>,
        /// Região do bucket S3 (ex.: us-east-1, sa-east-1, auto).
        #[arg(long, value_name = "REGIAO", requires = "s3")]
        regiao: Option<String>,
        /// Identificador da chave de acesso S3 (Access Key ID).
        #[arg(long, value_name = "ID", requires = "s3")]
        chave_acesso: Option<String>,
        /// caminho (servidor/bucket) ou subdominio (bucket.servidor).
        #[arg(long, value_name = "caminho|subdominio", requires = "s3")]
        enderecamento: Option<String>,
        /// Bucket S3 com versões: baixa a cópia como ela era nesta data
        /// ("AAAA-MM-DD HH:MM", hora local), por ex. antes de um ataque.
        #[arg(long, value_name = "DATA", requires = "s3")]
        em: Option<String>,
    },
    /// Destino S3 com versões: linha do tempo da cópia (o que apareceu, foi
    /// gravado por cima ou apagado, por minuto). O app só cria arquivos
    /// novos: gravação por cima ou exclusão veio de fora. Código de saída 2
    /// se houver.
    Historico { destino: String },
    /// Servidor SFTP: confia na chave que o servidor apresenta agora (depois
    /// de uma troca de chave confirmada com o administrador).
    Confiar {
        destino: String,
        /// Impressão digital nova, conferida (SHA256:...). Obrigatória com
        /// --senha-stdin.
        #[arg(long, value_name = "SHA256:...")]
        impressao: Option<String>,
    },
    /// Servidor SFTP ou S3: guarda a senha nova do servidor (a frase da
    /// chave SSH, ou o segredo da chave de acesso S3), depois de conferir
    /// que ela entra.
    Senha { destino: String },
    /// Remove só o cadastro (e a senha guardada). A cópia no destino NÃO é
    /// apagada.
    Remover { destino: String },
}

fn eng_err(e: EngineError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

/// Erro do motor com o que fazer a seguir, quando há o que fazer.
pub(crate) fn eng_err_for(d: &DestinationRecord, e: EngineError) -> (&'static str, String) {
    let code = e.code();
    let mut msg = e.to_string();
    let id = short(&d.id);
    match code {
        "destination.unavailable" => msg.push_str(
            ". Conecte o disco ou a rede e tente de novo: o envio continua de onde parou",
        ),
        "destination.host_key_changed" => msg.push_str(&format!(
            ". Pode ser ataque (alguém no meio do caminho) ou troca legítima da chave do servidor. Confirme com o administrador do servidor; se foi legítima: pandabackup-cli destino confiar {id}"
        )),
        "destination.secret_missing" => msg.push_str(&format!(
            ". Guarde-a com: pandabackup-cli destino senha {id}"
        )),
        "destination.auth_failed" => msg.push_str(&format!(
            ". Se a senha (a frase da chave, ou o segredo S3) mudou: pandabackup-cli destino senha {id}"
        )),
        "destination.download_required" => {
            msg.push_str(". Informe a pasta local com --baixar-em");
        }
        _ => {}
    }
    (code, msg)
}

/// Destino pelo identificador, pelo começo dele (único, 4+ caracteres) ou
/// pela pasta.
pub(crate) fn resolve(cat: &Catalog, s: &str) -> Result<DestinationRecord, (&'static str, String)> {
    let all = cat.destinations(None).map_err(cat_err)?;
    if let Some(d) = all.iter().find(|d| d.id == s) {
        return Ok(d.clone());
    }
    let abs = std::path::absolute(s)
        .ok()
        .map(|p| p.to_string_lossy().to_lowercase());
    let as_sftp = format!("sftp://{s}");
    if let Some(d) = all.iter().find(|d| {
        Some(d.location.to_lowercase()) == abs
            || d.location.eq_ignore_ascii_case(s)
            || d.location.eq_ignore_ascii_case(&as_sftp)
    }) {
        return Ok(d.clone());
    }
    let by_prefix: Vec<_> = all
        .iter()
        .filter(|d| s.len() >= 4 && d.id.starts_with(s))
        .collect();
    match by_prefix.as_slice() {
        [d] => Ok((*d).clone()),
        [] => Err((
            "destination.unknown",
            format!("destino \"{s}\" não cadastrado; veja `destino listar`"),
        )),
        _ => Err((
            "destination.ambiguous",
            format!("\"{s}\" é o começo de mais de um destino; use mais caracteres"),
        )),
    }
}

pub fn run(json: bool, dirs: &AppDirs, cmd: &DestCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        DestCmd::Adicionar {
            repo,
            pasta,
            usuario_rede,
            sftp,
            chave,
            impressao,
            s3,
            regiao,
            chave_acesso,
            enderecamento,
            imutavel_dias,
        } => match (pasta, sftp, s3) {
            (Some(pasta), _, _) => add(json, &cat, repo, pasta, usuario_rede.as_deref()),
            (None, None, Some(s3)) => add_s3(
                json,
                &cat,
                repo,
                &S3Args {
                    location: s3,
                    region: regiao.as_deref().unwrap_or_default(),
                    access_key: chave_acesso.as_deref().unwrap_or_default(),
                    addressing: enderecamento.as_deref(),
                    immutable_days: *imutavel_dias,
                },
            ),
            (None, Some(sftp), _) => add_sftp(
                json,
                &cat,
                repo,
                sftp,
                chave.as_deref(),
                impressao.as_deref(),
            ),
            (None, None, None) => Err(("cli.args", "informe --pasta, --sftp ou --s3".into())),
        },
        DestCmd::Listar { repo } => list(json, &cat, repo.as_deref()),
        DestCmd::Enviar { destino } => send(json, &cat, destino),
        DestCmd::Verificar {
            destino,
            completo,
            baixar_em,
        } => verify(json, &cat, destino, *completo, baixar_em.as_deref()),
        DestCmd::Baixar { destino, pasta, em } => {
            download(json, &cat, destino, pasta, em.as_deref())
        }
        DestCmd::Recuperar {
            pasta,
            sftp,
            chave,
            impressao,
            s3,
            regiao,
            chave_acesso,
            enderecamento,
            em,
        } => {
            let copy = match (sftp, s3) {
                (Some(sftp), _) => remote_sftp(sftp, chave.as_deref(), impressao.as_deref())?,
                (None, Some(s3)) => {
                    let target = S3Target::parse(
                        s3,
                        regiao.as_deref().unwrap_or_default(),
                        addressing_arg(enderecamento.as_deref())?,
                    )
                    .map_err(|e| (e.code(), e.to_string()))?;
                    let auth = s3_auth(chave_acesso.as_deref().unwrap_or_default())?;
                    destination::RemoteCopy::S3 {
                        target,
                        auth,
                        as_of: em.as_deref().map(parse_as_of).transpose()?,
                    }
                }
                (None, None) => return Err(("cli.args", "informe --sftp ou --s3".into())),
            };
            recover(json, &cat, &copy, pasta, em.is_some())
        }
        DestCmd::Historico { destino } => history(json, &cat, destino),
        DestCmd::Confiar { destino, impressao } => trust(json, &cat, destino, impressao.as_deref()),
        DestCmd::Senha { destino } => new_secret(json, &cat, destino),
        DestCmd::Remover { destino } => remove(json, &cat, destino),
    }
}

fn remove(json: bool, cat: &Catalog, s: &str) -> CmdResult {
    let d = resolve(cat, s)?;
    destination::remove_destination(cat, &d.id).map_err(eng_err)?;
    // A senha guardada sai junto; se não sair, o usuário fica sabendo.
    let secret = secrets::destination_secret_path(&d.id);
    let secret_error = if secret.exists() {
        std::fs::remove_file(&secret).err().map(|e| e.to_string())
    } else {
        None
    };
    if json {
        print_json(&serde_json::json!({
            "removed": d.id,
            "secretRemoveError": secret_error,
        }));
    } else {
        println!("Cadastro do destino {} removido.", d.id);
        println!("A cópia em {} NÃO foi apagada.", d.location);
        if let Some(e) = &secret_error {
            println!(
                "ATENÇÃO: a senha guardada ({}) não pôde ser apagada: {e}. Ela continua protegida pelo Windows; apague o arquivo manualmente.",
                secret.display()
            );
        }
    }
    Ok(if secret_error.is_some() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn add_sftp(
    json: bool,
    cat: &Catalog,
    repo: &Path,
    location: &str,
    key: Option<&Path>,
    fingerprint: Option<&str>,
) -> CmdResult {
    let target = SftpTarget::parse(location).map_err(|e| (e.code(), e.to_string()))?;
    secrets::require_fingerprint_with_stdin(fingerprint)?;
    let (auth, secret) = sftp_login(&target, key)?;
    let d = destination::add_sftp_destination(cat, repo, &target, &auth, |hk| {
        secrets::confirm_host_key(
            hk,
            fingerprint,
            &format!(
                "Primeira conexão com {}:{}. A chave do servidor é:",
                target.host, target.port
            ),
        )
    })
    .map_err(eng_err)?;
    add_sftp_finish(json, cat, &d, key.is_some(), secret.as_ref())
}

/// Credencial e o segredo digitado (senha ou frase da chave), se houver.
type SftpLogin = (SftpAuth, Option<zeroize::Zeroizing<String>>);

/// Credencial SFTP: chave SSH (com a frase, se tiver) ou senha. Devolve
/// também o segredo digitado, se houver.
fn sftp_login(
    target: &SftpTarget,
    key: Option<&Path>,
) -> Result<SftpLogin, (&'static str, String)> {
    Ok(match key {
        Some(k) => {
            let path = std::path::absolute(k).map_err(|e| ("cli.path", e.to_string()))?;
            let locked = panda_storage::sftp::key_needs_passphrase(&path)
                .map_err(|e| (e.code(), e.to_string()))?;
            let phrase = if locked {
                Some(secrets::read_secret(&format!(
                    "Frase da chave SSH {}: ",
                    path.display()
                ))?)
            } else {
                None
            };
            (
                SftpAuth::Key {
                    path,
                    passphrase: phrase.clone(),
                },
                phrase,
            )
        }
        None => {
            let pw = secrets::read_secret(&format!(
                "Senha de {}@{} no servidor: ",
                target.user, target.host
            ))?;
            (SftpAuth::Password(pw.clone()), Some(pw))
        }
    })
}

fn add_sftp_finish(
    json: bool,
    cat: &Catalog,
    d: &panda_catalog::DestinationRecord,
    with_key: bool,
    secret: Option<&zeroize::Zeroizing<String>>,
) -> CmdResult {
    if let Some(secret) = secret
        && let Err(e) = secrets::remember_destination_secret(&d.id, secret)
    {
        // Sem a senha guardada o destino não funcionaria: desfaz o cadastro.
        let undo = destination::remove_destination(cat, &d.id);
        let mut msg = format!("{}; o cadastro foi desfeito", e.1);
        if let Err(u) = undo {
            msg = format!(
                "{}; e o cadastro NÃO pôde ser desfeito ({u}): remova com `destino remover {}`",
                e.1,
                short(&d.id)
            );
        }
        return Err((e.0, msg));
    }
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    let det = cat.sftp_details(&d.id).map_err(cat_err)?;
    println!("Destino cadastrado: {}", d.id);
    println!("  Servidor SFTP: {}", d.location);
    if let Some(det) = det {
        println!(
            "  Chave do servidor confirmada: {} {}",
            det.host_key_algorithm, det.host_key_fingerprint
        );
    }
    if secret.is_some() {
        println!(
            "  {} guardada só para este usuário neste computador (protegida pelo Windows).",
            if with_key {
                "Frase da chave SSH"
            } else {
                "Senha do servidor"
            }
        );
    }
    println!(
        "Nada foi enviado ainda. Para enviar: pandabackup-cli destino enviar {}",
        short(&d.id)
    );
    Ok(ExitCode::SUCCESS)
}

/// Argumentos do cadastro S3.
struct S3Args<'a> {
    location: &'a str,
    region: &'a str,
    access_key: &'a str,
    addressing: Option<&'a str>,
    immutable_days: Option<u32>,
}

/// `--enderecamento` da CLI.
fn addressing_arg(a: Option<&str>) -> Result<Option<Addressing>, (&'static str, String)> {
    match a {
        None => Ok(None),
        Some("caminho") => Ok(Some(Addressing::Path)),
        Some("subdominio" | "subdomínio") => Ok(Some(Addressing::VirtualHost)),
        Some(o) => Err((
            "cli.args",
            format!("--enderecamento \"{o}\": use caminho ou subdominio"),
        )),
    }
}

/// Chave de acesso S3: o identificador vem do argumento, o segredo é pedido.
fn s3_auth(access_key: &str) -> Result<S3Auth, (&'static str, String)> {
    let access_key = access_key.trim();
    if access_key.is_empty() {
        return Err(("cli.args", "--chave-acesso vazia".into()));
    }
    let secret = secrets::read_secret(&format!("Segredo da chave de acesso {access_key}: "))?;
    Ok(S3Auth {
        access_key: access_key.to_owned(),
        secret,
    })
}

/// Cópia SFTP sem cadastro: credencial e chave do servidor confirmada.
fn remote_sftp(
    location: &str,
    key: Option<&Path>,
    fingerprint: Option<&str>,
) -> Result<destination::RemoteCopy, (&'static str, String)> {
    let target = SftpTarget::parse(location).map_err(|e| (e.code(), e.to_string()))?;
    secrets::require_fingerprint_with_stdin(fingerprint)?;
    let hk = panda_storage::sftp::probe_host_key(&target).map_err(|e| (e.code(), e.to_string()))?;
    let ok = secrets::confirm_host_key(
        &hk,
        fingerprint,
        &format!(
            "Conexão com {}:{} (sem cadastro neste computador). A chave do servidor é:",
            target.host, target.port
        ),
    );
    if !ok {
        return Err((
            "destination.host_key_not_confirmed",
            "a chave do servidor não foi confirmada; nada foi baixado".into(),
        ));
    }
    let (auth, _) = sftp_login(&target, key)?;
    Ok(destination::RemoteCopy::Sftp {
        target,
        host_key: hk.fingerprint,
        auth,
    })
}

/// `destino recuperar`.
fn recover(
    json: bool,
    cat: &Catalog,
    copy: &destination::RemoteCopy,
    to: &Path,
    dated: bool,
) -> CmdResult {
    let r = destination::recover_copy(cat, copy, to).map_err(eng_err)?;
    if json {
        print_json(&r);
    } else {
        if dated && let destination::RemoteCopy::S3 { as_of: Some(t), .. } = copy {
            println!("Cópia como era em {}:", as_of_text(*t));
        }
        print_download(&r);
        if r.complete {
            println!(
                "Para abrir: pandabackup-cli repo abrir \"{}\" --lembrar",
                r.target
            );
        }
    }
    Ok(if r.complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn add_s3(json: bool, cat: &Catalog, repo: &Path, a: &S3Args<'_>) -> CmdResult {
    let S3Args {
        location,
        region,
        access_key,
        addressing,
        immutable_days,
    } = *a;
    let target = S3Target::parse(location, region, addressing_arg(addressing)?)
        .map_err(|e| (e.code(), e.to_string()))?;
    let auth = s3_auth(access_key)?;
    let secret = auth.secret.clone();
    let d = destination::add_s3_destination_with(cat, repo, &target, &auth, immutable_days)
        .map_err(eng_err)?;
    if let Err(e) = secrets::remember_destination_secret(&d.id, &secret) {
        // Sem o segredo guardado o destino não funcionaria: desfaz o cadastro.
        let undo = destination::remove_destination(cat, &d.id);
        let mut msg = format!("{}; o cadastro foi desfeito", e.1);
        if let Err(u) = undo {
            msg = format!(
                "{}; e o cadastro NÃO pôde ser desfeito ({u}): remova com `destino remover {}`",
                e.1,
                short(&d.id)
            );
        }
        return Err((e.0, msg));
    }
    let lock = cat.destination_lock(&d.id).map_err(cat_err)?;
    if json {
        let mut v = serde_json::to_value(&d).map_err(|e| ("cli.json", e.to_string()))?;
        v["lock"] = serde_json::to_value(&lock).map_err(|e| ("cli.json", e.to_string()))?;
        print_json(&v);
        return Ok(ExitCode::SUCCESS);
    }
    println!("Destino cadastrado: {}", d.id);
    println!("  Bucket S3: {} (região {})", d.location, target.region);
    println!(
        "  O servidor respeita as gravações condicionais (conferido): nada na cópia é sobrescrito sem aviso."
    );
    println!(
        "  Segredo da chave de acesso guardado só para este usuário neste computador (protegido pelo Windows)."
    );
    match &lock {
        Some(l) => {
            println!(
                "  IMUTÁVEL (provado agora): trava {} de pelo menos {} dia(s); cada arquivo enviado é conferido travado e a trava é estendida pelos envios.",
                l.mode, l.min_days
            );
            print_lock_warnings(l);
        }
        None => println!(
            "  Recomendado: ligue o versionamento do bucket e use uma chave sem permissão de apagar (o PANDA BACKUP nunca apaga nada no S3); com Object Lock, cadastre com --imutavel-dias."
        ),
    }
    println!(
        "Nada foi enviado ainda. Para enviar: pandabackup-cli destino enviar {}",
        short(&d.id)
    );
    Ok(ExitCode::SUCCESS)
}

fn trust(json: bool, cat: &Catalog, s: &str, fingerprint: Option<&str>) -> CmdResult {
    let d = resolve(cat, s)?;
    secrets::require_fingerprint_with_stdin(fingerprint)?;
    let out = destination::trust_server_key(cat, &d.id, |prev, now| {
        secrets::confirm_host_key(
            now,
            fingerprint,
            &format!(
                "ATENÇÃO: a chave do servidor MUDOU.\n  Confirmada antes: {prev}\n  Apresentada agora:"
            ),
        )
    })
    .map_err(|e| eng_err_for(&d, e))?;
    if json {
        print_json(&out);
    } else if out.changed {
        println!(
            "Nova chave do servidor confirmada para o destino {}: {} (antes: {}).",
            short(&d.id),
            out.current,
            out.previous
        );
    } else {
        println!(
            "A chave do servidor continua a mesma ({}); nada mudou.",
            out.current
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn new_secret(json: bool, cat: &Catalog, s: &str) -> CmdResult {
    let d = resolve(cat, s)?;
    let not_sftp = || {
        (
            "destination.no_secret",
            "este destino não usa senha (só servidor SFTP com senha ou chave com frase, ou S3)"
                .to_owned(),
        )
    };
    if d.kind == KIND_S3 {
        let det = cat
            .s3_details(&d.id)
            .map_err(cat_err)?
            .ok_or_else(not_sftp)?;
        let secret = secrets::read_secret(&format!(
            "Segredo da chave de acesso {}: ",
            det.access_key_id
        ))?;
        return save_checked_secret(json, cat, &d, &secret);
    }
    if d.kind == destination::KIND_FOLDER
        && crate::agent_mode::ctx().is_some()
        && panda_fs_windows::netuse::share_root(Path::new(&d.location)).is_some()
    {
        // Pasta de rede pelo serviço: o usuário guardado, ou um novo.
        let path = secrets::destination_secret_path(&d.id);
        let old_user = panda_keystore::load_destination_secret(&path, &d.id)
            .ok()
            .and_then(|s| s.split_once('\n').map(|(u, _)| u.to_owned()));
        let user = match old_user {
            Some(u) => u,
            None => secrets::read_secret("Usuário da pasta de rede (SERVIDOR\\usuario): ")?
                .trim()
                .to_owned(),
        };
        let (_conn, secret) = network_login(Path::new(&d.location), &user)?;
        secrets::remember_destination_secret(&d.id, &secret)?;
        if json {
            print_json(&serde_json::json!({ "destinationId": d.id, "saved": true }));
        } else {
            println!(
                "Conferido na pasta de rede e guardado protegido pela conta do serviço (usuário {user})."
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    if d.kind != KIND_SFTP {
        return Err(not_sftp());
    }
    let det = cat
        .sftp_details(&d.id)
        .map_err(cat_err)?
        .ok_or_else(not_sftp)?;
    let prompt = match &det.key_path {
        None => format!("Senha de {}@{} no servidor: ", det.username, det.host),
        Some(k) => {
            let locked = panda_storage::sftp::key_needs_passphrase(Path::new(k))
                .map_err(|e| (e.code(), e.to_string()))?;
            if !locked {
                return Err(not_sftp());
            }
            format!("Frase da chave SSH {k}: ")
        }
    };
    let secret = secrets::read_secret(&prompt)?;
    save_checked_secret(json, cat, &d, &secret)
}

fn save_checked_secret(
    json: bool,
    cat: &Catalog,
    d: &DestinationRecord,
    secret: &zeroize::Zeroizing<String>,
) -> CmdResult {
    // Só guarda o que entra de verdade.
    destination::check_access(
        cat,
        &d.id,
        &DestAccess {
            secret: Some(secret.clone()),
            as_of: None,
        },
    )
    .map_err(|e| eng_err_for(d, e))?;
    secrets::remember_destination_secret(&d.id, secret)?;
    if json {
        print_json(&serde_json::json!({ "destinationId": d.id, "saved": true }));
    } else {
        println!(
            "Conferido no servidor e guardado só para este usuário neste computador (protegido pelo Windows)."
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn print_download(r: &DownloadReport) {
    println!(
        "Cópia de {} baixada em {}: {} arquivo(s) baixado(s) ({} bytes), {} já estavam lá, {} snapshot(s).",
        r.source,
        r.target,
        r.files_downloaded,
        r.bytes_downloaded,
        r.files_already_there,
        r.snapshots
    );
    for p in &r.problems {
        println!("PROBLEMA ({}): {}: {}", p.code, p.file, p.detail);
    }
    if r.complete {
        println!("Tudo baixado e conferido (BLAKE3).");
    } else {
        println!(
            "Download INCOMPLETO: por causa dos problemas, nenhum snapshot novo foi gravado na pasta local."
        );
    }
}

/// `--em`: data UTC (RFC 3339, como `destino historico` sugere) ou data e
/// hora locais.
pub fn parse_as_of(text: &str) -> Result<time::OffsetDateTime, (&'static str, String)> {
    let rfc = &time::format_description::well_known::Rfc3339;
    if let Ok(t) = time::OffsetDateTime::parse(text.trim(), rfc) {
        return Ok(t);
    }
    panda_fs_windows::localtime::local_datetime_to_utc_text(text)
        .and_then(|u| time::OffsetDateTime::parse(&u, rfc).ok())
        .ok_or_else(|| {
            (
                "cli.args",
                format!(
                    "--em \"{text}\": use \"AAAA-MM-DD HH:MM\" (hora local) ou a data sugerida por `destino historico`"
                ),
            )
        })
}

fn as_of_text(t: time::OffsetDateTime) -> String {
    let utc = t
        .to_offset(time::UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    panda_fs_windows::localtime::utc_text_local(&utc)
}

fn print_lock_warnings(l: &panda_catalog::DestinationLock) {
    if l.mode == "GOVERNANCE" {
        println!(
            "  Aviso: modo GOVERNANCE: quem tiver a permissão de contornar a trava (no bucket) consegue apagar versões. COMPLIANCE não tem essa brecha."
        );
    }
    if l.credential_can_delete {
        println!(
            "  Aviso: a chave de acesso deste app consegue \"apagar\" arquivos (marca de exclusão). As versões travadas continuam e `destino historico` mostra; para tirar a brecha, negue s3:DeleteObject a essa chave."
        );
    }
}

fn download(json: bool, cat: &Catalog, s: &str, to: &Path, at: Option<&str>) -> CmdResult {
    let d = resolve(cat, s)?;
    let mut access = secrets::destination_access(&d)?;
    access.as_of = at.map(parse_as_of).transpose()?;
    let r = destination::download_copy(cat, &d.id, &access, to).map_err(|e| eng_err_for(&d, e))?;
    if json {
        print_json(&r);
    } else {
        if let Some(t) = access.as_of {
            println!("Cópia como era em {}:", as_of_text(t));
        }
        print_download(&r);
    }
    Ok(if r.complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn history(json: bool, cat: &Catalog, s: &str) -> CmdResult {
    let d = resolve(cat, s)?;
    let access = secrets::destination_access(&d)?;
    let h = destination::copy_history(cat, &d.id, &access).map_err(|e| eng_err_for(&d, e))?;
    let code = if h.first_change.is_some() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    };
    if json {
        print_json(&h);
        return Ok(code);
    }
    println!(
        "Linha do tempo da cópia {} ({} versão(ões) guardada(s) no bucket):",
        h.location, h.versions
    );
    for m in &h.minutes {
        let when = m
            .minute
            .get(..16)
            .map(|p| panda_fs_windows::localtime::utc_text_local(&format!("{p}:00Z")))
            .unwrap_or_else(|| m.minute.clone());
        let mut parts = Vec::new();
        if m.created > 0 {
            parts.push(format!("{} novo(s)", m.created));
        }
        if m.keys_changed > 0 {
            parts.push(format!("{} fatia(s) de chave trocada(s)", m.keys_changed));
        }
        if m.replaced > 0 {
            parts.push(format!("{} GRAVADO(S) POR CIMA", m.replaced));
        }
        if m.deleted > 0 {
            parts.push(format!("{} APAGADO(S)", m.deleted));
        }
        println!("  {when}  {}", parts.join(", "));
    }
    match (&h.first_change, &h.suggested_as_of) {
        (Some(first), Some(before)) => {
            println!(
                "ATENÇÃO: arquivos da cópia foram gravados por cima ou apagados a partir de {} (o PANDA BACKUP não faz isso; só troca fatias de chave).",
                panda_fs_windows::localtime::utc_text_local(first)
            );
            println!(
                "As versões de antes continuam no bucket. Para baixar a cópia como era antes: pandabackup-cli destino baixar {} <PASTA> --em \"{before}\"",
                short(&d.id)
            );
        }
        _ => println!("Nada gravado por cima nem apagado."),
    }
    Ok(code)
}

fn medium_label(m: &str) -> &'static str {
    Medium::from_name(m).map_or("?", Medium::label)
}

/// Pelo serviço, pasta de rede: pede a senha de `user`, conecta (prova que
/// entra) e devolve a conexão e o segredo a guardar.
fn network_login(
    pasta: &Path,
    user: &str,
) -> Result<
    (
        panda_fs_windows::netuse::NetConnection,
        zeroize::Zeroizing<String>,
    ),
    (&'static str, String),
> {
    if crate::agent_mode::ctx().is_none() {
        return Err((
            "cli.args",
            "--usuario-rede só vale pelo serviço; no seu usuário o Windows já usa a sua conexão com a pasta de rede".into(),
        ));
    }
    let share = panda_fs_windows::netuse::share_root(pasta).ok_or_else(|| {
        (
            "agent.network_folder",
            "use o caminho \\\\servidor\\pasta (letras de unidade mapeadas não existem no serviço)"
                .to_owned(),
        )
    })?;
    if user.is_empty() || user.contains(['\n', '\r']) {
        return Err(("cli.args", "--usuario-rede inválido".into()));
    }
    let pw = secrets::read_secret(&format!("Senha de {user} na pasta {share}: "))?;
    let conn = secrets::connect_share(&share, user, &pw)?;
    Ok((conn, secrets::network_secret(user, &pw)))
}

fn add(
    json: bool,
    cat: &Catalog,
    repo: &Path,
    pasta: &Path,
    network_user: Option<&str>,
) -> CmdResult {
    let login = network_user.map(|u| network_login(pasta, u)).transpose()?;
    let d = destination::add_destination(cat, repo, pasta).map_err(eng_err)?;
    if let Some((_conn, secret)) = &login {
        secrets::remember_destination_secret(&d.id, secret).map_err(|(c, m)| {
            (
                c,
                format!(
                    "{m}. O destino {} foi cadastrado, mas sem o usuário da pasta de rede: guarde com `destino senha {}`",
                    short(&d.id),
                    short(&d.id)
                ),
            )
        })?;
    }
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    println!("Destino cadastrado: {}", d.id);
    println!("  Pasta: {} ({})", d.location, medium_label(&d.medium));
    if let Ok(h) = panda_repository::Repository::probe(repo)
        && !h.is_encrypted()
    {
        println!("{}", panda_engine::warning_for(h.format_version));
        println!("A cópia também ficará SEM criptografia.");
    }
    if d.medium == "fixed" {
        println!(
            "Atenção: a pasta fica num disco fixo. Se for o mesmo disco do repositório, a cópia não protege contra a perda do disco."
        );
    }
    println!(
        "Nada foi enviado ainda. Para enviar: pandabackup-cli destino enviar {}",
        short(&d.id)
    );
    Ok(ExitCode::SUCCESS)
}

fn short(id: &str) -> &str {
    &id[..8.min(id.len())]
}

fn list(json: bool, cat: &Catalog, repo: Option<&Path>) -> CmdResult {
    let repo_id = match repo {
        Some(p) => Some(
            panda_repository::Repository::probe(p)
                .map_err(|e| (e.code(), e.to_string()))?
                .repository_id,
        ),
        None => None,
    };
    let all = cat.destinations(repo_id.as_deref()).map_err(cat_err)?;
    if json {
        let mut out = Vec::with_capacity(all.len());
        for d in &all {
            let mut v = serde_json::to_value(d).map_err(|e| ("cli.json", e.to_string()))?;
            if d.kind == KIND_SFTP {
                v["sftp"] = serde_json::to_value(cat.sftp_details(&d.id).map_err(cat_err)?)
                    .map_err(|e| ("cli.json", e.to_string()))?;
            }
            if d.kind == KIND_S3 {
                v["s3"] = serde_json::to_value(cat.s3_details(&d.id).map_err(cat_err)?)
                    .map_err(|e| ("cli.json", e.to_string()))?;
                v["lock"] = serde_json::to_value(cat.destination_lock(&d.id).map_err(cat_err)?)
                    .map_err(|e| ("cli.json", e.to_string()))?;
            }
            if is_remote(&d.kind) {
                v["secretSaved"] = secrets::destination_secret_path(&d.id).exists().into();
            }
            out.push(v);
        }
        print_json(&out);
        return Ok(ExitCode::SUCCESS);
    }
    if all.is_empty() {
        println!("Nenhum destino cadastrado.");
        return Ok(ExitCode::SUCCESS);
    }
    for d in &all {
        println!(
            "{}  {}  ({})",
            short(&d.id),
            d.location,
            medium_label(&d.medium)
        );
        if d.kind == KIND_SFTP
            && let Some(det) = cat.sftp_details(&d.id).map_err(cat_err)?
        {
            let access = match &det.key_path {
                Some(k) => format!("chave SSH {k}"),
                None => "senha".to_owned(),
            };
            let saved = if secrets::destination_secret_path(&d.id).exists() {
                "guardada neste computador"
            } else if det.key_path.is_some() {
                "sem frase guardada"
            } else {
                "NÃO guardada neste computador"
            };
            println!(
                "    servidor SFTP; entra com {access} ({saved}); chave do servidor {}",
                det.host_key_fingerprint
            );
        }
        if d.kind == KIND_S3
            && let Some(det) = cat.s3_details(&d.id).map_err(cat_err)?
        {
            let saved = if secrets::destination_secret_path(&d.id).exists() {
                "guardado neste computador"
            } else {
                "NÃO guardado neste computador"
            };
            println!(
                "    bucket S3 (região {}); chave de acesso {} (segredo {saved})",
                det.region, det.access_key_id
            );
            if let Some(l) = cat.destination_lock(&d.id).map_err(cat_err)? {
                let until = l.renewed_until.as_deref().map_or_else(
                    || "ainda não enviado".to_owned(),
                    |u| {
                        format!(
                            "tudo travado até pelo menos {}",
                            panda_fs_windows::localtime::utc_text_local(u)
                        )
                    },
                );
                println!(
                    "    IMUTÁVEL: trava {} de pelo menos {} dia(s) ({until})",
                    l.mode, l.min_days
                );
                print_lock_warnings(&l);
            }
        }
        let last = match d.last_result {
            None => "nunca enviado".to_owned(),
            Some(SendResult::Ok) => "último envio completo".to_owned(),
            Some(SendResult::Partial) => format!(
                "último envio INTERROMPIDO ({}); o próximo continua",
                d.last_code.as_deref().unwrap_or("?")
            ),
            Some(SendResult::Failed) => format!(
                "último envio com PROBLEMA ({})",
                d.last_code.as_deref().unwrap_or("?")
            ),
        };
        let when = d
            .last_attempt_at
            .as_deref()
            .map(panda_fs_windows::localtime::utc_text_local)
            .unwrap_or_default();
        println!("    {last} {when}");
        if let (Some(ok), Some(n)) = (&d.last_success_at, d.snapshots_on_copy) {
            println!(
                "    cópia completa em {}: {n} snapshot(s)",
                panda_fs_windows::localtime::utc_text_local(ok)
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_send(r: &SendReport) {
    println!(
        "Destino {} ({}): {} arquivo(s) enviado(s) ({} bytes), {} já estavam lá, {} snapshot(s) novo(s).",
        r.location,
        medium_label(r.medium),
        r.files_sent,
        r.bytes_sent,
        r.files_already_there,
        r.commits_sent
    );
    if r.keys_replaced > 0 {
        println!(
            "Chaves atualizadas na cópia ({}): a senha atual vale lá também; a antiga deixou de valer.",
            r.keys_replaced
        );
    }
    if r.temps_cleaned > 0 {
        println!(
            "{} temporário(s) de envio interrompido apagado(s) no destino.",
            r.temps_cleaned
        );
    }
    if let Some(u) = &r.lock_until {
        let ext = if r.locks_extended > 0 {
            format!(
                " (trava de {} versão(ões) estendida agora)",
                r.locks_extended
            )
        } else {
            String::new()
        };
        println!(
            "Destino imutável: tudo na cópia travado até pelo menos {}{ext}.",
            panda_fs_windows::localtime::utc_text_local(u)
        );
    }
    for p in &r.problems {
        println!("PROBLEMA ({}): {}: {}", p.code, p.file, p.detail);
    }
    if !r.problems.is_empty() {
        println!(
            "Por causa dos problemas, nenhum snapshot novo foi publicado na cópia (ela continua válida com os anteriores)."
        );
    }
    if !r.snapshots_only_on_copy.is_empty() {
        println!(
            "Aviso: {} snapshot(s) existem só na cópia (feitos direto nela?). Foram mantidos.",
            r.snapshots_only_on_copy.len()
        );
    }
    if !r.snapshots_removed_here.is_empty() {
        println!(
            "{} snapshot(s) removido(s) daqui pela retenção continuam na cópia (as cópias não são podadas).",
            r.snapshots_removed_here.len()
        );
    }
    if !r.foreign_local.is_empty() {
        println!(
            "Aviso: {} item(ns) estranho(s) no repositório não foram enviados: {}",
            r.foreign_local.len(),
            r.foreign_local
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    match r.result {
        SendResult::Ok => println!(
            "Cópia completa: {} snapshot(s) na cópia.",
            r.snapshots_on_copy
        ),
        SendResult::Partial => {
            println!("Envio INTERROMPIDO; o próximo envio continua de onde parou.")
        }
        SendResult::Failed => {}
    }
}

fn send(json: bool, cat: &Catalog, s: &str) -> CmdResult {
    let d = resolve(cat, s)?;
    // `..Default::default()`: com a injeção de falhas (testes), há mais campos.
    #[allow(clippy::needless_update)]
    let opts = SendOptions {
        access: secrets::destination_access(&d)?,
        ..Default::default()
    };
    match destination::send_with(cat, &d.id, &opts) {
        Ok(r) => {
            if json {
                print_json(&r);
            } else {
                print_send(&r);
            }
            Ok(if r.result == SendResult::Ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        Err(f) => {
            if json {
                print_json(&f.report);
            } else if f.report.files_sent > 0 || f.report.keys_replaced > 0 {
                print_send(&f.report);
            }
            Err(eng_err_for(&d, f.error))
        }
    }
}

fn verify(json: bool, cat: &Catalog, s: &str, full: bool, download_to: Option<&Path>) -> CmdResult {
    let d = resolve(cat, s)?;
    let remote = is_remote(&d.kind);
    if download_to.is_some() && !remote {
        return Err((
            "cli.args",
            "--baixar-em só vale para destino num servidor (SFTP ou S3); a cópia numa pasta é conferida lá mesmo"
                .into(),
        ));
    }
    if full && remote && download_to.is_none() {
        return Err(eng_err_for(
            &d,
            EngineError::Destination(
                "destination.download_required",
                "a conferência completa de uma cópia num servidor (SFTP ou S3) decifra a cópia baixada"
                    .into(),
            ),
        ));
    }
    let creds = match (full, remote) {
        (false, _) => None,
        (true, false) => Some(secrets::credentials_for(Path::new(&d.location))?),
        (true, true) => Some(secrets::credentials_for_encrypted(
            &d.repository_id,
            &d.location,
        )?),
    };
    let access = secrets::destination_access(&d)?;
    let c = destination::verify_copy_with(cat, &d.id, &access, creds.as_ref(), download_to)
        .map_err(|e| eng_err_for(&d, e))?;
    if json {
        print_json(&c);
    } else {
        print_check(&c);
    }
    if !c.is_ok()
        && !json
        && d.kind == KIND_S3
        && cat.destination_lock(&d.id).map_err(cat_err)?.is_some()
    {
        println!(
            "Destino imutável: as versões anteriores continuam no bucket. Veja `pandabackup-cli destino historico {}` e baixe a cópia de antes com `destino baixar ... --em`.",
            short(&d.id)
        );
    }
    Ok(if c.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn print_check(c: &CopyCheck) {
    if let Some(dl) = &c.downloaded {
        print_download(dl);
    }
    println!(
        "Cópia em {}: {} snapshot(s).",
        c.location, c.snapshots_on_copy
    );
    if c.not_yet_sent.is_empty() && c.keys_outdated.is_empty() {
        println!("Nada pendente: tudo o que existe no repositório está na cópia.");
    }
    if !c.not_yet_sent.is_empty() {
        println!(
            "{} arquivo(s) ainda não enviado(s) (o próximo envio manda).",
            c.not_yet_sent.len()
        );
    }
    if !c.keys_outdated.is_empty() {
        println!(
            "{} chave(s) da cópia diferente(s) das do original (senha trocada?): o próximo envio atualiza.",
            c.keys_outdated.len()
        );
    }
    for f in &c.size_mismatch {
        println!("PROBLEMA: {f} está na cópia com tamanho diferente (alterado ou corrompido).");
    }
    for f in &c.corrupt {
        println!(
            "PROBLEMA: {f} está corrompido ou foi alterado na cópia (o conteúdo não confere)."
        );
    }
    if !c.snapshots_only_on_copy.is_empty() {
        println!(
            "Aviso: {} snapshot(s) existem só na cópia.",
            c.snapshots_only_on_copy.len()
        );
    }
    if !c.snapshots_removed_here.is_empty() {
        println!(
            "{} snapshot(s) removido(s) daqui pela retenção continuam na cópia.",
            c.snapshots_removed_here.len()
        );
    }
    match &c.full {
        None if c.downloaded.is_some() => println!(
            "Conferência completa NÃO feita: a cópia não veio inteira (veja os problemas acima)."
        ),
        None => println!(
            "Conferência sem senha: cada arquivo relido e conferido (BLAKE3), sem decifrar. Use --completo para decifrar tudo."
        ),
        Some(v) => {
            let bad: usize = v
                .snapshots
                .iter()
                .filter(|s| !s.problems.is_empty())
                .count();
            println!(
                "Conferência completa: {} snapshot(s) relidos e decifrados, {} com problema, {} problema(s) gerais.",
                v.snapshots.len(),
                bad,
                v.problems.len()
            );
            for s in v.snapshots.iter().filter(|s| !s.problems.is_empty()) {
                for p in s.problems.iter().take(3) {
                    println!("  {}: {} {}", s.snapshot_id, p.code, p.detail);
                }
            }
            for p in v.problems.iter().take(5) {
                println!("  {} {}", p.code, p.detail);
            }
        }
    }
    println!(
        "{}",
        if c.is_ok() {
            "Resultado: cópia íntegra."
        } else {
            "Resultado: a cópia TEM PROBLEMAS."
        }
    );
}
