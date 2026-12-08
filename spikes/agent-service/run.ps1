# Spike da fase Agente: roda como administrador (CI do GitHub).
# Instala o servico PandaSpike, roda as conferencias, o cliente (normal e
# com token restrito), reinicia o servico (DPAPI) e desinstala.
param([string]$Exe = "$PSScriptRoot\target\release\agent-service-spike.exe")
$ErrorActionPreference = "Stop"

function Wait-Line([string]$file, [string]$text, [int]$count = 1) {
    for ($i = 0; $i -lt 120; $i++) {
        if (Test-Path $file) {
            $n = (Select-String -Path $file -SimpleMatch $text -ErrorAction SilentlyContinue | Measure-Object).Count
            if ($n -ge $count) { return }
        }
        Start-Sleep -Milliseconds 500
    }
    throw "timeout esperando '$text'"
}

$secret = "C:\spike-secret"
$data = "C:\ProgramData\PandaSpike"
$result = "$data\result.txt"
New-Item -ItemType Directory -Force $secret | Out-Null
Set-Content -Path "$secret\a.txt" -Value "conteudo protegido" -Encoding ascii
# So o usuario atual: sem Administradores, sem SYSTEM, sem heranca.
& icacls $secret /inheritance:r /grant:r "$($env:USERNAME):(OI)(CI)F" | Out-Null
& icacls $secret /remove:g "*S-1-5-32-544" "*S-1-5-18" "*S-1-5-11" "*S-1-5-32-545" | Out-Null
"--- ACL da pasta protegida:"
& icacls $secret

# Pasta para comparar acesso real x Authz: um arquivo por tipo de ACL.
$az = "C:\spike-authz"
New-Item -ItemType Directory -Force $az | Out-Null
$pw = -join ((48..57) + (65..90) + (97..122) | Get-Random -Count 20 | ForEach-Object { [char]$_ }) + "!a1"
& net user spikeoutro $pw /add | Out-Null
$acls = @{
  "f-usuario.txt"    = "$($env:USERNAME):R";
  "f-outro.txt"      = "spikeoutro:R";
  "f-usuarios.txt"   = "*S-1-5-32-545:R";
  "f-interativo.txt" = "*S-1-5-4:R";
  "f-autenticados.txt" = "*S-1-5-11:R";
  "f-todos.txt"      = "*S-1-1-0:R";
  "f-admins.txt"     = "*S-1-5-32-544:R"
}
foreach ($k in $acls.Keys) {
  Set-Content -Path "$az\$k" -Value "x" -Encoding ascii
  & icacls "$az\$k" /inheritance:r /grant:r $acls[$k] | Out-Null
  & icacls "$az\$k" /remove:g "*S-1-5-18" | Out-Null
}
# Negar explicitamente ao usuario, mesmo com Usuarios lendo:
Set-Content -Path "$az\f-negado.txt" -Value "x" -Encoding ascii
& icacls "$az\f-negado.txt" /inheritance:r /grant:r "*S-1-5-32-545:R" | Out-Null
& icacls "$az\f-negado.txt" /deny "$($env:USERNAME):R" | Out-Null
"--- ACLs da pasta authz:"
& icacls "$az\*"

New-Item -ItemType Directory -Force $data | Out-Null
Set-Content -Path "$data\secret-dir.txt" -Value $secret -Encoding ascii
if (Test-Path $result) { Remove-Item $result }

"--- instalar:"
& $Exe install
if ($LASTEXITCODE -ne 0) { throw "install falhou" }
# Sem heranca da ProgramData (que deixa Usuarios criarem arquivos).
& icacls $data /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "NT SERVICE\PandaSpike:(OI)(CI)F" | Out-Null
Set-Content -Path "$data\protegido.txt" -Value "so servico e admin" -Encoding ascii
"--- ACL dos dados do servico:"
& icacls $data
& sc.exe qc PandaSpike
& sc.exe qprivs PandaSpike
& sc.exe qsidtype PandaSpike

"--- 1o inicio:"
& sc.exe start PandaSpike | Out-Null
Wait-Line $result "PRONTO-VIGIA"
Set-Content -Path "$secret\b.txt" -Value "novo" -Encoding ascii
Wait-Line $result "=== fim"

"--- cliente:"
$cdir = Join-Path $env:USERPROFILE "spike-client"
New-Item -ItemType Directory -Force $cdir | Out-Null
& $Exe client $cdir
& $Exe client $cdir --restrito
& $Exe client $cdir --thread-restrita
"--- arquivos em C:\Windows criados? (esperado: nenhum)"
Get-ChildItem C:\Windows -Filter "panda-spike*" -ErrorAction SilentlyContinue | ForEach-Object { "EXISTE: $($_.FullName)" }
"--- arquivos na pasta do cliente:"
Get-ChildItem $cdir | ForEach-Object { $_.Name }

"--- reinicio (DPAPI):"
& sc.exe stop PandaSpike | Out-Null
Start-Sleep -Seconds 3
& sc.exe start PandaSpike | Out-Null
Wait-Line $result "PRONTO-VIGIA" 2
Set-Content -Path "$secret\c.txt" -Value "outro" -Encoding ascii
Wait-Line $result "=== fim" 2

"--- resultado do servico:"
Get-Content $result

"--- perfil da conta virtual:"
Get-ChildItem "C:\Windows\ServiceProfiles" -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }

"--- desinstalar:"
& sc.exe stop PandaSpike | Out-Null
Start-Sleep -Seconds 2
& $Exe uninstall
& net user spikeoutro /delete | Out-Null
