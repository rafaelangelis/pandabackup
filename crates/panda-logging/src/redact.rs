//! Redaction de dados sensíveis.
//!
//! Duas camadas:
//! 1. **Por tipo**: valores sensíveis são embrulhados em [`Sensitive`], cujo
//!    `Debug`/`Display` nunca mostram o conteúdo.
//! 2. **Defensiva, por linha**: toda linha de log passa por [`Redactor`]
//!    antes de ser gravada, removendo campos com nome de segredo, sequências
//!    longas de hex/base64 (chaves, tokens) e o caminho do perfil do usuário.
//!
//! A camada 2 é rede de segurança, não substitui a 1.

use regex::Regex;
use std::borrow::Cow;
use std::fmt;

/// Texto que substitui valores removidos.
pub const REDACTED: &str = "[REDACTED]";

/// Embrulha um valor sensível. `Debug` e `Display` imprimem `[REDACTED]`.
#[derive(Clone, PartialEq, Eq)]
pub struct Sensitive<T>(T);

impl<T> Sensitive<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Acesso explícito ao valor. O nome deixa o uso visível em revisão.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> fmt::Display for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Nomes de campo cujo valor é sempre removido (sem diferenciar caixa).
/// Termos que, se aparecerem em qualquer parte do nome do campo, marcam
/// segredo (ex.: `user_password`, `access_token`).
const SECRET_NAME_PARTS: &str = "password|passwd|senha|passphrase|secret|token|credential|authorization|private_key|master_key|catalog_key|recovery_key|api_key|apikey";
/// Nomes que só são segredo quando são o nome inteiro do campo (`key` em
/// `object_key` não é segredo).
const SECRET_NAMES_EXACT: &str = "key|chave";

fn secret_field_pattern() -> String {
    format!("(?:[a-z0-9_]*(?:{SECRET_NAME_PARTS})[a-z0-9_]*|{SECRET_NAMES_EXACT})")
}

/// Aplica as regras de redaction a uma linha de log já formatada
/// (JSON ou texto).
#[derive(Debug)]
pub struct Redactor {
    json_field: Regex,
    text_field: Regex,
    long_hex: Regex,
    long_b64: Regex,
    /// Variantes do caminho do perfil (`C:\Users\x` e `C:\\Users\\x`), já
    /// escapadas para regex, sem diferenciar maiúsculas.
    profile: Option<Regex>,
}

impl Redactor {
    /// `user_profile`: caminho do perfil do usuário (ex.: `%USERPROFILE%`),
    /// substituído por `%USERPROFILE%` nas linhas.
    pub fn new(user_profile: Option<&str>) -> Self {
        // Os padrões são constantes; falha aqui é bug de programação e é
        // coberta pelos testes. Ainda assim, nunca derrubamos o processo:
        // um padrão inválido vira um que nunca casa.
        let compile = |p: &str| Regex::new(p).unwrap_or_else(|_| never_matches());

        let names = secret_field_pattern();
        let json_field = compile(&format!(
            r#"(?i)("{names}"\s*:\s*)("(?:[^"\\]|\\.)*"|[^,}}\]]+)"#
        ));
        let text_field = compile(&format!(
            r#"(?i)\b({names}\s*[=:]\s*)("(?:[^"\\]|\\.)*"|\S+)"#
        ));
        let long_hex = compile(r"(?i)\b[0-9a-f]{32,}\b");
        let long_b64 = compile(r"[A-Za-z0-9+/_-]{40,}={0,2}");

        let profile = user_profile
            .map(str::trim)
            .filter(|p| p.len() >= 3)
            .and_then(|p| {
                let plain = regex::escape(p.trim_end_matches('\\'));
                let json = regex::escape(&p.trim_end_matches('\\').replace('\\', "\\\\"));
                Regex::new(&format!("(?i)(?:{json}|{plain})")).ok()
            });

        Self {
            json_field,
            text_field,
            long_hex,
            long_b64,
            profile,
        }
    }

