# Spike da fase Agente B2: roda como administrador (CI do GitHub).
# Mede VSS na conta virtual (sem nada / VssAccessControl / Operadores de
# Backup), pasta de rede pelo serviço e o R53 (cópias temporárias com
# cópias persistentes mais antigas; escrita pesada com pouco espaço de
# diferenças). Só mede: imprime tudo e não falha por resultado.
param([string]$Exe = "$PSScriptRoot\target\release\agent-b2-spike.exe", [switch]$ComR53)
$ErrorActionPreference = 'Continue'
$svc = 'PandaSpikeB2'
$data = "C:\ProgramData\$svc"
$base = 'C:\spike-b2'
$bin = "C:\Program Files\$svc"

# UTF-8 sem BOM também no Windows PowerShell 5.1 (o spike não aceita BOM).
function Write-Plano([string]$file, [string[]]$plano) {
    [System.IO.File]::WriteAllText($file, ($plano -join "`n"), (New-Object System.Text.UTF8Encoding $false))
}
function Wait-Fim([string]$file) {
    for ($i = 0; $i -lt 480; $i++) {
        if ((Test-Path $file) -and (Select-String -Path $file -SimpleMatch '=== fim' -Quiet)) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}
function Invoke-Servico([string]$titulo, [string[]]$plano) {
    "### $titulo"
    Write-Plano "$data\plan.txt" $plano
    Remove-Item "$data\result.txt" -ErrorAction SilentlyContinue
    $t = Get-Date
    & sc.exe start $svc
    if (-not (Wait-Fim "$data\result.txt")) {
        '!! sem "=== fim" em 4 min'
        & sc.exe query $svc
        Get-Process agent-b2-spike -ErrorAction SilentlyContinue | Format-Table Id, StartTime -AutoSize | Out-String
        foreach ($log in 'System', 'Application') {
            Get-WinEvent -FilterHashtable @{ LogName = $log; StartTime = $t } -ErrorAction SilentlyContinue | Select-Object -First 15 |
                ForEach-Object { "  $log $($_.ProviderName) $($_.Id): $($_.Message -replace '\s+', ' ')" }
        }
    }
    "boot: $(Get-Content "$data\boot.txt" -ErrorAction SilentlyContinue) $(Get-Content 'C:\spike-b2\boot-erro.txt' -ErrorAction SilentlyContinue)"
    Remove-Item "$data\boot.txt", 'C:\spike-b2\boot-erro.txt' -ErrorAction SilentlyContinue
    Get-Content "$data\result.txt" -ErrorAction SilentlyContinue
    & sc.exe stop $svc | Out-Null
    Stop-Process -Name agent-b2-spike -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 60 -and (Get-Service $svc).Status -ne 'Stopped'; $i++) { Start-Sleep -Milliseconds 500 }
}
function Invoke-Admin([string]$titulo, [string[]]$plano) {
    "### $titulo (processo administrador)"
    $p = "$base\plan-admin.txt"; $r = "$base\result-admin.txt"
    Write-Plano $p $plano
    Remove-Item $r -ErrorAction SilentlyContinue
    & $Exe run $p $r | Out-Null
    Get-Content $r
}
function Sombras { @(Get-CimInstance Win32_ShadowCopy) }
function Eventos-Volsnap([datetime]$desde) {
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'volsnap'; StartTime = $desde } -ErrorAction SilentlyContinue |
        ForEach-Object { "  volsnap $($_.Id) $($_.TimeCreated.ToString('HH:mm:ss')): $($_.Message -replace '\s+', ' ')" }
}

"--- sistema"
(Get-CimInstance Win32_OperatingSystem).Caption
Get-Service VSS, swprv -ErrorAction SilentlyContinue | Format-Table -AutoSize | Out-String
& vssadmin list shadowstorage
"cópias de sombra antes: $((Sombras).Count)"

