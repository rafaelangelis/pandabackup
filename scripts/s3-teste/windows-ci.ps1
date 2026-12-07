# Servidor S3 de TESTE no Windows, para o CI (Fase 9c): SeaweedFS (release
# oficial, SHA-256 fixado) só em 127.0.0.1, com uma identidade própria
# (ler, gravar, listar; segredo aleatório) e o bucket panda-teste. Porta
# $Port = S3 em HTTP; $Port+1 = o mesmo S3 em HTTPS com certificado
# autoassinado (o cliente tem de recusar). Fase 11b: uma identidade de
# administrador (só deste script, nunca do app) cria os buckets
# panda-trava (Object Lock COMPLIANCE, 1 dia) e panda-trava-gov
# (GOVERNANCE, 1 dia) com bucket-trava.py. Exporta as variáveis
# PANDA_S3_TEST_* e PANDA_S3_TLS_ENDPOINT no GITHUB_ENV (ou grava
# env.ps1 em $Out, fora do Actions ou com -SemGithubEnv). Os processos
# ficam rodando.
#
# Uso: powershell -ExecutionPolicy Bypass -File windows-ci.ps1 -Out <pasta> [-Zip <windows_amd64.zip já baixado>] [-Port 8333] [-SemGithubEnv]
param(
    [Parameter(Mandatory = $true)][string]$Out,
    [string]$Zip = "",
    [int]$Port = 8333,
    [switch]$SemGithubEnv
)
$ErrorActionPreference = 'Stop'
$Version = '4.56'
$Sha256 = 'b794397c569fbfc8395db88473a48cc8d28442d2f59156455f4d33159fba2fd1'

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

if ($Zip -eq '') {
    $Zip = Join-Path $Out 'windows_amd64.zip'
    $url = "https://github.com/seaweedfs/seaweedfs/releases/download/$Version/windows_amd64.zip"
    Write-Host "Baixando SeaweedFS $Version..."
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $Zip
}
$got = (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLower()
if ($got -ne $Sha256) { throw "SHA-256 errado para $Zip ($got)" }
$bin = Join-Path $Out 'bin'
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $bin
Expand-Archive -Path $Zip -DestinationPath $bin
$weed = Get-ChildItem -Recurse -Path $bin -Filter 'weed.exe' | Select-Object -First 1
if (-not $weed) { throw 'weed.exe não está no pacote' }
$weed = $weed.FullName

function New-Hex([int]$n) {
    $bytes = New-Object byte[] $n
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    ($bytes | ForEach-Object { $_.ToString('x2') }) -join ''
}

$key = 'pandateste'
$secret = New-Hex 24
$secretFile = Join-Path $Out 'segredo.txt'
[IO.File]::WriteAllText($secretFile, $secret)
$config = Join-Path $Out 'seaweed-s3.json'
$adminKey = 'pandaadmin'
$adminSecret = New-Hex 24
$adminSecretFile = Join-Path $Out 'segredo-admin.txt'
[IO.File]::WriteAllText($adminSecretFile, $adminSecret)
# Fase 11b: o app estende a trava (só aumenta; encurtar é recusado pelo
# servidor). Uma segunda identidade sem essa permissão prova a recusa.
$noExtendKey = 'pandasemtrava'
$noExtendSecret = New-Hex 24
$noExtendSecretFile = Join-Path $Out 'segredo-semtrava.txt'
[IO.File]::WriteAllText($noExtendSecretFile, $noExtendSecret)
$json = '{"identities":[{"name":"panda","credentials":[{"accessKey":"' + $key + '","secretKey":"' + $secret + '"}],"actions":["Read","Write","List","PutObjectRetention","GetObjectRetention"]},' +
    '{"name":"semtrava","credentials":[{"accessKey":"' + $noExtendKey + '","secretKey":"' + $noExtendSecret + '"}],"actions":["Read","Write","List"]},' +
    '{"name":"admin","credentials":[{"accessKey":"' + $adminKey + '","secretKey":"' + $adminSecret + '"}],"actions":["Admin","Read","Write","List"]}]}'
[IO.File]::WriteAllText($config, $json)

# Certificado autoassinado (ninguém confia nele), com o openssl do Git.
$openssl = @(
    (Join-Path $env:ProgramFiles 'Git\usr\bin\openssl.exe'),
    (Join-Path $env:ProgramFiles 'Git\mingw64\bin\openssl.exe')
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $openssl) { throw 'openssl (do Git para Windows) não encontrado' }
$crt = Join-Path $Out 'tls.crt'
$tlsKey = Join-Path $Out 'tls.key'
# cmd /c: no PowerShell 5.1 o progresso que o openssl escreve na saída de
# erro viraria exceção (ErrorActionPreference = Stop).
cmd /c "`"$openssl`" req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 -days 30 -keyout `"$tlsKey`" -out `"$crt`" 2>nul"
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $crt)) { throw 'openssl falhou' }

