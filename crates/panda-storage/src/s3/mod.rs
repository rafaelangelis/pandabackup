//! Destino S3 compatível (Fase 9c, ADR-021): um bucket na AWS, Cloudflare
//! R2, SeaweedFS ou outro serviço que fale a API do S3.
//!
//! Mesmas regras da pasta e do SFTP (ver o [módulo raiz](crate)), com o que
//! o S3 oferece:
//!
//! - arquivo novo: `PUT` com `If-None-Match: *` (o servidor recusa com 412
//!   se o nome já existe; então o conteúdo existente é conferido) e
//!   `x-amz-checksum-sha256` (o servidor confere o que recebeu); o objeto
//!   aparece inteiro ou não aparece (não há temporários); depois é relido e
//!   comparado (BLAKE3);
//! - fatias de chave: `PUT` com `If-Match` da versão lida (só substitui o
//!   que foi lido) e relidas;
//! - **nada é apagado** no S3: nem temporários (não existem) nem a reserva
//!   (liberada = regravada como "livre"). A credencial pode não ter
//!   permissão de apagar.
//!
//! O servidor precisa respeitar `If-None-Match: *` e `If-Match` de verdade:
//! alguns aceitam e ignoram. [`S3Provider::check_capabilities`] prova no
//! cadastro e a cada envio.
//!
//! - **Conexão**: HTTPS com os certificados do Windows; HTTP só para
//!   `127.0.0.1`/`localhost` (testes). Cada pedido tem prazo; erro
//!   temporário do servidor (500, 502, 503, 504) é tentado até 3 vezes,
//!   só em pedidos seguros de repetir; queda de conexão = destino
//!   indisponível, e o próximo envio continua de onde parou.
//! - **Credencial**: chave de acesso e segredo (SigV4). O segredo chega
//!   aqui carregado e nunca entra em mensagens nem em logs.
//! - **Reserva**: objeto com prazo renovado (ver [`S3Provider`] `lock`).

mod sigv4;
mod xml;

use crate::folder::TEMP_SUFFIX;
use crate::lease::{ACTIVE_LEASES, LEASE_RENEW, LEASE_STALE, lease_content, owner_gone};
use crate::{Entry, Key, Medium, PutOutcome, StorageError, StorageLock, StorageProvider};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Prazo de cada pedido sem contar o corpo (cabeçalhos, resposta).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Velocidade mínima aceita para o corpo: abaixo disso o pedido vence.
const MIN_BYTES_PER_SEC: u64 = 32 * 1024;
/// Novas tentativas (além da primeira) em erro temporário do servidor.
const RETRIES: u32 = 3;
/// Conteúdo da reserva liberada.
const LEASE_FREE: &str = "PANDA BACKUP reserva livre\n";
/// Objeto de prova das capacidades do servidor (regravado a cada
/// conferência, nunca apagado).
const PROBE_NAME: &str = "s3-prova";
/// Maior resposta de erro ou de listagem lida.
const SMALL_BODY: u64 = 4 * 1024 * 1024;

/// Endereçamento do bucket no pedido.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addressing {
    /// `https://servidor/bucket/objeto`.
    Path,
    /// `https://bucket.servidor/objeto` (padrão da AWS).
    VirtualHost,
}

impl Addressing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::VirtualHost => "virtual-host",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "path" => Some(Self::Path),
            "virtual-host" => Some(Self::VirtualHost),
            _ => None,
        }
    }
}

/// Onde fica a cópia: `https://servidor[:porta]/bucket[/prefixo]`, região e
/// endereçamento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Target {
    pub https: bool,
    /// Nome do servidor em minúsculas (sem porta).
    pub host: String,
    pub port: Option<u16>,
    pub bucket: String,
    /// Pasta dentro do bucket (sem `/` no início nem no fim; vazio = raiz).
    pub prefix: String,
    pub region: String,
    pub addressing: Addressing,
}