    /// Redator configurado com o perfil do usuário atual (variável
    /// `USERPROFILE`), se existir.
    pub fn for_current_user() -> Self {
        let profile = std::env::var("USERPROFILE").ok();
        Self::new(profile.as_deref())
    }

    pub fn redact<'a>(&self, line: &'a str) -> Cow<'a, str> {
        let mut out: Cow<'a, str> = Cow::Borrowed(line);
        let replace = |s: Cow<'a, str>, re: &Regex, rep: &str| -> Cow<'a, str> {
            match re.replace_all(&s, rep) {
                Cow::Borrowed(_) => s,
                Cow::Owned(o) => Cow::Owned(o),
            }
        };
        out = replace(out, &self.json_field, &format!("${{1}}\"{REDACTED}\""));
        out = replace(out, &self.text_field, &format!("${{1}}{REDACTED}"));
        if let Some(profile) = &self.profile {
            out = replace(out, profile, "%USERPROFILE%");
        }
        out = replace(out, &self.long_hex, REDACTED);
        out = replace(out, &self.long_b64, REDACTED);
        out
    }
}

fn never_matches() -> Regex {
    // `[^\s\S]` não casa com nenhum caractere.
    #[allow(clippy::expect_used)]
    Regex::new(r"[^\s\S]").expect("padrão literal válido")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Redactor {
        Redactor::new(Some(r"C:\Users\Fulano"))
    }

    #[test]
    fn sensitive_never_prints_value() {
        let s = Sensitive::new("hunter2");
        assert_eq!(format!("{s}"), REDACTED);
        assert_eq!(format!("{s:?}"), REDACTED);
        assert_eq!(*s.expose(), "hunter2");
    }

    #[test]
    fn json_secret_fields_are_removed() {
        let line = r#"{"level":"INFO","fields":{"message":"login","password":"hunter2","Access_Token":"abc def","key":42,"object_key":"obj-1"}}"#;
        let out = r().redact(line);
        assert!(out.contains(r#""object_key":"obj-1""#), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains("abc def"), "{out}");
        assert!(!out.contains("42"), "{out}");
        assert!(out.contains(r#""message":"login""#), "{out}");
    }

    #[test]
    fn json_escaped_quotes_do_not_leak() {
        let line = r#"{"senha":"a\"b\"c-segredo"}"#;
        let out = r().redact(line);
        assert!(!out.contains("segredo"), "{out}");
    }

    #[test]
    fn text_secret_fields_are_removed() {
        let out = r().redact("tentativa password=hunter2 chave: abc123 ok");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("tentativa"), "{out}");
    }

    #[test]
    fn long_hex_and_base64_are_removed() {
        let key = "2b7e151628aed2a6abf7158809cf4f3c2b7e151628aed2a6abf7158809cf4f3c";
        let out = r().redact(&format!("raw x'{key}' fim")).into_owned();
        assert!(!out.contains(key), "{out}");
        let b64 = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9w";
        let out = r().redact(&format!("token {b64}")).into_owned();
        assert!(!out.contains(b64), "{out}");
    }

    #[test]
    fn uuid_is_kept() {
        let id = "8d1e5f3a-6b2c-4e0f-9a7d-1c2b3d4e5f60";
        assert!(r().redact(id).contains(id));
    }

    #[test]
    fn user_profile_is_replaced_plain_and_json_escaped() {
        let out = r().redact(r"abrindo c:\users\fulano\AppData\Local\PandaBackup");
        assert_eq!(out, r"abrindo %USERPROFILE%\AppData\Local\PandaBackup");
        let out = r().redact(r#"{"dir":"C:\\Users\\Fulano\\AppData"}"#);
        assert_eq!(out, r#"{"dir":"%USERPROFILE%\\AppData"}"#);
    }

    #[test]
    fn clean_line_is_borrowed_unchanged() {
        let line = "catálogo aberto, esquema v1";
        assert!(matches!(r().redact(line), Cow::Borrowed(_)));
    }
}