$data = Join-Path $Out 'dados'
New-Item -ItemType Directory -Force $data | Out-Null
$filerPort = $Port + 555
# weed mini: mestre, volume, filer e S3 num processo, só em 127.0.0.1.
# Caminhos entre aspas: o Start-Process junta os argumentos com espaço, e
# um caminho com espaço fazia o weed parar de ler as opções ali (todas as
# seguintes, inclusive -ip.bind e -s3.config, eram ignoradas).
# Volumes de 128 MB: cada bucket ocupa volumes próprios, e o número de
# volumes sai do espaço livre do disco (com 1 GiB por volume, um disco com
# pouco espaço ficava sem volume para gravar).
Start-Process -FilePath $weed -WindowStyle Hidden `
    -RedirectStandardOutput (Join-Path $Out 'weed-mini.log') `
    -RedirectStandardError (Join-Path $Out 'weed-mini.err') `
    -ArgumentList @(
        'mini', "-dir=`"$data`"", '-ip=127.0.0.1', '-ip.bind=127.0.0.1', '-admin.ui=false', '-admin.allowInsecureBind=false', '-master.volumeSizeLimitMB=128',
        "-s3.port=$Port", "-filer.port=$filerPort",
        "-s3.config=`"$config`"", '-s3.autoCreateBucket=false', '-bucket=panda-teste'
    ) | Out-Null

function Wait-Port([int]$p, [int]$seconds) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        $c = New-Object Net.Sockets.TcpClient
        try { $c.Connect('127.0.0.1', $p); return } catch { Start-Sleep -Milliseconds 500 } finally { $c.Dispose() }
    }
    throw "porta $p não abriu em $seconds s"
}
Wait-Port $Port 120
Wait-Port $filerPort 60

$tlsPort = $Port + 1
Start-Process -FilePath $weed -WindowStyle Hidden `
    -RedirectStandardOutput (Join-Path $Out 'weed-s3-tls.log') `
    -RedirectStandardError (Join-Path $Out 'weed-s3-tls.err') `
    -ArgumentList @(
        's3', "-filer=127.0.0.1:$filerPort", '-ip.bind=127.0.0.1', "-port=$tlsPort",
        "-port.grpc=$($Port + 10001)", "-cert.file=`"$crt`"", "-key.file=`"$tlsKey`"", "-config=`"$config`""
    ) | Out-Null
Wait-Port $tlsPort 60

# O bucket aparece logo depois do S3 subir: espera ele responder.
$deadline = (Get-Date).AddSeconds(60)
while ($true) {
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$Port/panda-teste" | Out-Null
        break
    } catch {
        # 403 (sem assinatura) = o bucket existe; 404 = ainda não.
        $code = [int]$_.Exception.Response.StatusCode
        if ($code -eq 403) { break }
        if ((Get-Date) -gt $deadline) { throw "o bucket panda-teste não apareceu (HTTP $code)" }
        Start-Sleep -Milliseconds 500
    }
}

# Nenhuma porta do weed pode ficar aberta para a rede (o servidor de teste
# não tem senha em tudo: WebDAV, administração).
$weedPids = @(Get-CimInstance Win32_Process -Filter "Name='weed.exe'" |
    Where-Object { $_.CommandLine -like "*$data*" -or $_.CommandLine -like "*$config*" } |
    ForEach-Object { $_.ProcessId })
$open = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
    Where-Object { $weedPids -contains $_.OwningProcess -and $_.LocalAddress -notin @('127.0.0.1', '::1') })
if ($open.Count -gt 0) {
    $weedPids | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }
    throw "o servidor de teste abriu portas para a rede ($(($open | ForEach-Object { "$($_.LocalAddress):$($_.LocalPort)" }) -join ', ')); parado"
}

# Buckets travados (Fase 11b), criados como o dono do bucket faria.
$python = (Get-Command python -ErrorAction SilentlyContinue)
if (-not $python) { throw 'python não encontrado (cria os buckets travados)' }
$trava = Join-Path $PSScriptRoot 'bucket-trava.py'
foreach ($b in @(@('panda-trava', 'COMPLIANCE'), @('panda-trava-gov', 'GOVERNANCE'))) {
    & $python.Source $trava "http://127.0.0.1:$Port" 'us-east-1' $adminKey $adminSecretFile $b[0] $b[1] 1
    if ($LASTEXITCODE -ne 0) { throw "bucket travado $($b[0]) não foi criado" }
}

$vars = [ordered]@{
    PANDA_S3_TEST_ENDPOINT    = "http://127.0.0.1:$Port"
    PANDA_S3_TEST_REGION      = 'us-east-1'
    PANDA_S3_TEST_BUCKET      = 'panda-teste'
    PANDA_S3_TEST_ACCESS_KEY  = $key
    PANDA_S3_TEST_SECRET_FILE = $secretFile
    PANDA_S3_TLS_ENDPOINT     = "https://127.0.0.1:$tlsPort"
    PANDA_S3_LOCK_BUCKET      = 'panda-trava'
    PANDA_S3_LOCK_GOV_BUCKET  = 'panda-trava-gov'
    PANDA_S3_NOEXTEND_ACCESS_KEY  = $noExtendKey
    PANDA_S3_NOEXTEND_SECRET_FILE = $noExtendSecretFile
    # Só testes: a chave do administrador consegue contornar GOVERNANCE (o
    # cadastro imutável precisa recusá-la).
    PANDA_S3_BYPASS_ACCESS_KEY    = $adminKey
    PANDA_S3_BYPASS_SECRET_FILE   = $adminSecretFile
}
if ($env:GITHUB_ENV -and -not $SemGithubEnv) {
    $vars.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" } |
        Add-Content -Path $env:GITHUB_ENV -Encoding utf8
    Write-Host 'Variáveis PANDA_S3_TEST_* exportadas.'
} else {
    $vars.GetEnumerator() | ForEach-Object { "`$env:$($_.Key) = '$($_.Value)'" } |
        Set-Content -Path (Join-Path $Out 'env.ps1') -Encoding utf8
    Write-Host "Variáveis em $(Join-Path $Out 'env.ps1')"
}
Write-Host "SeaweedFS $Version rodando em 127.0.0.1:$Port (HTTPS em $tlsPort)."
