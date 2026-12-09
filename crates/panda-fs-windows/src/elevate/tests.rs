use super::*;

#[test]
fn simple_arguments_pass_as_they_are() {
    assert_eq!(quote_arg("--json"), "--json");
    assert_eq!(quote_arg(r"C:\dados\repo"), r"C:\dados\repo");
}

#[test]
fn spaces_quotes_and_trailing_slashes_are_quoted() {
    assert_eq!(quote_arg(""), r#""""#);
    assert_eq!(quote_arg(r"D:\MEUS PROJETOS"), r#""D:\MEUS PROJETOS""#);
    // Barra no fim antes da aspa de fechamento dobra.
    assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
    // Aspas internas: escapadas, e as barras antes delas dobram.
    assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
    assert_eq!(quote_arg(r#"a\"b c"#), r#""a\\\"b c""#);
}

#[test]
fn the_command_line_splits_back_to_the_same_arguments() {
    // `CommandLineToArgvW` é a mesma regra do Rust: confere com o
    // separador do próprio Windows.
    let args = vec![
        "--json".to_owned(),
        r"--pasta=D:\MEUS PROJETOS\x y\".to_owned(),
        r#"com "aspas" e \ barra"#.to_owned(),
        String::new(),
        "ç ã €".to_owned(),
    ];
    let line = format!("prog.exe {}", command_line(&args).unwrap());
    let back = split(&line);
    assert_eq!(&back[1..], &args[..]);
}

#[test]
fn nul_is_refused() {
    assert!(matches!(
        command_line(&["a\0b".to_owned()]),
        Err(ElevateError::BadArgument)
    ));
}

fn split(line: &str) -> Vec<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
    let w: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut n = 0i32;
    // SAFETY: texto terminado em NUL; a memória devolvida é liberada.
    unsafe {
        let argv = CommandLineToArgvW(w.as_ptr(), &mut n);
        assert!(!argv.is_null());
        let mut out = Vec::new();
        for i in 0..usize::try_from(n).unwrap() {
            let p = *argv.add(i);
            let mut len = 0;
            while *p.add(len) != 0 {
                len += 1;
            }
            out.push(String::from_utf16(std::slice::from_raw_parts(p, len)).unwrap());
        }
        LocalFree(argv.cast());
        out
    }
}
