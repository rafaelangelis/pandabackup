//! Portas para o fuzzing (crate `panda-fuzz`, Fase 13a). Não são API:
//! chamam a mesma leitura que os destinos fazem com o que vem do servidor.

use crate::s3;

/// Página de ListObjectsV2: (arquivos, pastas, truncada, marcador).
pub type ListPage = (Vec<(String, u64)>, Vec<String>, bool, Option<String>);

/// Lê uma página de ListObjectsV2 vinda do servidor.
pub fn s3_list(text: &str, prefix: &str) -> Option<ListPage> {
    let p = s3::parse_list_page(text, prefix)?;
    Some((
        p.files.into_iter().map(|e| (e.name, e.size)).collect(),
        p.dirs,
        p.truncated,
        p.token,
    ))
}

/// Lê uma página de ListObjectVersions: (nomes, próxima página?).
pub fn s3_versions(text: &str, prefix: &str) -> Option<(Vec<String>, bool)> {
    let p = s3::parse_versions_page(text, prefix)?;
    Some((
        p.versions.into_iter().map(|v| v.name).collect(),
        p.next.is_some(),
    ))
}

/// Código de erro numa resposta de erro do S3.
pub fn s3_error_code(text: &str) -> Option<String> {
    s3::xml::first(text, "Code")
}

/// Data de um cabeçalho HTTP (`Date`, `Last-Modified`).
pub fn http_date(text: &str) -> bool {
    s3::parse_http_date(text).is_some()
}

/// Linhas do dono numa reserva lida do servidor.
pub fn lease_owner(content: &[u8]) -> Option<String> {
    s3::owner_lines(content)
}

/// A reserva lida do destino é deste computador e o dono já saiu?
pub fn lease_gone(content: &[u8]) -> bool {
    crate::lease::owner_gone(content)
}