fn invalid(msg: impl Into<String>) -> StorageError {
    StorageError::InvalidLocation(msg.into())
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

impl S3Target {
    /// Lê `https://servidor[:porta]/bucket[/prefixo]`. `addressing`: `None`
    /// = escolher (subdomínio na AWS, caminho nos outros e em IP).
    pub fn parse(
        url: &str,
        region: &str,
        addressing: Option<Addressing>,
    ) -> Result<Self, StorageError> {
        let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(invalid("use https://servidor/bucket[/pasta]"));
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.is_empty() || authority.contains('@') {
            return Err(invalid(
                "servidor ausente (e não ponha credenciais no endereço)",
            ));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || authority.starts_with('[') => {
                let port: u16 = p
                    .parse()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| invalid(format!("porta inválida: {p}")))?;
                (h.to_ascii_lowercase(), Some(port))
            }
            _ => (authority.to_ascii_lowercase(), None),
        };
        // Porta padrão escrita (`:443`, `:80`) = sem porta: o Host enviado
        // pelo cliente HTTP não a leva, e a assinatura tem de bater.
        let port = port.filter(|p| *p != if https { 443 } else { 80 });
        let host_ok = !host.is_empty()
            && host.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':')
            });
        if !host_ok {
            return Err(invalid(format!("nome de servidor inválido: {host}")));
        }
        if !https && !is_loopback(&host) {
            return Err(invalid(
                "só https: http (sem criptografia) é aceito apenas para 127.0.0.1 (testes)",
            ));
        }
        let path = path.trim_end_matches('/');
        let (bucket, prefix) = path.split_once('/').unwrap_or((path, ""));
        let bucket_ok = (3..=63).contains(&bucket.len())
            && bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
            && !bucket.starts_with(['.', '-'])
            && !bucket.ends_with(['.', '-']);
        if !bucket_ok {
            return Err(invalid(format!(
                "bucket inválido ({bucket:?}): 3 a 63 letras minúsculas, números, ponto ou hífen"
            )));
        }
        for seg in prefix.split('/').filter(|_| !prefix.is_empty()) {
            let ok = !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
            if !ok {
                return Err(invalid(format!(
                    "pasta no bucket inválida ({prefix:?}): use letras, números, ponto, hífen e sublinhado, separados por /"
                )));
            }
        }
        let region = region.trim();
        if region.is_empty()
            || !region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(invalid(format!("região inválida: {region:?}")));
        }
        let is_aws = host == "s3.amazonaws.com"
            || (host.starts_with("s3.") && host.ends_with(".amazonaws.com"));
        let addressing = addressing.unwrap_or(if is_aws && !bucket.contains('.') {
            Addressing::VirtualHost
        } else {
            Addressing::Path
        });
        Ok(Self {
            https,
            host,
            port,
            bucket: bucket.to_owned(),
            prefix: prefix.to_owned(),
            region: region.to_owned(),
            addressing,
        })
    }

    /// `servidor[:porta]` como vai no cabeçalho Host (sem o bucket).
    fn authority(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{p}", self.host),
            None => self.host.clone(),
        }
    }

    /// Endereço canônico (sem credencial): `https://servidor/bucket/pasta`.
    pub fn location(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        let mut s = format!("{scheme}://{}/{}", self.authority(), self.bucket);
        if !self.prefix.is_empty() {
            s.push('/');
            s.push_str(&self.prefix);
        }
        s
    }

    /// Nome do objeto de `key` no bucket.
    fn object(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{}/{key}", self.prefix)
        }
    }

    /// Prefixo de listagem de `dir` (`dir/` dentro da pasta da cópia).
    fn dir_prefix(&self, dir: Option<&str>) -> String {
        match (self.prefix.is_empty(), dir) {
            (true, None) => String::new(),
            (true, Some(d)) => format!("{d}/"),
            (false, None) => format!("{}/", self.prefix),
            (false, Some(d)) => format!("{}/{d}/", self.prefix),
        }
    }

    /// (Host, caminho do pedido) para o objeto `object` (vazio = bucket).
    fn request_parts(&self, object: &str) -> (String, String) {
        match self.addressing {
            Addressing::Path if object.is_empty() => {
                (self.authority(), format!("/{}", self.bucket))
            }
            Addressing::Path => (self.authority(), format!("/{}/{object}", self.bucket)),
            Addressing::VirtualHost => (
                format!("{}.{}", self.bucket, self.authority()),
                format!("/{object}"),
            ),
        }
    }
}

/// Credencial S3 (o segredo nunca aparece em `Debug`).
#[derive(Clone)]
pub struct S3Auth {
    pub access_key: String,
    pub secret: Zeroizing<String>,
}

impl fmt::Debug for S3Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Auth")
            .field("access_key", &self.access_key)
            .field("secret", &"<oculto>")
            .finish()
    }
}

/// Resposta de um pedido.
struct Resp {
    status: u16,
    etag: Option<String>,
    date: Option<String>,
    last_modified: Option<String>,
    content_length: Option<u64>,
    body: Vec<u8>,
}

impl Resp {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Código de erro do S3 (`<Code>`), se houver.
    fn code(&self) -> String {
        std::str::from_utf8(&self.body)
            .ok()
            .and_then(|b| xml::first(b, "Code"))
            .unwrap_or_default()
    }
}

/// Pedido a fazer.
struct Req<'a> {
    method: &'static str,
    /// Objeto (vazio = o bucket).
    object: &'a str,
    query: Vec<(&'static str, String)>,
    headers: Vec<(&'static str, String)>,
    body: &'a [u8],
    /// Maior corpo de resposta aceito.
    limit: u64,
    /// Pode ser repetido depois de erro temporário do servidor?
    retry: bool,
}

impl<'a> Req<'a> {
    fn new(method: &'static str, object: &'a str) -> Self {
        Self {
            method,
            object,
            query: Vec::new(),
            headers: Vec::new(),
            body: &[],
            limit: SMALL_BODY,
            retry: true,
        }
    }
}

/// Cliente HTTP assinado, compartilhado com a renovação da reserva.
struct Http {
    agent: ureq::Agent,
    target: S3Target,
    auth: S3Auth,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http")
            .field("location", &self.target.location())
            .finish_non_exhaustive()
    }
}

