# S3 de TESTE local em Docker (SeaweedFS 4.56, só em 127.0.0.1:8333), no
# lugar da AWS. Mesmas identidades e buckets da CI (windows-ci.ps1):
# panda (app), semtrava (sem estender trava), admin (só deste script);
# buckets panda-teste, panda-trava (COMPLIANCE 1 dia) e panda-trava-gov
# (GOVERNANCE 1 dia).
#   powershell -File scripts\s3-teste\docker\docker.ps1 subir    # 1ª vez gera as chaves
#   powershell -File scripts\s3-teste\docker\docker.ps1 parar
#   . "D:\Docker\panda-s3\env.ps1"                                 # variáveis PANDA_S3_*
param([string]$Acao = 'subir', [string]$Pasta = 'D:\Docker\panda-s3')
$ErrorActionPreference = 'Stop'
$docker = (Get-Command docker -ErrorAction SilentlyContinue).Source
if (-not $docker) { $docker = 'D:\Docker\Desktop\resources\bin\docker.exe' }
$compose = Join-Path $PSScriptRoot 'docker-compose.yml'
$env:PANDA_S3_CONFIG_DIR = $Pasta

function New-Hex([int]$n) {
    $b = New-Object byte[] $n
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
    ($b | ForEach-Object { $_.ToString('x2') }) -join ''
}
function Get-Segredo([string]$nome) {
    $f = Join-Path $Pasta $nome
    if (-not (Test-Path $f)) { [IO.File]::WriteAllText($f, (New-Hex 24)) }
    $f
}

if ($Acao -eq 'parar') { & $docker compose -f $compose stop; exit $LASTEXITCODE }
if ($Acao -ne 'subir') { throw "ação desconhecida: $Acao" }

New-Item -ItemType Directory -Force $Pasta | Out-Null
$s = Get-Segredo 'segredo.txt'; $n = Get-Segredo 'segredo-semtrava.txt'; $a = Get-Segredo 'segredo-admin.txt'
$json = '{"identities":[' +
    '{"name":"panda","credentials":[{"accessKey":"pandateste","secretKey":"' + [IO.File]::ReadAllText($s) + '"}],"actions":["Read","Write","List","PutObjectRetention","GetObjectRetention"]},' +
    '{"name":"semtrava","credentials":[{"accessKey":"pandasemtrava","secretKey":"' + [IO.File]::ReadAllText($n) + '"}],"actions":["Read","Write","List"]},' +
    '{"name":"admin","credentials":[{"accessKey":"pandaadmin","secretKey":"' + [IO.File]::ReadAllText($a) + '"}],"actions":["Admin","Read","Write","List"]}]}'
[IO.File]::WriteAllText((Join-Path $Pasta 'seaweed-s3.json'), $json)

& $docker compose -f $compose up -d
if ($LASTEXITCODE -ne 0) { throw 'docker compose up falhou' }

$deadline = (Get-Date).AddSeconds(90)
while ($true) {
    # 403 (sem assinatura) = o S3 já responde.
    $code = & curl.exe -s -o NUL -w '%{http_code}' 'http://127.0.0.1:8333/panda-teste'
    if ($code -eq '403') { Start-Sleep 3; break }
    if ((Get-Date) -gt $deadline) { throw "o bucket panda-teste não apareceu (HTTP $code)" }
    Start-Sleep 2
}

$python = Get-Command python -ErrorAction SilentlyContinue
if (-not $python) { throw 'python não encontrado (cria os buckets travados)' }
$trava = Join-Path (Split-Path $PSScriptRoot) 'bucket-trava.py'
foreach ($b in @(@('panda-trava', 'COMPLIANCE'), @('panda-trava-gov', 'GOVERNANCE'))) {
    # Sem assinatura o S3 responde 403 até para bucket que não existe: a
    # marca na pasta diz se ele já foi criado neste volume.
    $marca = Join-Path $Pasta "criado-$($b[0]).txt"
    if (Test-Path $marca) { "bucket $($b[0]) já existe"; continue }
    & $python.Source -I $trava 'http://127.0.0.1:8333' 'us-east-1' 'pandaadmin' $a $b[0] $b[1] 1
    if ($LASTEXITCODE -ne 0) { throw "bucket travado $($b[0]) não foi criado" }
    [IO.File]::WriteAllText($marca, (Get-Date -Format o))
}

@(
    "`$env:PANDA_S3_TEST_ENDPOINT = 'http://127.0.0.1:8333'",
    "`$env:PANDA_S3_TEST_REGION = 'us-east-1'",
    "`$env:PANDA_S3_TEST_BUCKET = 'panda-teste'",
    "`$env:PANDA_S3_TEST_ACCESS_KEY = 'pandateste'",
    "`$env:PANDA_S3_TEST_SECRET_FILE = '$s'",
    "`$env:PANDA_S3_LOCK_BUCKET = 'panda-trava'",
    "`$env:PANDA_S3_LOCK_GOV_BUCKET = 'panda-trava-gov'",
    "`$env:PANDA_S3_NOEXTEND_ACCESS_KEY = 'pandasemtrava'",
    "`$env:PANDA_S3_NOEXTEND_SECRET_FILE = '$n'",
    "`$env:PANDA_S3_BYPASS_ACCESS_KEY = 'pandaadmin'",
    "`$env:PANDA_S3_BYPASS_SECRET_FILE = '$a'"
) | Set-Content -Path (Join-Path $Pasta 'env.ps1') -Encoding utf8
"pronto: S3 em http://127.0.0.1:8333; variáveis em $(Join-Path $Pasta 'env.ps1')"
