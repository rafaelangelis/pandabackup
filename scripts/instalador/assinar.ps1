# Assina um executável (chamado pelo Tauri para cada um: app, CLI,
# bandeja, desinstalador e instalador). Fase 13b, ADR-035.
#
#   PANDA_CERT_PFX     arquivo .pfx do certificado de assinatura de código
#   PANDA_CERT_SENHA   senha do .pfx (opcional)
#   PANDA_CARIMBO_URL  servidor de carimbo de tempo (RFC 3161); padrão
#                      http://timestamp.digicert.com; 'nenhum' = sem carimbo
#                      (só para o certificado de teste da CI)
#
# A senha vai para o signtool, nunca para a saída.
param([Parameter(Mandatory = $true)][string]$Arquivo)
$ErrorActionPreference = 'Stop'
if (-not $env:PANDA_CERT_PFX -or -not (Test-Path $env:PANDA_CERT_PFX)) {
    throw 'PANDA_CERT_PFX ausente: nada assinado'
}
$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$signtool = Get-ChildItem $kits -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
    Where-Object { $_.DirectoryName -match '\\x64$' } | Sort-Object FullName | Select-Object -Last 1
if (-not $signtool) { throw "signtool.exe não encontrado em $kits (Windows SDK)" }
$a = @('sign', '/fd', 'SHA256', '/f', $env:PANDA_CERT_PFX)
if ($env:PANDA_CERT_SENHA) { $a += @('/p', $env:PANDA_CERT_SENHA) }
$carimbo = if ($env:PANDA_CARIMBO_URL) { $env:PANDA_CARIMBO_URL } else { 'http://timestamp.digicert.com' }
if ($carimbo -ne 'nenhum') { $a += @('/tr', $carimbo, '/td', 'SHA256') }
& $signtool.FullName @a $Arquivo
if ($LASTEXITCODE -ne 0) { throw "signtool terminou com código $LASTEXITCODE para $Arquivo" }
Write-Host "Assinado: $Arquivo"
