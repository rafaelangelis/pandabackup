# Roda o teste de queda de energia (R122) de ponta a ponta num computador
# com Hyper-V: cria a VM (criar-vm-queda.ps1) se ela ainda não existe e
# roda queda-de-energia-vm.ps1 no formato 4 (padrão do aplicativo) e no
# formato 3. Tudo fica registrado em <Pasta>\executar-r122.log e nos
# queda-de-energia.log de cada formato.
#
# Uso (PowerShell como ADMINISTRADOR):
#   scripts/robustez/executar-r122.ps1 -Iso F:\panda-r122\win11.iso -Pasta F:\panda-r122 -Exe target\release\pandabackup-cli.exe -Confirmo
param(
    [Parameter(Mandatory = $true)][string]$Iso,
    [Parameter(Mandatory = $true)][string]$Pasta,
    [Parameter(Mandatory = $true)][string]$Exe,
    [string]$VM = 'PandaQueda',
    [int]$RodadasFormato4 = 50,
    [int]$RodadasFormato3 = 25,
    [switch]$Confirmo
)
$ErrorActionPreference = 'Stop'
if (-not $Confirmo) { throw "Cria e desliga à força a VM '$VM' várias vezes. Rode de novo com -Confirmo." }
$Exe = (Resolve-Path $Exe).Path
Start-Transcript -Path (Join-Path $Pasta 'executar-r122.log') -Append | Out-Null
try {
    if (-not (Get-VM -Name $VM -ErrorAction SilentlyContinue)) {
        & (Join-Path $PSScriptRoot 'criar-vm-queda.ps1') -Iso $Iso -Pasta $Pasta -VM $VM -Confirmo
    }
    $linhas = Get-Content (Join-Path $Pasta 'vm-senha.txt') -Encoding UTF8
    $senha = ($linhas | Where-Object { $_ -like 'senha: *' }) -replace '^senha: ', ''
    $cred = [pscredential]::new('panda', (ConvertTo-SecureString $senha -AsPlainText -Force))

    if ((Get-VM -Name $VM).State -ne 'Running') { Start-VM -Name $VM }
    $s = $null
    for ($i = 0; $i -lt 120 -and -not $s; $i++) {
        try { $s = New-PSSession -VMName $VM -Credential $cred -ErrorAction Stop } catch { Start-Sleep -Seconds 5 }
    }
    if (-not $s) { throw 'a VM não respondeu ao PowerShell Direct' }
    # 1º: o programa roda num Windows recém-instalado? (achado do R130)
    Invoke-Command -Session $s {
        # Windows cliente vem com scripts bloqueados (Restricted).
        Set-ExecutionPolicy -Scope LocalMachine -ExecutionPolicy Bypass -Force
        New-Item -ItemType Directory -Force 'C:\panda-queda' | Out-Null
    }
    Copy-Item -ToSession $s -Path $Exe -Destination 'C:\panda-queda\pandabackup-cli.exe' -Force
    $versao = Invoke-Command -Session $s { $o = & 'C:\panda-queda\pandabackup-cli.exe' --version 2>&1 | Out-String; "$LASTEXITCODE|$o" }
    Write-Host "CLI na VM limpa: $versao"
    if (-not $versao.StartsWith('0|')) {
        # Sem o Visual C++ Runtime na VM: copia a DLL do hospedeiro só para
        # o teste seguir (o defeito fica registrado acima).
        Copy-Item -ToSession $s -Path "$env:SystemRoot\System32\vcruntime140.dll" -Destination 'C:\panda-queda\vcruntime140.dll' -Force
        $versao = Invoke-Command -Session $s { $o = & 'C:\panda-queda\pandabackup-cli.exe' --version 2>&1 | Out-String; "$LASTEXITCODE|$o" }
        Write-Host "CLI com vcruntime140.dll ao lado: $versao"
    }
    Remove-PSSession $s

    $queda = Join-Path $PSScriptRoot 'queda-de-energia-vm.ps1'
    foreach ($f in @(@{ Formato = 4; Rodadas = $RodadasFormato4 }, @{ Formato = 3; Rodadas = $RodadasFormato3 })) {
        if ($f.Rodadas -le 0) { continue }
        $dir = Join-Path $Pasta "formato-$($f.Formato)"
        New-Item -ItemType Directory -Force $dir | Out-Null
        Push-Location $dir
        try {
            & $queda -VM $VM -Exe $Exe -Rodadas $f.Rodadas -Formato $f.Formato -Credencial $cred -Confirmo
            Write-Host "formato $($f.Formato): código $LASTEXITCODE"
        } finally { Pop-Location }
    }
    Write-Host '== R122 terminado'
} catch {
    Write-Host "ERRO: $($_.Exception.Message)"
    exit 1
} finally {
    Stop-Transcript | Out-Null
}
