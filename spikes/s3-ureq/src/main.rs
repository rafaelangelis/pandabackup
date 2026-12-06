//! Spike da Fase 9c: S3 com `ureq` 3 (síncrono) + assinatura SigV4 própria
//! (HMAC-SHA-256 das crates `hmac`/`sha2`) + TLS `rustls`/`ring` com os
//! certificados do Windows. Confere, contra servidores reais:
//! 1. vetores oficiais da SigV4 (sem rede);
//! 2. PUT com `If-None-Match: *` (2ª vez = 412), `If-Match` errado = 412,
//!    certo = 200, checksum SHA-256 errado recusado;
//! 3. GET, HEAD, ListObjectsV2, cabeçalho `Date`;
//! 4. servidor desligado = erro em segundos;
//! 5. HTTPS de verdade com os certificados do Windows.
//!
//! Uso: s3-ureq-poc <endpoint> <região> <bucket> <chave> <arquivo do segredo>
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};

type HmacSha256 = Hmac<Sha256>;

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).unwrap();
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Codificação de URI da SigV4 (RFC 3986, maiúsculas; `/` mantida no caminho).
fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

struct Signer<'a> {
    access: &'a str,
    secret: &'a str,
    region: &'a str,
    service: &'a str,
}

impl Signer<'_> {
    /// Devolve o cabeçalho Authorization. `headers`: (nome minúsculo, valor),
    /// todos assinados.
    fn sign(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(String, String)],
        payload_hash: &str,
        amz_date: &str,
    ) -> String {
        let mut q: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
            .collect();
        q.sort();
        let cq = q
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let mut h: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" ")))
            .collect();
        h.sort();
        let ch: String = h.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let sh = h.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
        let canonical = format!(
            "{method}\n{}\n{cq}\n{ch}\n{sh}\n{payload_hash}",
            uri_encode(path, true)
        );
        let date = &amz_date[..8];
        let scope = format!("{date}/{}/{}/aws4_request", self.region, self.service);
        let sts = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical.as_bytes())
        );
        let k = hmac(format!("AWS4{}", self.secret).as_bytes(), date.as_bytes());
        let k = hmac(&k, self.region.as_bytes());
        let k = hmac(&k, self.service.as_bytes());
        let k = hmac(&k, b"aws4_request");
        let sig = hex::encode(hmac(&k, sts.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={sh}, Signature={sig}",
            self.access
        )
    }
}

fn vectors() {
    // Suíte oficial SigV4, caso get-vanilla.
    let s = Signer {
        access: "AKIDEXAMPLE",
        secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        region: "us-east-1",
        service: "service",
    };
    let auth = s.sign(
        "GET",
        "/",
        &[],
        &[
            ("host".into(), "example.amazonaws.com".into()),
            ("x-amz-date".into(), "20150830T123600Z".into()),
        ],
        &sha256_hex(b""),
        "20150830T123600Z",
    );
    assert!(
        auth.ends_with("Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"),
        "{auth}"
    );
    // Documentação do S3 (GetObject com Range).
    let s = Signer {
        access: "AKIAIOSFODNN7EXAMPLE",
        secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        region: "us-east-1",
        service: "s3",
    };
    let empty = sha256_hex(b"");
    let auth = s.sign(
        "GET",
        "/test.txt",
        &[],
        &[
            ("host".into(), "examplebucket.s3.amazonaws.com".into()),
            ("range".into(), "bytes=0-9".into()),
            ("x-amz-content-sha256".into(), empty.clone()),
            ("x-amz-date".into(), "20130524T000000Z".into()),
        ],
        &empty,
        "20130524T000000Z",
    );
    assert!(
        auth.ends_with("Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"),
        "{auth}"
    );
    println!("ok: vetores oficiais da SigV4");
}

struct Client {
    agent: ureq::Agent,
    endpoint: String,
    host: String,
    region: String,
    bucket: String,
    access: String,
    secret: String,
}

struct Resp {
    status: u16,
    etag: Option<String>,
    date: Option<String>,
    body: Vec<u8>,
}