/// Data no formato do cabeçalho `x-amz-date`.
fn amz_date(now: SystemTime) -> String {
    let t = time::OffsetDateTime::from(now);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// Data HTTP (`Sun, 06 Dec 2026 04:22:05 GMT`).
fn parse_http_date(s: &str) -> Option<SystemTime> {
    let fmt = time::macros::format_description!(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
    );
    time::PrimitiveDateTime::parse(s.trim(), fmt)
        .ok()
        .map(|t| SystemTime::from(t.assume_utc()))
}

fn agent() -> ureq::Agent {
    // `ring`: a mesma criptografia já usada pelo SSH (sem compilar C além
    // dela). O rustls marca o provedor `ring` como "sem pós-quântico".
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .user_agent("PANDA-BACKUP")
        .tls_config(tls)
        .build()
        .new_agent()
}

impl Http {
    fn transport_err(&self, op: &'static str, e: &ureq::Error) -> StorageError {
        let text = e.to_string();
        if text.contains("certificate") || text.contains("Certificate") {
            return StorageError::Io {
                op,
                detail: format!(
                    "certificado do servidor recusado ({text}); a conexão não é segura e nada foi enviado"
                ),
            };
        }
        StorageError::Unavailable(format!("{op}: {} não respondeu ({text})", self.target.host))
    }

    /// Erro a partir de uma resposta que não deu certo.
    fn status_err(&self, op: &'static str, r: &Resp) -> StorageError {
        let code = r.code();
        match (r.status, code.as_str()) {
            (403, "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidToken") => {
                StorageError::AuthFailed(format!(
                    "chave de acesso ou segredo recusados pelo servidor ({code})"
                ))
            }
            (403, "RequestTimeTooSkewed") | (400, "RequestTimeTooSkewed") => StorageError::Io {
                op,
                detail: "o relógio deste computador está muito diferente do relógio do servidor; acerte a data e a hora".into(),
            },
            (403, _) => StorageError::Io {
                op,
                detail: format!("permissão negada no servidor ({code})"),
            },
            (404, "NoSuchBucket") => StorageError::RootMissing,
            (301 | 307 | 400, "PermanentRedirect" | "AuthorizationHeaderMalformed") => {
                StorageError::InvalidLocation(format!(
                    "o bucket está em outra região ou outro endereço ({code})"
                ))
            }
            (501, _) => StorageError::Unsupported(format!("{op}: o servidor não implementa ({code})")),
            (408 | 429, _) => StorageError::Unavailable(format!(
                "{op}: o servidor respondeu {} {code} (ocupado ou lento); tente mais tarde",
                r.status
            )),
            (s, _) if s >= 500 => StorageError::Unavailable(format!(
                "{op}: o servidor respondeu {s} {code}"
            )),
            (s, _) => StorageError::Io {
                op,
                detail: format!("o servidor respondeu {s} {code}"),
            },
        }
    }

    fn call(&self, op: &'static str, req: &Req<'_>) -> Result<Resp, StorageError> {
        let mut wait = Duration::from_millis(500);
        let mut attempt = 1;
        loop {
            let r = self.call_once(op, req)?;
            let temporary = matches!(r.status, 500 | 502 | 503 | 504);
            if temporary && req.retry && attempt <= RETRIES {
                tracing::warn!(
                    status = r.status,
                    tentativa = attempt,
                    "S3: erro temporário, tentando de novo"
                );
                std::thread::sleep(wait);
                wait *= 2;
                attempt += 1;
                continue;
            }
            return Ok(r);
        }
    }

    fn call_once(&self, op: &'static str, req: &Req<'_>) -> Result<Resp, StorageError> {
        let object = if req.object.is_empty() {
            String::new()
        } else {
            req.object.to_owned()
        };
        let (host, path) = self.target.request_parts(&object);
        let now = amz_date(SystemTime::now());
        let payload = sigv4::hex(&sigv4::sha256(req.body));
        let mut headers: Vec<(String, String)> = vec![
            ("host".into(), host.clone()),
            ("x-amz-content-sha256".into(), payload.clone()),
            ("x-amz-date".into(), now.clone()),
        ];
        for (k, v) in &req.headers {
            headers.push(((*k).to_owned(), v.clone()));
        }
        let signer = sigv4::Signer {
            access_key: &self.target_access(),
            secret: &self.auth.secret,
            region: &self.target.region,
            service: "s3",
        };
        let auth = signer.authorization(req.method, &path, &req.query, &headers, &payload, &now);
        let scheme = if self.target.https { "https" } else { "http" };
        let mut url = format!("{scheme}://{host}{}", sigv4::uri_encode(&path, true));
        if !req.query.is_empty() {
            url.push('?');
            url.push_str(&sigv4::canonical_query(&req.query));
        }
        let mut b = ureq::http::Request::builder().method(req.method).uri(&url);
        for (k, v) in &headers {
            if k != "host" {
                b = b.header(k.as_str(), v.as_str());
            }
        }
        b = b.header("authorization", auth);
        let request = b.body(req.body.to_vec()).map_err(|e| StorageError::Io {
            op,
            detail: format!("pedido inválido ({e})"),
        })?;
        // Corpo: prazo proporcional ao tamanho (velocidade mínima).
        let body_secs =
            30 + (req.body.len() as u64).max(req.limit.min(256 << 20)) / MIN_BYTES_PER_SEC;
        let request = self
            .agent
            .configure_request(request)
            .timeout_send_body(Some(Duration::from_secs(body_secs)))
            .timeout_recv_body(Some(Duration::from_secs(body_secs)))
            .build();
        let mut resp = self
            .agent
            .run(request)
            .map_err(|e| self.transport_err(op, &e))?;
        let get = |n: &str| {
            resp.headers()
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let etag = get("etag");
        let date = get("date");
        let last_modified = get("last-modified");
        let content_length = get("content-length").and_then(|v| v.parse().ok());
        let status = resp.status().as_u16();
        let limit = if (200..300).contains(&status) {
            req.limit
        } else {
            SMALL_BODY
        };
        if req.method == "GET" && content_length.is_some_and(|n| n > limit) {
            return Ok(Resp {
                status: 413,
                etag,
                date,
                last_modified,
                content_length,
                body: Vec::new(),
            });
        }
        let body = if req.method == "HEAD" {
            Vec::new()
        } else {
            match resp.body_mut().with_config().limit(limit + 1).read_to_vec() {
                Ok(b) => b,
                // Maior que o esperado (sem tamanho declarado): como 413.
                Err(ureq::Error::BodyExceedsLimit(_)) => {
                    return Ok(Resp {
                        status: 413,
                        etag,
                        date,
                        last_modified,
                        content_length,
                        body: Vec::new(),
                    });
                }
                Err(e) => return Err(self.transport_err(op, &e)),
            }
        };
        Ok(Resp {
            status,
            etag,
            date,
            last_modified,
            content_length,
            body,
        })
    }

    fn target_access(&self) -> String {
        self.auth.access_key.clone()
    }

    fn put(
        &self,
        op: &'static str,
        object: &str,
        data: &[u8],
        cond: Option<(&'static str, String)>,
    ) -> Result<Resp, StorageError> {
        let mut req = Req::new("PUT", object);
        req.body = data;
        req.headers
            .push(("x-amz-checksum-sha256", sigv4::base64(&sigv4::sha256(data))));
        // Repetir um PUT condicional depois de um erro do servidor pode dar
        // 412 de algo que deu certo: só sem condição de versão.
        req.retry = !matches!(cond, Some(("if-match", _)));
        if let Some(c) = cond {
            req.headers.push(c);
        }
        self.call(op, &req)
    }

    fn get(&self, op: &'static str, object: &str, limit: u64) -> Result<Resp, StorageError> {
        let mut req = Req::new("GET", object);
        req.limit = limit;
        self.call(op, &req)
    }

    fn head(&self, op: &'static str, object: &str) -> Result<Resp, StorageError> {
        self.call(op, &Req::new("HEAD", object))
    }
}

/// Estado da reserva atual.
#[derive(Debug)]
struct LeaseState {
    object: String,
    /// As 5 primeiras linhas (dono); a 6ª é o contador de renovações.
    owner: String,
    etag: String,
    renewals: u64,
}

#[derive(Debug, Default)]
struct Shared {
    lease_lost: AtomicBool,
    /// Última vez que a reserva foi confirmada no servidor (tomada ou
    /// renovação), pelos dois relógios.
    last_ok: Mutex<Option<(std::time::Instant, SystemTime)>>,
    lease: Mutex<Option<LeaseState>>,
    stop: Mutex<bool>,
    wake: Condvar,
}

/// Destino S3 conectado.
pub struct S3Provider {
    http: Arc<Http>,
    temp_dir: Key,
    shared: Arc<Shared>,
    lease_times: (Duration, Duration),
    #[cfg(feature = "fault-injection")]
    faults: Mutex<(Option<crate::PutFault>, u32)>,
}

impl fmt::Debug for S3Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Provider")
            .field("location", &self.http.target.location())
            .finish_non_exhaustive()
    }
}

impl Shared {
    fn mark_ok(&self) {
        if let Ok(mut l) = self.last_ok.lock() {
            *l = Some((std::time::Instant::now(), SystemTime::now()));
        }
    }

    /// Tempo desde a última confirmação (o maior dos dois relógios:
    /// suspensão ou hibernação contam).
    fn since_ok(&self) -> Option<Duration> {
        let (i, t) = (*self.last_ok.lock().ok()?)?;
        Some(
            i.elapsed()
                .max(SystemTime::now().duration_since(t).unwrap_or_default()),
        )
    }
}

/// Linhas do dono numa reserva (as 5 primeiras).
fn owner_lines(content: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(content).ok()?;
    let lines: Vec<&str> = text.lines().take(5).collect();
    (lines.len() == 5).then(|| lines.iter().map(|l| format!("{l}\n")).collect())
}

impl S3Provider {
    /// Prepara o acesso (nada é enviado). Use [`StorageProvider::check`]
    /// para conferir o bucket e a credencial.
    pub fn connect(target: S3Target, auth: S3Auth, temp_dir: &str) -> Result<Self, StorageError> {
        if auth.access_key.trim().is_empty() || auth.secret.is_empty() {
            return Err(StorageError::AuthFailed(
                "chave de acesso ou segredo vazios".into(),
            ));
        }
        Ok(Self {
            http: Arc::new(Http {
                agent: agent(),
                target,
                auth,
            }),
            temp_dir: Key::new(temp_dir)?,
            shared: Arc::new(Shared::default()),
            lease_times: (LEASE_RENEW, LEASE_STALE),
            #[cfg(feature = "fault-injection")]
            faults: Mutex::new((None, 0)),
        })
    }

    /// Prazos da reserva (testes usam prazos curtos).
    pub fn with_lease_times(mut self, renew: Duration, stale: Duration) -> Self {
        self.lease_times = (renew, stale);
        self
    }

    pub fn target(&self) -> &S3Target {
        &self.http.target
    }

    fn object(&self, key: &Key) -> String {
        self.http.target.object(key.as_str())
    }

    /// Confere de verdade o que a gravação segura exige, num objeto de
    /// prova na pasta de temporários da cópia: `If-None-Match: *` recusa
    /// sobrescrever, `If-Match` com versão errada recusa e com a certa
    /// substitui. Servidor que aceita e ignora a condição é recusado. Usado
    /// no cadastro e a cada envio. O objeto de prova fica (nada é apagado).
    pub fn check_capabilities(&self) -> Result<(), StorageError> {
        let probe = self.object(&self.temp_dir.join(&format!("{PROBE_NAME}{TEMP_SUFFIX}"))?);
        let op = "conferir servidor";
        let unsupported = |what: &str| {
            StorageError::Unsupported(format!(
                "o servidor {what}; a cópia poderia ser sobrescrita sem aviso"
            ))
        };
        let refused = |r: &Resp| r.status == 412;
        let first = self.http.put(
            op,
            &probe,
            b"panda-teste-a",
            Some(("if-none-match", "*".into())),
        )?;
        if !first.ok() && !refused(&first) {
            return Err(match first.status {
                400 | 501 => unsupported("não aceita gravação condicional (If-None-Match)"),
                _ => self.http.status_err(op, &first),
            });
        }
        let again = self.http.put(
            op,
            &probe,
            b"panda-teste-b",
            Some(("if-none-match", "*".into())),
        )?;
        if again.ok() {
            return Err(unsupported(
                "ignora If-None-Match (aceitou gravar por cima)",
            ));
        }
        if !refused(&again) {
            return Err(self.http.status_err(op, &again));
        }
        let h = self.http.head(op, &probe)?;
        let etag = match (h.ok(), h.etag) {
            (true, Some(e)) => e,
            _ => return Err(unsupported("não informa a versão (ETag) do objeto")),
        };
        let wrong = self.http.put(
            op,
            &probe,
            b"panda-teste-c",
            Some(("if-match", "\"00000000000000000000000000000000\"".into())),
        )?;
        if wrong.ok() {
            return Err(unsupported(
                "ignora If-Match (substituiu uma versão que não era a lida)",
            ));
        }
        if !refused(&wrong) {
            return Err(match wrong.status {
                400 | 501 => unsupported("não aceita gravação condicional (If-Match)"),
                _ => self.http.status_err(op, &wrong),
            });
        }
        let right = self
            .http
            .put(op, &probe, b"panda-teste-d", Some(("if-match", etag)))?;
        if !right.ok() {
            return Err(unsupported("recusou If-Match com a versão certa"));
        }
        let back = self.http.get(op, &probe, 64)?;
        if !back.ok() || back.body != b"panda-teste-d" {
            return Err(unsupported("não devolveu o que foi gravado"));
        }
        Ok(())
    }

    #[cfg(feature = "fault-injection")]
    fn count_put(&self) -> u32 {
        match self.faults.lock() {
            Ok(mut f) => {
                f.1 += 1;
                f.1
            }
            Err(_) => 0,
        }
    }

    #[cfg(feature = "fault-injection")]
    fn fault(&self) -> Option<crate::PutFault> {
        self.faults.lock().ok().and_then(|f| f.0)
    }

    #[cfg(feature = "fault-injection")]
    fn after_put(&self) {
        if let Ok(f) = self.faults.lock()
            && let (Some(crate::PutFault::CrashAfter(n)), done) = *f
            && done >= n
        {
            std::process::exit(86);
        }
    }

    /// Lista `prefix` com `/` como separador: (objetos com nome relativo e
    /// tamanho, subpastas).
    fn list_prefix(&self, prefix: &str) -> Result<(Vec<Entry>, Vec<String>), StorageError> {
        let op = "listar no servidor";
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut token: Option<String> = None;
        let mut seen_tokens = std::collections::HashSet::new();
        loop {
            let mut req = Req::new("GET", "");
            req.query = vec![
                ("list-type", "2".into()),
                ("delimiter", "/".into()),
                ("prefix", prefix.to_owned()),
            ];
            if let Some(t) = &token {
                req.query.push(("continuation-token", t.clone()));
            }
            let r = self.http.call(op, &req)?;
            if !r.ok() {
                return Err(self.http.status_err(op, &r));
            }
            let bad = || StorageError::Io {
                op,
                detail: "resposta de listagem malformada".into(),
            };
            let text = std::str::from_utf8(&r.body).map_err(|_| bad())?;
            // Os elementos são lidos pelo nome literal: resposta em outra
            // forma (prefixo de namespace) não pode virar "pasta vazia".
            if !text.contains("<ListBucketResult") {
                return Err(bad());
            }
            for c in xml::blocks(text, "Contents").ok_or_else(bad)? {
                let k = xml::first(c, "Key").ok_or_else(bad)?;
                let size: u64 = xml::first(c, "Size")
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(bad)?;
                let name = k.strip_prefix(prefix).ok_or_else(bad)?;
                if !name.is_empty() && !name.contains('/') {
                    files.push(Entry {
                        name: name.to_owned(),
                        size,
                    });
                }
            }
            for p in xml::blocks(text, "CommonPrefixes").ok_or_else(bad)? {
                let k = xml::first(p, "Prefix").ok_or_else(bad)?;
                let name = k
                    .strip_prefix(prefix)
                    .and_then(|n| n.strip_suffix('/'))
                    .ok_or_else(bad)?;
                if !name.is_empty() && !name.contains('/') {
                    dirs.push(name.to_owned());
                }
            }
            let truncated = xml::first(text, "IsTruncated").as_deref() == Some("true");
            token = xml::first(text, "NextContinuationToken");
            if !truncated {
                break;
            }
            match &token {
                // Servidor que repete o marcador: listagem sem fim.
                Some(t) if seen_tokens.insert(t.clone()) => {}
                _ => return Err(bad()),
            }
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        dirs.sort();
        dirs.dedup();
        Ok((files, dirs))
    }

    /// A reserva continua deste processo? (Pela renovação.)
    fn lease_held(&self) -> Result<(), StorageError> {
        if self.shared.lease_lost.load(Ordering::SeqCst) {
            return Err(StorageError::Busy);
        }
        // Sem confirmação há metade do prazo (computador suspenso, rede
        // fora): outro pode ter assumido; não publica mais nada.
        if self
            .shared
            .since_ok()
            .is_some_and(|d| d > self.lease_times.1 / 2)
        {
            self.shared.lease_lost.store(true, Ordering::SeqCst);
            return Err(StorageError::Busy);
        }
        Ok(())
    }

    /// Como [`lease_held`](Self::lease_held), relendo a reserva agora: antes
    /// de substituir um arquivo (fatias de chave).
    fn lease_confirmed(&self) -> Result<(), StorageError> {
        self.lease_held()?;
        let current = self
            .shared
            .lease
            .lock()
            .ok()
            .and_then(|l| l.as_ref().map(|s| (s.object.clone(), s.owner.clone())));
        if let Some((object, owner)) = current {
            let r = self.http.get("ler reserva no servidor", &object, 1024)?;
            if !r.ok() || owner_lines(&r.body).as_deref() != Some(owner.as_str()) {
                self.shared.lease_lost.store(true, Ordering::SeqCst);
                return Err(StorageError::Busy);
            }
        }
        Ok(())
    }

    /// Objeto que este processo acabou de criar e que reprovou na
    /// releitura: regravado vazio, só se ainda for a versão gravada agora
    /// (`If-Match`). Nada é apagado; o próximo envio o vê com tamanho
    /// diferente e o substitui (ver `put_new`).
    fn quarantine(&self, object: &str, e: &StorageError, etag: Option<String>) {
        if !matches!(e, StorageError::VerifyFailed(_)) {
            return;
        }
        let Some(etag) = etag else { return };
        match self.http.put(
            "isolar arquivo reprovado",
            object,
            b"",
            Some(("if-match", etag)),
        ) {
            Ok(r) if r.ok() => tracing::warn!("arquivo reprovado na releitura regravado vazio"),
            _ => tracing::warn!("arquivo reprovado na releitura não pôde ser isolado"),
        }
    }

    /// Lê `object` inteiro e compara com `data` (BLAKE3).
    fn read_back(&self, key: &Key, object: &str, data: &[u8]) -> Result<(), StorageError> {
        let r = self
            .http
            .get("reler arquivo no servidor", object, data.len() as u64)?;
        if r.status == 413 || (r.ok() && blake3::hash(&r.body) != blake3::hash(data)) {
            return Err(StorageError::VerifyFailed(key.to_string()));
        }
        if !r.ok() {
            return Err(self.http.status_err("reler arquivo no servidor", &r));
        }
        Ok(())
    }
}

/// Reserva S3: enquanto existir, renova o objeto; ao liberar, regrava-o
/// como livre (se ainda for deste processo).
struct S3Lease {
    http: Arc<Http>,
    shared: Arc<Shared>,
    id: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl fmt::Debug for S3Lease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Lease").finish_non_exhaustive()
    }
}

impl Drop for S3Lease {
    fn drop(&mut self) {
        if let Ok(mut s) = self.shared.stop.lock() {
            *s = true;
        }
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Ok(mut a) = ACTIVE_LEASES.lock() {
            a.retain(|x| x != &self.id);
        }
        let state = self.shared.lease.lock().ok().and_then(|mut l| l.take());
        if self.shared.lease_lost.load(Ordering::SeqCst) {
            return;
        }
        if let Some(s) = state {
            // Falhou? A reserva vence sozinha (prazo).
            let r = self.http.put(
                "liberar reserva no servidor",
                &s.object,
                LEASE_FREE.as_bytes(),
                Some(("if-match", s.etag)),
            );
            if !r.as_ref().is_ok_and(Resp::ok) {
                tracing::warn!("reserva S3 não liberada; vence pelo prazo");
            }
        }
    }
}

fn renew_loop(http: &Http, shared: &Shared, every: Duration, stale: Duration) {
    loop {
        if shared.lease_lost.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stop) = shared.stop.lock() else { return };
        let (stop, _) = match shared.wake.wait_timeout_while(stop, every, |s| !*s) {
            Ok(v) => v,
            Err(_) => return,
        };
        if *stop {
            return;
        }
        drop(stop);
        let Ok(mut guard) = shared.lease.lock() else {
            return;
        };
        let Some(s) = guard.as_mut() else { return };
        s.renewals += 1;
        let content = format!("{}{}\n", s.owner, s.renewals);
        let r = http.put(
            "renovar reserva no servidor",
            &s.object,
            content.as_bytes(),
            Some(("if-match", s.etag.clone())),
        );
        match r {
            Ok(r) if r.ok() && r.etag.is_some() => {
                s.etag = r.etag.unwrap_or_default();
                shared.mark_ok();
            }
            _ => {
                // Erro passageiro ou resposta perdida: a reserva ainda é
                // deste processo? Só a perde se outro a tem.
                match http.get("ler reserva no servidor", &s.object, 1024) {
                    Ok(c)
                        if c.ok() && owner_lines(&c.body).as_deref() == Some(s.owner.as_str()) =>
                    {
                        if let Some(e) = c.etag {
                            s.etag = e;
                        }
                        if c.body == content.as_bytes() {
                            shared.mark_ok();
                        }
                    }
                    Ok(c) if c.ok() || c.status == 404 => {
                        shared.lease_lost.store(true, Ordering::SeqCst);
                        tracing::warn!("reserva do destino S3 perdida (outro processo a tem)");
                        return;
                    }
                    _ => {
                        if shared.since_ok().is_some_and(|d| d > stale / 2) {
                            shared.lease_lost.store(true, Ordering::SeqCst);
                            tracing::warn!("reserva do destino S3 perdida (servidor sem resposta)");
                            return;
                        }
                        tracing::warn!(
                            "renovação da reserva S3 falhou; nova tentativa na próxima volta"
                        );
                    }
                }
            }
        }
    }
}

