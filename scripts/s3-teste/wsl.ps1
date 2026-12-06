# Servidores S3 de teste no WSL (Ubuntu), só em 127.0.0.1 (Fase 9c):
# SeaweedFS na porta 8333 (com gravações condicionais) e Garage na 3900
# (sem: o cadastro tem de recusá-lo).
#   powershell -File scripts\s3-teste\wsl.ps1 preparar   # confere e instala os binários, chaves, configuração
#   powershell -File scripts\s3-teste\wsl.ps1 rodar      # os dois servidores em primeiro plano (Ctrl+C para parar)
# Os binários vêm baixados em $env:TEMP\panda-s3-teste\dl (ver
# scripts\s3-teste\LEIA-ME.md); o SHA-256 de cada um é conferido.
# Depois de "preparar", carregue as variáveis com:
#   . "$env:TEMP\panda-s3-teste\env.ps1"
param([string]$Acao = "preparar", [string]$Distro = "Ubuntu-24.04")
$ErrorActionPreference = "Stop"
$dir = Join-Path $env:TEMP "panda-s3-teste"

function To-Wsl([string]$p) {
    $full = [IO.Path]::GetFullPath($p)
    "/mnt/" + $full.Substring(0, 1).ToLower() + $full.Substring(2).Replace('\', '/')
}

function New-Hex([int]$n) {
    $bytes = New-Object byte[] $n
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    ($bytes | ForEach-Object { $_.ToString("x2") }) -join ""
}

if ($Acao -eq "preparar") {
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $segredo = Join-Path $dir "segredo.txt"
    $gsegredo = Join-Path $dir "segredo-garage.txt"
    if (-not (Test-Path $segredo)) { [IO.File]::WriteAllText($segredo, (New-Hex 24)) }
    if (-not (Test-Path $gsegredo)) { [IO.File]::WriteAllText($gsegredo, (New-Hex 32)) }
    $gkeyFile = Join-Path $dir "chave-garage.txt"
    if (-not (Test-Path $gkeyFile)) { [IO.File]::WriteAllText($gkeyFile, "GK" + (New-Hex 12)) }
    $key = "pandateste"
    $gkey = [IO.File]::ReadAllText($gkeyFile)
    $script = To-Wsl (Join-Path $PSScriptRoot "setup-wsl.sh")
    $dl = To-Wsl (Join-Path $dir "dl")
    wsl -d $Distro -u root -- bash -c "tr -d '\r' < '$script' > /tmp/panda-s3-setup.sh && bash /tmp/panda-s3-setup.sh '$dl' '$key' '$([IO.File]::ReadAllText($segredo))' '$gkey' '$([IO.File]::ReadAllText($gsegredo))'"
    if ($LASTEXITCODE -ne 0) { throw "configuração no WSL falhou" }
    @(
        "`$env:PANDA_S3_TEST_ENDPOINT = 'http://127.0.0.1:8333'",
        "`$env:PANDA_S3_TEST_REGION = 'us-east-1'",
        "`$env:PANDA_S3_TEST_BUCKET = 'panda-teste'",
        "`$env:PANDA_S3_TEST_ACCESS_KEY = '$key'",
        "`$env:PANDA_S3_TEST_SECRET_FILE = '$segredo'",
        "`$env:PANDA_S3_TLS_ENDPOINT = 'https://127.0.0.1:8334'",
        "`$env:PANDA_S3_NOCOND_ENDPOINT = 'http://127.0.0.1:3900'",
        "`$env:PANDA_S3_NOCOND_REGION = 'garage'",
        "`$env:PANDA_S3_NOCOND_BUCKET = 'panda-teste'",
        "`$env:PANDA_S3_NOCOND_ACCESS_KEY = '$gkey'",
        "`$env:PANDA_S3_NOCOND_SECRET_FILE = '$gsegredo'"
    ) | Set-Content -Path (Join-Path $dir "env.ps1") -Encoding utf8
    "pronto; variáveis em $(Join-Path $dir 'env.ps1')"
} elseif ($Acao -eq "rodar") {
    $cmd = 'B=/opt/panda-s3; D=/var/lib/panda-s3; ' +
        '$B/garage -c $B/garage.toml server >$D/garage.log 2>&1 & ' +
        '(sleep 8; exec $B/weed s3 -filer=127.0.0.1:8888 -ip.bind=127.0.0.1 -port=8334 -port.grpc=18334 ' +
        '-cert.file=$B/tls.crt -key.file=$B/tls.key -config=$B/seaweed-s3.json >$D/s3-tls.log 2>&1) & ' +
        'exec $B/weed mini -dir=$D/seaweed -ip=127.0.0.1 -ip.bind=127.0.0.1 -admin.ui=false ' +
        '-s3.config=$B/seaweed-s3.json -s3.autoCreateBucket=false -bucket=panda-teste'
    # --exec: sem o shell do wsl no meio (ele expandiria as variáveis antes).
    wsl -d $Distro -u root --exec bash -c $cmd
} else {
    throw "ação desconhecida: $Acao"
}