"--- preparação"
New-Item -ItemType Directory -Force "$base\origem", "$base\share", $data, $bin | Out-Null
Copy-Item $Exe "$bin\agent-b2-spike.exe" -Force
$Exe = "$bin\agent-b2-spike.exe"
Set-Content "$base\origem\travado.txt" 'conteudo travado' -Encoding ascii
& icacls "$base\origem" /grant '*S-1-1-0:(OI)(CI)R' | Out-Null
$trava = [System.IO.File]::Open("$base\origem\travado.txt", 'Open', 'ReadWrite', 'None')
$pw = -join ((48..57) + (65..90) + (97..122) | Get-Random -Count 20 | ForEach-Object { [char]$_ }) + '!a1'
New-LocalUser -Name spikeb2net -Password (ConvertTo-SecureString $pw -AsPlainText -Force) -PasswordNeverExpires | Out-Null
& icacls "$base\share" /grant 'spikeb2net:(OI)(CI)M' | Out-Null
try { New-SmbShare -Name spikeb2 -Path "$base\share" -FullAccess "$env:COMPUTERNAME\spikeb2net" -ErrorAction Stop | Out-Null } catch { "!! New-SmbShare: $_" }
"compartilhamento: $((Get-SmbShare spikeb2 -ErrorAction SilentlyContinue).Path)"
# New-Service: no Windows PowerShell 5.1 as aspas de binPath= se perdem no sc.exe.
New-Service -Name $svc -BinaryPathName "`"$Exe`" service $svc" -StartupType Manual | Out-Null
& sc.exe config $svc obj= "NT SERVICE\$svc"
& sc.exe sidtype $svc unrestricted | Out-Null
& sc.exe privs $svc SeBackupPrivilege/SeChangeNotifyPrivilege/SeImpersonatePrivilege | Out-Null
& $Exe grant "NT SERVICE\$svc"
& icacls $data /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' "NT SERVICE\${svc}:(OI)(CI)F" | Out-Null
& sc.exe qc $svc
& sc.exe qprivs $svc

$vss = "vss`t$base\origem`t$base\origem\travado.txt`tconteudo travado"
$rede = @(
    "rede-direto`t\\localhost\spikeb2\d.txt",
    "rede-logon`t\\localhost\spikeb2\l.txt`t$env:COMPUTERNAME\spikeb2net`t$pw",
    "rede-wnet`t\\localhost\spikeb2`t$env:COMPUTERNAME\spikeb2net`t$pw`t\\localhost\spikeb2\w.txt",
    "rede-produto`t\\localhost\spikeb2`t$env:COMPUTERNAME\spikeb2net`t$pw`t\\localhost\spikeb2\p.txt"
)
$espaco = "espaco`t$base\origem"
$vac = 'HKLM:\SYSTEM\CurrentControlSet\Services\VSS\VssAccessControl'

"=== 1. VSS e rede na conta virtual, sem nada"
Invoke-Servico 'C0a rede sem VSS' $rede
Invoke-Servico 'C0 sem nada' @($espaco, $vss)
Invoke-Admin 'controle' @($espaco, $vss)

"=== 2. VssAccessControl"
New-Item -Force $vac | Out-Null
New-ItemProperty -Path $vac -Name "NT SERVICE\$svc" -Value 1 -PropertyType DWord -Force | Out-Null
Invoke-Servico 'C1 VssAccessControl' @($vss)

"=== 3. Operadores de Backup (sem VssAccessControl)"
Remove-ItemProperty -Path $vac -Name "NT SERVICE\$svc" -ErrorAction SilentlyContinue
try { Add-LocalGroupMember -SID 'S-1-5-32-551' -Member "NT SERVICE\$svc" -ErrorAction Stop; 'adicionado ao grupo' }
catch { "Add-LocalGroupMember falhou: $_"; & net localgroup 'Backup Operators' "NT SERVICE\$svc" /add }
Invoke-Servico 'C2 Operadores de Backup' (@($espaco, $vss) + $rede)

"=== 4. Operadores de Backup + VssAccessControl"
New-ItemProperty -Path $vac -Name "NT SERVICE\$svc" -Value 1 -PropertyType DWord -Force | Out-Null
Invoke-Servico 'C3 os dois' @($vss, "ciclos`t5`t$base\origem")