impl StorageProvider for S3Provider {
    fn location(&self) -> String {
        self.http.target.location()
    }

    fn medium(&self) -> Medium {
        Medium::Network
    }

    fn has_directories(&self) -> bool {
        false
    }

    fn check(&self) -> Result<(), StorageError> {
        let op = "abrir bucket no servidor";
        let mut req = Req::new("GET", "");
        req.query = vec![
            ("list-type", "2".into()),
            ("max-keys", "1".into()),
            ("prefix", self.http.target.dir_prefix(None)),
        ];
        let r = self.http.call(op, &req)?;
        if r.ok() {
            Ok(())
        } else {
            Err(self.http.status_err(op, &r))
        }
    }

    fn create_root(&self) -> Result<(), StorageError> {
        // Pastas não existem no S3; o bucket precisa existir (criado pelo
        // usuário no serviço).
        Ok(())
    }

    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError> {
        let object = self.object(key);
        let op = "reservar destino";
        let id = uuid::Uuid::new_v4().to_string();
        let owner = lease_content(&id);
        let content = format!("{owner}0\n");
        for _ in 0..2 {
            let cur = self.http.get(op, &object, 1024)?;
            let cond = match cur.status {
                404 => ("if-none-match", "*".to_owned()),
                s if (200..300).contains(&s) => {
                    let etag = cur.etag.clone().ok_or_else(|| {
                        StorageError::Unsupported("o servidor não informa a versão (ETag)".into())
                    })?;
                    if cur.body != LEASE_FREE.as_bytes() {
                        let gone = owner_lines(&cur.body).is_some_and(|o| owner_gone(o.as_bytes()));
                        let now = cur
                            .date
                            .as_deref()
                            .and_then(parse_http_date)
                            .unwrap_or_else(SystemTime::now);
                        let Some(modified) = cur.last_modified.as_deref().and_then(parse_http_date)
                        else {
                            return Err(StorageError::Unsupported(
                                "o servidor não informa a data dos arquivos (Last-Modified): não há como saber se a reserva foi abandonada".into(),
                            ));
                        };
                        let stale =
                            now.duration_since(modified).unwrap_or_default() >= self.lease_times.1;
                        if !gone && !stale {
                            return Err(StorageError::Busy);
                        }
                        tracing::warn!(
                            destino = %self.location(),
                            "reserva abandonada assumida"
                        );
                    }
                    ("if-match", etag)
                }
                _ => return Err(self.http.status_err(op, &cur)),
            };
            let r = self.http.put(op, &object, content.as_bytes(), Some(cond))?;
            if r.status == 412 {
                continue; // outro processo mexeu no meio: tenta de novo
            }
            if !r.ok() {
                return Err(self.http.status_err(op, &r));
            }
            let etag = r.etag.ok_or_else(|| {
                StorageError::Unsupported("o servidor não informa a versão (ETag)".into())
            })?;
            self.shared.lease_lost.store(false, Ordering::SeqCst);
            if let Ok(mut s) = self.shared.stop.lock() {
                *s = false;
            }
            if let Ok(mut l) = self.shared.lease.lock() {
                *l = Some(LeaseState {
                    object,
                    owner,
                    etag,
                    renewals: 0,
                });
            }
            if let Ok(mut a) = ACTIVE_LEASES.lock() {
                a.push(id.clone());
            }
            self.shared.mark_ok();
            let (http, shared, (every, stale)) =
                (self.http.clone(), self.shared.clone(), self.lease_times);
            let thread = std::thread::Builder::new()
                .name("panda-s3-reserva".into())
                .spawn(move || renew_loop(&http, &shared, every, stale))
                .map_err(|e| StorageError::Io {
                    op,
                    detail: format!("não foi possível iniciar a renovação ({e})"),
                })?;
            return Ok(Box::new(S3Lease {
                http: self.http.clone(),
                shared: self.shared.clone(),
                id,
                thread: Some(thread),
            }));
        }
        Err(StorageError::Busy)
    }

    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError> {
        Ok(self
            .list_prefix(&self.http.target.dir_prefix(Some(dir.as_str())))?
            .0)
    }

    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError> {
        self.list_prefix(&self.http.target.dir_prefix(None))
    }

