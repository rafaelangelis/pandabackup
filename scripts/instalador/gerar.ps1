# Gera o instalador do PANDA BACKUP (Fase 13b, ADR-035).
#
#   powershell -File scripts\instalador\gerar.ps1 [-Assinar] [-Versao X.Y.Z]
#
# 1. compila em release a CLI e o ícone da bandeja;
# 2. copia os dois para apps\desktop\src-tauri\binaries (com o sufixo de
#    plataforma que o Tauri pede para executáveis que vão junto);
# 3. roda `tauri build` com tauri.instalador.conf.json (NSIS por máquina,
#    em português, ganchos do serviço, WebView2 pelo instalador pequeno);
# 4. grava o SHA-256 do instalador ao lado dele.
#
# Só GERA o instalador: não instala nada. O Tauri baixa o NSIS na primeira
# vez (ferramenta de build, fica em %LOCALAPPDATA%\tauri).
#
# -Assinar: assina app, CLI, bandeja, desinstalador e instalador com o
#   certificado de PANDA_CERT_PFX (senha em PANDA_CERT_SENHA), pelo
#   scripts\instalador\assinar.ps1. Sem certificado, recusa.
# -Versao: SÓ NA CI (teste de atualização): gera com outra versão, mudando
#   a versão do workspace na cópia de trabalho (descartável na CI).
param(
    [switch]$Assinar,
    [string]$Versao
)
$ErrorActionPreference = 'Continue'
$raiz = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tauri = Join-Path $raiz 'apps\desktop\src-tauri'
$extras = @()

function Falha([string]$m) { Write-Host "ERRO: $m" -ForegroundColor Red; exit 1 }

$locked = '--locked'
if ($Versao) {
    if ($env:GITHUB_ACTIONS -ne 'true') {
        Falha '-Versao muda a versão na cópia de trabalho: só na CI.'
    }
    if ($Versao -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { Falha "versão inválida: $Versao" }
    $cargo = Join-Path $raiz 'Cargo.toml'
    $t = [IO.File]::ReadAllText($cargo)
    $novo = [regex]::Replace($t, '(?m)(\[workspace\.package\]\r?\nversion = ")[^"]+(")', "`${1}$Versao`${2}")
    if ($novo -eq $t) { Falha 'versão do workspace não encontrada em Cargo.toml' }
    [IO.File]::WriteAllText($cargo, $novo)
    # O Cargo.lock muda junto (só as versões dos crates do workspace).
    $locked = ''
    $f = Join-Path $env:RUNNER_TEMP 'versao.conf.json'
    [IO.File]::WriteAllText($f, "{ `"version`": `"$Versao`" }")
    $extras += $f
}

if ($Assinar) {
    if (-not $env:PANDA_CERT_PFX -or -not (Test-Path $env:PANDA_CERT_PFX)) {
        Falha '-Assinar sem certificado (PANDA_CERT_PFX)'
    }
    # Nome diferente do parâmetro -Assinar: variáveis do PowerShell não
    # diferenciam maiúsculas, e o tipo [switch] dele viraria o caminho em
    # verdadeiro/falso.
    $scriptAssinatura = (Join-Path $PSScriptRoot 'assinar.ps1') -replace '\\', '/'
    $f = Join-Path ([IO.Path]::GetTempPath()) "panda-assinatura-$PID.conf.json"
    $conf = @{ bundle = @{ windows = @{ signCommand = @{
        cmd = 'powershell'
        args = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scriptAssinatura, '%1')
    } } } } | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText($f, $conf)
    $extras += $f
}

Write-Host '== Compilando a CLI e a bandeja (release)'
$a = @('build', '--release', '-p', 'panda-cli', '-p', 'panda-bandeja')
if ($locked) { $a += $locked }
& cargo @a
if ($LASTEXITCODE -ne 0) { Falha 'compilação da CLI/bandeja' }

$triple = 'x86_64-pc-windows-msvc'
$bin = Join-Path $tauri 'binaries'
New-Item -ItemType Directory -Force $bin | Out-Null
foreach ($n in 'pandabackup-cli', 'pandabackup-bandeja') {
    $copia = Join-Path $bin "$n-$triple.exe"
    Copy-Item (Join-Path $raiz "target\release\$n.exe") $copia -Force
    # Assinadas aqui: não depende de o Tauri assinar os executáveis que vão
    # junto.
    if ($Assinar) {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'assinar.ps1') $copia
        if ($LASTEXITCODE -ne 0) { Falha "assinatura de $n" }
    }
}

Write-Host '== Gerando o instalador (tauri build, NSIS)'
$cfg = @('--config', 'src-tauri/tauri.instalador.conf.json')
foreach ($e in $extras) { $cfg += @('--config', $e) }
Push-Location (Join-Path $raiz 'apps\desktop')
& pnpm tauri build --bundles nsis @cfg
$codigo = $LASTEXITCODE
Pop-Location
if ($codigo -ne 0) { Falha "tauri build terminou com código $codigo" }

Write-Host '== Conferindo que nada depende do Visual C++ Redistributable (R130)'
$exes = @((Join-Path $raiz 'target\release\panda-backup.exe'))
foreach ($n in 'pandabackup-cli', 'pandabackup-bandeja') { $exes += Join-Path $bin "$n-$triple.exe" }
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'conferir-dll.ps1') @exes
if ($LASTEXITCODE -ne 0) { Falha 'um executável depende do Visual C++ Redistributable' }

$saida = Join-Path $raiz 'target\release\bundle\nsis'
$inst = Get-ChildItem $saida -Filter '*-setup.exe' | Sort-Object LastWriteTime | Select-Object -Last 1
if (-not $inst) { Falha "instalador não encontrado em $saida" }
$hash = (Get-FileHash $inst.FullName -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$($inst.FullName).sha256", "$hash  $($inst.Name)`n")
Write-Host "Instalador: $($inst.FullName)"
Write-Host "SHA-256:    $hash"
