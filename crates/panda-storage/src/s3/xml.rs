//! Leitura mínima das respostas XML do S3 (ListObjectsV2 e erros). Só
//! procura os elementos que o destino usa; resposta fora do esperado vira
//! erro, nunca pânico.

/// Texto de cada `<tag>...</tag>` dentro de `xml`, na ordem, com as
/// entidades XML resolvidas. `None` = resposta malformada.
pub(crate) fn all(xml: &str, tag: &str) -> Option<Vec<String>> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let j = after.find(&close)?;
        out.push(unescape(&after[..j])?);
        rest = &after[j + close.len()..];
    }
    Some(out)
}

/// Primeiro `<tag>...</tag>`.
pub(crate) fn first(xml: &str, tag: &str) -> Option<String> {
    all(xml, tag)?.into_iter().next()
}

/// Blocos `<tag>...</tag>` (conteúdo cru, para ler os filhos).
pub(crate) fn blocks<'a>(xml: &'a str, tag: &str) -> Option<Vec<&'a str>> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let j = after.find(&close)?;
        out.push(&after[..j]);
        rest = &after[j + close.len()..];
    }
    Some(out)
}

fn unescape(s: &str) -> Option<String> {
    if s.contains("<![CDATA[") || s.contains('<') {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let j = after.find(';')?;
        let ent = &after[..j];
        let c = match ent {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let n = if let Some(h) = ent.strip_prefix("#x") {
                    u32::from_str_radix(h, 16).ok()?
                } else {
                    ent.strip_prefix('#')?.parse().ok()?
                };
                char::from_u32(n)?
            }
        };
        out.push(c);
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn list_response_is_read() {
        let x = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult><Name>b</Name><Prefix>c/</Prefix><IsTruncated>true</IsTruncated>
<Contents><Key>c/a&amp;b</Key><Size>12</Size><ETag>&quot;x&quot;</ETag></Contents>
<Contents><Key>c/&#233;</Key><Size>0</Size></Contents>
<CommonPrefixes><Prefix>c/objects/</Prefix></CommonPrefixes>
<NextContinuationToken>tok+/=</NextContinuationToken></ListBucketResult>"#;
        let c = blocks(x, "Contents").unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(first(c[0], "Key").unwrap(), "c/a&b");
        assert_eq!(first(c[0], "ETag").unwrap(), "\"x\"");
        assert_eq!(first(c[1], "Key").unwrap(), "c/\u{e9}");
        let p = blocks(x, "CommonPrefixes").unwrap();
        assert_eq!(first(p[0], "Prefix").unwrap(), "c/objects/");
        assert_eq!(first(x, "NextContinuationToken").unwrap(), "tok+/=");
        assert_eq!(first(x, "IsTruncated").unwrap(), "true");
    }

    #[test]
    fn malformed_is_none_not_panic() {
        assert!(all("<Key>sem fim", "Key").is_none());
        assert!(all("<Key>a&bogus</Key>", "Key").is_none());
        assert!(all("<Key>&#xFFFFFFFF;</Key>", "Key").is_none());
        assert!(all("<Key><![CDATA[x]]></Key>", "Key").is_none());
        assert_eq!(all("nada", "Key").unwrap(), Vec::<String>::new());
    }
}