$ids = @(); $ids2 = @()
if ($ComR53) {
"=== 5. R53a: 30 cópias temporárias com 3 persistentes mais antigas"
$t0 = Get-Date
$ids = @()
for ($i = 0; $i -lt 3; $i++) {
    $r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create -Arguments @{ Volume = 'C:\'; Context = 'ClientAccessible' }
    "persistente criada: retorno $($r.ReturnValue) id $($r.ShadowID)"
    if ($r.ShadowID) { $ids += $r.ShadowID }
}
"persistentes antes: $(@((Sombras) | Where-Object { $ids -contains $_.ID }).Count) de $($ids.Count)"
Invoke-Admin 'R53a ciclos' @("ciclos`t30`t$base\origem")
"persistentes depois: $(@((Sombras) | Where-Object { $ids -contains $_.ID }).Count) de $($ids.Count); total no sistema: $((Sombras).Count)"
Eventos-Volsnap $t0

"=== 6. R53b: escrita pesada (1800 MiB) com espaço de diferenças de 1 GB"
$grande = "$base\grande.bin"
$buf = New-Object byte[] (1MB); (New-Object Random 7).NextBytes($buf)
$fs = [System.IO.File]::Create($grande); for ($i = 0; $i -lt 2048; $i++) { $fs.Write($buf, 0, $buf.Length) }; $fs.Close()
$t1 = Get-Date
& vssadmin resize shadowstorage /for=C: /on=C: /maxsize=1GB
& vssadmin list shadowstorage
"persistentes antes: $(@((Sombras) | Where-Object { $ids -contains $_.ID }).Count) de $($ids.Count)"
Invoke-Admin 'R53b escrita' @("escrita`t$base\origem`t$grande`t1800")
"persistentes depois: $(@((Sombras) | Where-Object { $ids -contains $_.ID }).Count) de $($ids.Count); total no sistema: $((Sombras).Count)"
Eventos-Volsnap $t1
& vssadmin resize shadowstorage /for=C: /on=C: /maxsize=UNBOUNDED | Out-Null

"=== 7. R53c: mesma escrita sem cópia nossa (controle: as persistentes sozinhas)"
$ids2 = @()
for ($i = 0; $i -lt 2; $i++) {
    $r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create -Arguments @{ Volume = 'C:\'; Context = 'ClientAccessible' }
    if ($r.ShadowID) { $ids2 += $r.ShadowID }
}
& vssadmin resize shadowstorage /for=C: /on=C: /maxsize=1GB | Out-Null
$t2 = Get-Date
$fs = [System.IO.File]::OpenWrite($grande); $rnd = New-Object Random 11
for ($i = 0; $i -lt 1800; $i++) { $rnd.NextBytes($buf); $fs.Write($buf, 0, $buf.Length) }; $fs.Flush($true); $fs.Close()
"persistentes (novas) depois: $(@((Sombras) | Where-Object { $ids2 -contains $_.ID }).Count) de $($ids2.Count)"
Eventos-Volsnap $t2
& vssadmin resize shadowstorage /for=C: /on=C: /maxsize=UNBOUNDED | Out-Null

}
"--- limpeza"
$trava.Close()
(Sombras) | Where-Object { ($ids + $ids2) -contains $_.ID } | Remove-CimInstance -ErrorAction SilentlyContinue
Remove-ItemProperty -Path $vac -Name "NT SERVICE\$svc" -ErrorAction SilentlyContinue
if ((Test-Path $vac) -and -not (Get-Item $vac).Property) { Remove-Item $vac -ErrorAction SilentlyContinue }
try { Remove-LocalGroupMember -SID 'S-1-5-32-551' -Member "NT SERVICE\$svc" -ErrorAction Stop; 'removido do grupo' } catch { "!! Remove-LocalGroupMember: $_" }
& $Exe revoke "NT SERVICE\$svc"
& sc.exe stop $svc 2>&1 | Out-Null
& sc.exe delete $svc | Out-Null
Remove-SmbShare -Name spikeb2 -Force -ErrorAction SilentlyContinue
Remove-LocalUser -Name spikeb2net -ErrorAction SilentlyContinue
# Só as pastas que este script criou (nome fixo do spike).
Start-Sleep -Seconds 2
foreach ($d in $bin, $data, $base) { if ($d -like '*PandaSpikeB2*' -or $d -eq 'C:\spike-b2') { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue } }
"sobrou: serviço=$([bool](Get-Service $svc -ErrorAction SilentlyContinue)) usuário=$([bool](Get-LocalUser spikeb2net -ErrorAction SilentlyContinue)) share=$([bool](Get-SmbShare spikeb2 -ErrorAction SilentlyContinue)) chaveVSS=$((Get-ItemProperty $vac -ErrorAction SilentlyContinue).PSObject.Properties.Name -contains "NT SERVICE\$svc") pastas=$(@($bin, $data, $base | Where-Object { Test-Path $_ }) -join ',')"
"cópias de sombra no fim: $((Sombras).Count)"
"=== fim do spike"