impl Client {
    fn call(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Resp, ureq::Error> {
        let path = if key.is_empty() {
            format!("/{}", self.bucket)
        } else {
            format!("/{}/{key}", self.bucket)
        };
        let amz_date = time::OffsetDateTime::now_utc()
            .format(time::macros::format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .unwrap();
        let ph = sha256_hex(body);
        let mut headers: Vec<(String, String)> = vec![
            ("host".into(), self.host.clone()),
            ("x-amz-content-sha256".into(), ph.clone()),
            ("x-amz-date".into(), amz_date.clone()),
        ];
        for (k, v) in extra {
            headers.push((k.to_lowercase(), (*v).to_owned()));
        }
        let signer = Signer {
            access: &self.access,
            secret: &self.secret,
            region: &self.region,
            service: "s3",
        };
        let auth = signer.sign(method, &path, query, &headers, &ph, &amz_date);
        let mut url = format!("{}{}", self.endpoint, uri_encode(&path, true));
        if !query.is_empty() {
            url.push('?');
            url.push_str(
                &query
                    .iter()
                    .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
                    .collect::<Vec<_>>()
                    .join("&"),
            );
        }
        let mut req = ureq::http::Request::builder().method(method).uri(&url);
        for (k, v) in &headers {
            if k != "host" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
        req = req.header("authorization", auth);
        let req = req.body(body.to_vec()).unwrap();
        let mut r = self.agent.run(req)?;
        let get = |n: &str| {
            r.headers()
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let (etag, date) = (get("etag"), get("date"));
        let status = r.status().as_u16();
        let body = r.body_mut().read_to_vec()?;
        Ok(Resp {
            status,
            etag,
            date,
            body,
        })
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(5)))
        .tls_config(tls)
        .build()
        .new_agent()
}

fn main() {
    vectors();
    let a: Vec<String> = std::env::args().collect();
    let (endpoint, region, bucket, access, secret_file) = (&a[1], &a[2], &a[3], &a[4], &a[5]);
    let secret = std::fs::read_to_string(secret_file).unwrap().trim().to_owned();
    let host = endpoint
        .split_once("://")
        .unwrap()
        .1
        .trim_end_matches('/')
        .to_owned();
    let c = Client {
        agent: agent(Duration::from_secs(30)),
        endpoint: endpoint.trim_end_matches('/').to_owned(),
        host,
        region: region.clone(),
        bucket: bucket.clone(),
        access: access.clone(),
        secret,
    };
    let key = format!(
        "spike/{}",
        time::OffsetDateTime::now_utc().unix_timestamp_nanos()
    );
    let data = b"conteudo do spike";
    let sum = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(data));

    let r = c
        .call("PUT", &key, &[], &[("if-none-match", "*"), ("x-amz-checksum-sha256", &sum)], data)
        .unwrap();
    println!("PUT novo: {} etag={:?} date={:?}", r.status, r.etag, r.date);
    let etag = r.etag.clone().unwrap_or_default();
    let r = c
        .call("PUT", &key, &[], &[("if-none-match", "*")], b"outro")
        .unwrap();
    println!("PUT de novo com If-None-Match:* -> {} (412 = respeita)", r.status);
    let r = c.call("GET", &key, &[], &[], b"").unwrap();
    println!(
        "GET -> {} conteúdo {}",
        r.status,
        if r.body == data { "original" } else { "SOBRESCRITO" }
    );
    let r = c
        .call("PUT", &key, &[], &[("if-match", "\"00000000000000000000000000000000\"")], b"x")
        .unwrap();
    println!("PUT If-Match errado -> {} (412 = respeita)", r.status);
    let r = c
        .call("PUT", &key, &[], &[("if-match", &etag)], b"troca")
        .unwrap();
    println!("PUT If-Match certo -> {} etag={:?}", r.status, r.etag);
    let wrong = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(b"nada"));
    let r = c
        .call(
            "PUT",
            &format!("{key}-sum"),
            &[],
            &[("x-amz-checksum-sha256", &wrong)],
            data,
        )
        .unwrap();
    println!("PUT com checksum errado -> {} (4xx = confere)", r.status);
    let r = c.call("HEAD", &key, &[], &[], b"").unwrap();
    println!("HEAD -> {} etag={:?}", r.status, r.etag);
    let r = c
        .call("GET", "", &[("list-type", "2"), ("prefix", "spike/")], &[], b"")
        .unwrap();
    let body = String::from_utf8_lossy(&r.body);
    println!(
        "LIST -> {} ({} chaves)",
        r.status,
        body.matches("<Key>").count()
    );
    let r = c.call("GET", "nao-existe", &[], &[], b"").unwrap();
    println!("GET inexistente -> {}", r.status);

    // Servidor desligado.
    let dead = Client {
        agent: agent(Duration::from_secs(10)),
        endpoint: "http://127.0.0.1:1".into(),
        host: "127.0.0.1:1".into(),
        ..c
    };
    let t = Instant::now();
    let e = dead.call("GET", "x", &[], &[], b"").err();
    println!("desligado -> {:?} em {:?}", e.map(|e| e.to_string()), t.elapsed());

    // HTTPS de verdade (só handshake e resposta; certificados do Windows).
    let r = agent(Duration::from_secs(20))
        .get("https://s3.amazonaws.com/")
        .call();
    println!(
        "HTTPS AWS -> {:?}",
        r.map(|r| r.status().as_u16()).map_err(|e| e.to_string())
    );
    let r = agent(Duration::from_secs(20))
        .get("https://expired.badssl.com/")
        .call();
    println!(
        "HTTPS certificado vencido -> {:?}",
        r.map(|r| r.status().as_u16()).map_err(|e| e.to_string())
    );
}
