//! Spike da Fase 9c: os mesmos critérios com o SDK oficial `aws-sdk-s3`.
//! Uso: s3-awssdk-poc <endpoint> <região> <bucket> <chave> <arquivo do segredo>
use aws_sdk_s3::primitives::ByteStream;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secret = std::fs::read_to_string(&a[5]).unwrap().trim().to_owned();
    let creds = aws_credential_types::Credentials::new(&a[4], secret, None, None, "spike");
    let conf = aws_sdk_s3::Config::builder()
        .endpoint_url(&a[1])
        .region(aws_sdk_s3::config::Region::new(a[2].clone()))
        .credentials_provider(creds)
        .force_path_style(true)
        .build();
    let c = aws_sdk_s3::Client::from_conf(conf);
    let key = format!("spike-sdk/{}", std::process::id());
    let put = |body: &'static [u8]| c.put_object().bucket(&a[3]).key(&key).body(ByteStream::from_static(body));
    let r = put(b"um").if_none_match("*").send().await;
    println!("put If-None-Match: {:?}", r.as_ref().map(|r| r.e_tag().map(str::to_owned)).map_err(|e| format!("{e:?}")));
    let etag = r.unwrap().e_tag().unwrap().to_owned();
    let r = put(b"dois").if_none_match("*").send().await;
    println!("put If-None-Match de novo: {}", if r.is_err() { "recusado (respeita)" } else { "ACEITO" });
    let r = put(b"tres").if_match("\"0000\"").send().await;
    println!("put If-Match errado: {}", if r.is_err() { "recusado (respeita)" } else { "ACEITO" });
    let r = put(b"quatro").if_match(etag).send().await;
    println!("put If-Match certo: {}", if r.is_ok() { "ok" } else { "FALHOU" });
}