    fn ensure_dir(&self, _dir: &Key) -> Result<(), StorageError> {
        Ok(())
    }

    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError> {
        Ok(self
            .list_prefix(&self.http.target.dir_prefix(Some(dir.as_str())))?
            .1)
    }

    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError> {
        let op = "ler arquivo no servidor";
        let r = self.http.head(op, &self.object(key))?;
        match r.status {
            404 => Ok(None),
            s if (200..300).contains(&s) => {
                Ok(Some(r.content_length.ok_or_else(|| StorageError::Io {
                    op,
                    detail: "o servidor não informou o tamanho".into(),
                })?))
            }
            _ => Err(self.http.status_err(op, &r)),
        }
    }

    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError> {
        let op = "ler arquivo no servidor";
        let r = self.http.get(op, &self.object(key), limit)?;
        match r.status {
            404 => Err(StorageError::NotFound(key.to_string())),
            413 => Err(StorageError::TooLarge(key.to_string(), limit)),
            s if (200..300).contains(&s) => {
                if r.body.len() as u64 > limit {
                    return Err(StorageError::TooLarge(key.to_string(), limit));
                }
                Ok(r.body)
            }
            _ => Err(self.http.status_err(op, &r)),
        }
    }

    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError> {
        self.lease_held()?;
        let object = self.object(key);
        let op = "gravar arquivo no servidor";
        #[cfg(feature = "fault-injection")]
        let n = self.count_put();
        #[cfg(feature = "fault-injection")]
        match self.fault() {
            Some(crate::PutFault::DisconnectAt(k)) if k == n => {
                return Err(StorageError::Unavailable(
                    "falha injetada: conexão perdida".into(),
                ));
            }
            Some(crate::PutFault::PlantBeforePublish(k)) if k == n => {
                let mut other = data.to_vec();
                other.push(0xff);
                let _ = self.http.put(op, &object, &other, None);
            }
            _ => {}
        }
        #[cfg(feature = "fault-injection")]
        let sent: Vec<u8> = match self.fault() {
            Some(crate::PutFault::CorruptAt(k)) if k == n && !data.is_empty() => {
                let mut c = data.to_vec();
                c[0] ^= 0xff;
                c
            }
            _ => data.to_vec(),
        };
        #[cfg(not(feature = "fault-injection"))]
        let sent = data;
        let r = self
            .http
            .put(op, &object, &sent, Some(("if-none-match", "*".into())))?;
        if r.status == 412 {
            // Já existe: igual = envio retomado; diferente = conflito.
            let cur = self.http.get(op, &object, data.len() as u64)?;
            if cur.ok() && cur.body == data {
                return Ok(PutOutcome::AlreadyIdentical);
            }
            // Vazio: isolado por um envio anterior que reprovou a releitura
            // (nenhum arquivo do repositório tem 0 bytes). Substituído só
            // se continuar sendo essa versão.
            if cur.ok() && cur.body.is_empty() && !data.is_empty() {
                let etag = cur.etag.ok_or_else(|| {
                    StorageError::Unsupported("o servidor não informa a versão (ETag)".into())
                })?;
                let again = self.http.put(op, &object, data, Some(("if-match", etag)))?;
                if again.status == 412 {
                    return Err(StorageError::Conflict(key.to_string()));
                }
                if !again.ok() {
                    return Err(self.http.status_err(op, &again));
                }
                if let Err(e) = self.read_back(key, &object, data) {
                    self.quarantine(&object, &e, again.etag);
                    return Err(e);
                }
                return Ok(PutOutcome::Created);
            }
            if cur.ok() || cur.status == 413 {
                return Err(StorageError::Conflict(key.to_string()));
            }
            return Err(self.http.status_err(op, &cur));
        }
        if !r.ok() {
            return Err(self.http.status_err(op, &r));
        }
        #[cfg(feature = "fault-injection")]
        if let Some(crate::PutFault::ShrinkAfterPublish(k)) = self.fault()
            && k == n
            && let Some(etag) = r.etag.clone()
        {
            let short = &data[..data.len() / 2];
            let _ = self.http.put(op, &object, short, Some(("if-match", etag)));
        }
        if let Err(e) = self.read_back(key, &object, data) {
            self.quarantine(&object, &e, r.etag);
            return Err(e);
        }
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(PutOutcome::Created)
    }

    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError> {
        self.lease_confirmed()?;
        let object = self.object(key);
        let op = "substituir arquivo no servidor";
        let cur = self.http.head(op, &object)?;
        let cond = match cur.status {
            404 => ("if-none-match", "*".to_owned()),
            s if (200..300).contains(&s) => (
                "if-match",
                cur.etag.ok_or_else(|| {
                    StorageError::Unsupported("o servidor não informa a versão (ETag)".into())
                })?,
            ),
            _ => return Err(self.http.status_err(op, &cur)),
        };
        #[cfg(feature = "fault-injection")]
        {
            let n = self.count_put();
            if self.fault() == Some(crate::PutFault::PlantBeforePublish(n)) {
                // Outro processo troca o objeto entre a leitura da versão e
                // a gravação.
                let _ = self.http.put(op, &object, b"plantado por outro", None);
            }
        }
        let r = self.http.put(op, &object, data, Some(cond))?;
        if r.status == 412 {
            // Mudou entre a leitura e a gravação: outro processo mexeu.
            return Err(StorageError::Busy);
        }
        if !r.ok() {
            return Err(self.http.status_err(op, &r));
        }
        self.read_back(key, &object, data)?;
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(())
    }

