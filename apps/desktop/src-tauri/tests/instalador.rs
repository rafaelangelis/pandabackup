//! Configuração do instalador (Fase 13b, ADR-035): versão única e as
//! garantias que o instalador depende de configuração para ter.

use serde_json::Value;
use std::path::Path;

fn json(rel: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// `bom`: os ganchos são incluídos como estão e o NSIS só lê UTF-8 com
/// BOM; o arquivo de idioma é copiado pelo Tauri, que já põe o BOM (um
/// segundo vira texto e quebra o instalador).
fn text(rel: &str, bom: bool) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let b = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let has = b.starts_with(&[0xEF, 0xBB, 0xBF]);
    assert_eq!(
        has,
        bom,
        "{rel}: BOM UTF-8 {}",
        if bom { "faltando" } else { "sobrando" }
    );
    String::from_utf8(b[if has { 3 } else { 0 }..].to_vec())
        .unwrap_or_else(|e| panic!("{rel}: não é UTF-8: {e}"))
}

#[test]
fn uma_so_versao_para_tudo() {
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(json("tauri.conf.json")["version"], v, "tauri.conf.json");
    assert_eq!(json("../package.json")["version"], v, "package.json");
}

#[test]
fn o_instalador_e_por_maquina_e_recusa_versao_anterior() {
    let c = json("tauri.instalador.conf.json");
    let b = &c["bundle"];
    assert_eq!(b["active"], true);
    assert_eq!(b["targets"], serde_json::json!(["nsis"]));
    let w = &b["windows"];
    assert_eq!(w["allowDowngrades"], false);
    assert_eq!(w["webviewInstallMode"]["type"], "embedBootstrapper");
    let n = &w["nsis"];
    // Por máquina: o serviço roda com mais privilégio que o usuário, então
    // nada do que ele executa pode ficar numa pasta em que o usuário grava.
    assert_eq!(n["installMode"], "perMachine");
    assert_eq!(n["languages"], serde_json::json!(["PortugueseBR"]));
    for f in [
        n["installerHooks"].as_str().unwrap(),
        n["customLanguageFiles"]["PortugueseBR"].as_str().unwrap(),
        n["installerIcon"].as_str().unwrap(),
    ] {
        assert!(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(f).is_file(),
            "{f}"
        );
    }
    // A CLI e a bandeja vão ao lado do app com os nomes que o app e o
    // serviço procuram.
    assert_eq!(
        b["externalBin"],
        serde_json::json!(["binaries/pandabackup-cli", "binaries/pandabackup-bandeja"])
    );
    // A configuração normal continua sem empacotar (só o script do
    // instalador liga).
    assert_eq!(json("tauri.conf.json")["bundle"]["active"], false);
}

/// As chaves do arquivo de idioma do modelo do tauri-cli 2.13.0: o arquivo
/// próprio substitui o do modelo e precisa ter todas. (A grafia antiga
/// `choowHowToInstall` fica de fora de propósito: o modelo a define vazia e
/// só a lê se `chooseHowToInstall` faltar; defini-la aqui troca o aviso
/// 6040 do makensis pelo 6030.)
const LANG_KEYS: [&str; 28] = [
    "addOrReinstall",
    "alreadyInstalled",
    "alreadyInstalledLong",
    "appRunning",
    "appRunningOkKill",
    "chooseHowToInstall",
    "chooseMaintenanceOption",
    "createDesktop",
    "deleteAppData",
    "dontUninstall",
    "dontUninstallDowngrade",
    "failedToKillApp",
    "installingWebview2",
    "newerVersionInstalled",
    "noPermissionToCloseApp",
    "older",
    "olderOrUnknownVersionInstalled",
    "silentDowngrades",
    "unableToUninstall",
    "uninstallApp",
    "uninstallBeforeInstalling",
    "unknown",
    "webview2AbortError",
    "webview2DownloadError",
    "webview2DownloadSuccess",
    "webview2Downloading",
    "webview2InstallError",
    "webview2InstallSuccess",
];

#[test]
fn o_idioma_tem_todas_as_chaves_e_diz_que_dados_ficam() {
    let t = text("nsis/PortugueseBR.nsh", false);
    let mut keys: Vec<&str> = t
        .lines()
        .filter_map(|l| l.strip_prefix("LangString "))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    keys.sort_unstable();
    let mut want = LANG_KEYS.to_vec();
    want.sort_unstable();
    assert_eq!(keys, want);
    assert!(!t.contains("{{"), "marcador do modelo sem trocar");
    let delete = t
        .lines()
        .find(|l| l.starts_with("LangString deleteAppData "))
        .unwrap();
    assert!(delete.contains("nunca são apagados"), "{delete}");
    // Textos do modelo do Tauri trocados por português correto (R130).
    assert!(!t.contains("fechar ele"), "texto informal do modelo");
    assert!(!t.contains("janela dele"), "texto informal do modelo");
}

#[test]
fn os_ganchos_cuidam_do_servico_e_da_atualizacao() {
    let t = text("nsis/ganchos.nsh", true);
    for m in [
        "!macro NSIS_HOOK_PREFINISHPAGE",
        "!macro NSIS_HOOK_POSTINSTALL",
        "!macro NSIS_HOOK_PREUNINSTALL",
        "!macro NSIS_HOOK_POSTUNINSTALL",
        "!define MUI_CUSTOMFUNCTION_GUIINIT PandaAoAbrir",
        "agente pos-instalacao",
        "agente pre-desinstalacao",
        // GetSize do NSIS escreve "Size:... Files:... Folders:" em inglês.
        "!undef GetSize",
        "!define GetSize `!insertmacro PandaTamanhoDoDesinstalador`",
    ] {
        assert!(t.contains(m), "falta {m}");
    }
    // A variável que distingue a atualização da desinstalação de verdade:
    // definida ao abrir e conferida antes e depois de desinstalar.
    assert_eq!(t.matches("PANDA_BACKUP_ATUALIZANDO").count(), 4);
    // Nenhum gancho apaga arquivos ou pastas por conta própria.
    for bad in ["RMDir", "Delete ", "RmDir"] {
        assert!(!t.contains(bad), "{bad} nos ganchos");
    }
}
