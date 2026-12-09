# Conferência local (administrador) do `agente vss` do produto, num serviço
# de teste SEM adoção: não toca no catálogo nem nos repositórios do usuário.
# Instala, liga/desliga o VSS, desinstala com o VSS ligado e confere que a
# conta sai do grupo. Remove o que criou (serviço e as pastas do serviço
# de teste, que só existem por causa dele).
param([Parameter(Mandatory = $true)][string]$Cli)
$ErrorActionPreference = 'Continue'
$svc = 'PandaB2Local'
$falhas = 0
function Confere([bool]$ok, [string]$o) {
    if ($ok) { "ok    $o" } else { "FALHA $o"; $script:falhas++ }
}
function Membro { @(Get-LocalGroupMember -SID 'S-1-5-32-551' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) -contains "NT SERVICE\$svc" }

if (Get-Service $svc -ErrorAction SilentlyContinue) { "serviço $svc já existe; nada feito"; exit 1 }
$o = & $Cli agente instalar --nome $svc 2>&1 | Out-String
Confere ($LASTEXITCODE -eq 0) "instalar: $o"
$o = & $Cli agente vss estado --nome $svc 2>&1 | Out-String
Confere ($o -match 'desligada') "estado inicial desligado: $o"
Confere (-not (Membro)) 'fora do grupo depois de instalar'
$o = & $Cli agente vss ligar --nome $svc 2>&1 | Out-String
Confere ($LASTEXITCODE -eq 0 -and $o -match 'LIGADA') "ligar: $o"
Confere (Membro) 'no grupo Operadores de Backup'
Confere ((Get-Service $svc).Status -eq 'Running') 'serviço reiniciado e rodando'
$o = & $Cli agente vss ligar --nome $svc 2>&1 | Out-String
Confere ($o -match 'estava ligada') "ligar de novo não muda nada: $o"
$o = & $Cli --json agente vss estado --nome $svc 2>&1 | Out-String
Confere ($o -match '"vss":\s*true') "estado ligado (json): $o"
$privs = (& sc.exe qprivs $svc) -join ' '
Confere ($privs -notmatch 'SeRestorePrivilege') 'lista de privilégios sem restaurar'
$o = & $Cli agente vss desligar --nome $svc 2>&1 | Out-String
Confere ($LASTEXITCODE -eq 0 -and $o -match 'DESLIGADA') "desligar: $o"
Confere (-not (Membro)) 'saiu do grupo'
$o = & $Cli agente vss ligar --nome $svc 2>&1 | Out-String
Confere (Membro) 'ligado de novo antes de desinstalar'
$o = & $Cli agente desinstalar --nome $svc 2>&1 | Out-String
Confere ($LASTEXITCODE -eq 0) "desinstalar: $o"
Confere (-not (Get-Service $svc -ErrorAction SilentlyContinue)) 'serviço removido'
$membros = @(Get-LocalGroupMember -SID 'S-1-5-32-551' -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)|$($_.SID)" })
Confere (-not ($membros -match $svc)) "desinstalar tirou a conta do grupo ($($membros -join ', '))"
$run = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue)."PandaBackup-bandeja-$svc"
Confere (-not $run) 'nada no login'
# Só as pastas deste serviço de teste.
foreach ($d in (Join-Path $env:ProgramData $svc), (Join-Path $env:ProgramFiles $svc)) {
    if ((Split-Path $d -Leaf) -eq $svc) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue }
}
"falhas: $falhas"
"=== fim produto-local"
