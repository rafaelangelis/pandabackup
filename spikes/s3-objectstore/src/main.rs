//! Spike da Fase 9c: os mesmos critérios com `object_store` (Apache Arrow).
//! Uso: s3-objectstore-poc <endpoint> <região> <bucket> <chave> <arquivo do segredo>
use object_store::aws::AmazonS3Builder;
use object_store::{ObjectStore, ObjectStoreExt, PutMode, PutOptions, UpdateVersion, path::Path};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secret = std::fs::read_to_string(&a[5]).unwrap().trim().to_owned();
    let s3 = AmazonS3Builder::new()
        .with_endpoint(&a[1])
        .with_region(&a[2])
        .with_bucket_name(&a[3])
        .with_access_key_id(&a[4])
        .with_secret_access_key(secret)
        .with_allow_http(true)
        .with_virtual_hosted_style_request(false)
        .with_conditional_put(object_store::aws::S3ConditionalPut::ETagMatch)
        .build()
        .unwrap();
    let key = Path::from(format!("spike-os/{}", std::process::id()));
    let create = PutOptions { mode: PutMode::Create, ..Default::default() };
    let r = s3.put_opts(&key, b"um".to_vec().into(), create.clone()).await;
    println!("put Create: {:?}", r.as_ref().map(|r| r.e_tag.clone()));
    let etag = r.unwrap().e_tag;
    let r = s3.put_opts(&key, b"dois".to_vec().into(), create).await;
    println!("put Create de novo: {:?} (AlreadyExists = respeita)", r.err().map(|e| e.to_string()));
    let upd = |e: Option<String>| PutOptions {
        mode: PutMode::Update(UpdateVersion { e_tag: e, version: None }),
        ..Default::default()
    };
    let r = s3.put_opts(&key, b"tres".to_vec().into(), upd(Some("\"0000\"".into()))).await;
    println!("put Update etag errado: {:?} (Precondition = respeita)", r.err().map(|e| e.to_string()));
    let r = s3.put_opts(&key, b"quatro".to_vec().into(), upd(etag)).await;
    println!("put Update etag certo: {:?}", r.map(|r| r.e_tag));
    let got = s3.get(&key).await.unwrap().bytes().await.unwrap();
    println!("get: {:?}", String::from_utf8_lossy(&got));
}