    fn clean_temp(&self) -> Result<u32, StorageError> {
        // Não há temporários no S3 (o PUT é atômico) e nada é apagado.
        Ok(0)
    }

    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError> {
        let t = &self.http.target;
        let segs: Vec<&str> = t.prefix.split('/').filter(|s| !s.is_empty()).collect();
        let levels = if ancestors { segs.len() } else { 0 };
        for up in 0..=levels {
            let base = segs[..segs.len() - up].join("/");
            let object = if base.is_empty() {
                format!("{}/{name}", self.temp_dir)
            } else {
                format!("{base}/{}/{name}", self.temp_dir)
            };
            let r = self.http.head("procurar marca no servidor", &object)?;
            match r.status {
                404 => {}
                s if (200..300).contains(&s) => return Ok(Some(up)),
                _ => return Err(self.http.status_err("procurar marca no servidor", &r)),
            }
        }
        Ok(None)
    }

    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<crate::PutFault>) {
        if let Ok(mut f) = self.faults.lock() {
            *f = (fault, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::lease::LEASE_MAGIC;

    #[test]
    fn the_default_port_written_out_is_the_same_address() {
        for (url, loc) in [
            (
                "https://s3.exemplo.com:443/b-x/pc",
                "https://s3.exemplo.com/b-x/pc",
            ),
            ("http://127.0.0.1:80/b-x", "http://127.0.0.1/b-x"),
            (
                "https://s3.exemplo.com:8443/b-x",
                "https://s3.exemplo.com:8443/b-x",
            ),
        ] {
            let t = S3Target::parse(url, "us-east-1", Some(Addressing::Path)).unwrap();
            assert_eq!(t.location(), loc);
        }
        let t = S3Target::parse("https://s3.exemplo.com:443/b-x", "r", None).unwrap();
        assert_eq!(t.port, None);
    }

    #[test]
    fn addresses_are_parsed_strictly() {
        let t = S3Target::parse(
            "https://S3.us-east-1.amazonaws.com/meu-bucket/pc/casa",
            "us-east-1",
            None,
        )
        .unwrap();
        assert_eq!(t.host, "s3.us-east-1.amazonaws.com");
        assert_eq!(
            (t.bucket.as_str(), t.prefix.as_str()),
            ("meu-bucket", "pc/casa")
        );
        assert_eq!(t.addressing, Addressing::VirtualHost);
        assert_eq!(
            t.location(),
            "https://s3.us-east-1.amazonaws.com/meu-bucket/pc/casa"
        );
        assert_eq!(
            t.request_parts("pc/casa/x"),
            (
                "meu-bucket.s3.us-east-1.amazonaws.com".into(),
                "/pc/casa/x".into()
            )
        );
        let t = S3Target::parse("http://127.0.0.1:8333/b-1/", "us-east-1", None).unwrap();
        assert_eq!(
            (t.port, t.prefix.as_str(), t.addressing),
            (Some(8333), "", Addressing::Path)
        );
        assert_eq!(
            t.request_parts("x"),
            ("127.0.0.1:8333".into(), "/b-1/x".into())
        );
        assert_eq!(t.dir_prefix(Some("objects")), "objects/");
        for bad in [
            "http://exemplo.com/bucket",
            "ftp://x/bucket",
            "https://chave:segredo@x/bucket",
            "https://x/Bucket",
            "https://x/ab",
            "https://x/bucket/../y",
            "https://x/bucket/a b",
            "https://x:0/bucket",
            "https:///bucket",
        ] {
            assert!(
                matches!(
                    S3Target::parse(bad, "us-east-1", None),
                    Err(StorageError::InvalidLocation(_))
                ),
                "{bad}"
            );
        }
        assert!(S3Target::parse("https://x/bucket", "", None).is_err());
        assert!(S3Target::parse("https://x/bucket", "us east", None).is_err());
    }

    #[test]
    fn http_dates_and_amz_dates() {
        let t = parse_http_date("Sun, 06 Dec 2026 04:22:05 GMT").unwrap();
        assert_eq!(amz_date(t), "20261206T042205Z");
        assert!(parse_http_date("ontem").is_none());
    }

    #[test]
    fn the_secret_never_shows_in_debug() {
        let a = S3Auth {
            access_key: "AKIA".into(),
            secret: Zeroizing::new("segredo-muito-secreto".into()),
        };
        assert!(!format!("{a:?}").contains("segredo-muito"));
    }

    #[test]
    fn lease_owner_lines() {
        let c = format!("{LEASE_MAGIC}\nid\npc\nguid\n12\n7\n");
        assert_eq!(
            owner_lines(c.as_bytes()).unwrap(),
            format!("{LEASE_MAGIC}\nid\npc\nguid\n12\n")
        );
        assert!(owner_lines(b"curto\n").is_none());
        assert!(owner_lines(LEASE_FREE.as_bytes()).is_none());
    }
}
