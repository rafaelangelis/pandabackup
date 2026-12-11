# Queda de energia de verdade (Fase 13a, ADR-034): desliga uma máquina
# virtual Hyper-V "na tomada" (Stop-VM -TurnOff) em instantes sorteados
# enquanto ela faz backups sem parar, religa e confere o repositório.
#
# NÃO roda na CI (os runners não têm Hyper-V aninhado) e NÃO deve rodar
# em uma máquina de uso: precisa de um computador com Hyper-V e de uma VM
# Windows 10/11 só para isto, ligada, com o PowerShell Direct funcionando
# (credencial de administrador da VM). Até alguém rodar, o resultado é
# "não executado" (TESTING.md §20). Só mexe na VM informada.
#
# Uso (PowerShell como administrador, no computador hospedeiro):
#   scripts/robustez/queda-de-energia-vm.ps1 -VM PandaQueda -Exe target\release\pandabackup-cli.exe -Confirmo
# -Formato 2|3|4 (padrão 4, o do aplicativo); cada formato usa a sua pasta
# dentro da VM. -Credencial evita a janela que pede a senha da VM.
#
# A cada rodada: liga o laço de backups na VM, espera de -MinSeg a -MaxSeg
# segundos, corta a energia, religa, espera o Windows voltar e roda a
# conferência dentro da VM. Para na primeira falha (a VM fica como está,
# para análise) e grava tudo em queda-de-energia.log.
param(
    [Parameter(Mandatory = $true)][string]$VM,
    [Parameter(Mandatory = $true)][string]$Exe,
    [int]$Rodadas = 50,
    [int]$MinSeg = 5,
    [int]$MaxSeg = 90,
    [ValidateSet(2, 3, 4)][int]$Formato = 4,
    [pscredential]$Credencial,
    [switch]$Confirmo
)
$ErrorActionPreference = 'Stop'
if (-not $Confirmo) {
    throw "Este teste desliga a VM '$VM' à força várias vezes. Rode de novo com -Confirmo se ela é só para isto."
}
$log = Join-Path (Get-Location) 'queda-de-energia.log'
function Log([string]$m) {
    $linha = "$(Get-Date -Format s) $m"
    Write-Host $linha
    Add-Content -Path $log -Value $linha -Encoding utf8
}
$Exe = (Resolve-Path $Exe).Path
$convidado = Join-Path $PSScriptRoot 'queda-de-energia-convidado.ps1'
$cred = if ($Credencial) { $Credencial } else { Get-Credential -Message "Administrador da VM $VM" }
$base = "C:\panda-queda\formato-$Formato"

function Sessao {
    for ($i = 0; $i -lt 120; $i++) {
        try { return New-PSSession -VMName $VM -Credential $cred -ErrorAction Stop }
        catch { Start-Sleep -Seconds 5 }
    }
    throw "a VM $VM não voltou em 10 minutos"
}

Log "== VM $VM, formato $Formato, $Rodadas rodada(s), corte entre $MinSeg e $MaxSeg s"
$s = Sessao
Invoke-Command -Session $s { New-Item -ItemType Directory -Force 'C:\panda-queda' | Out-Null }
Copy-Item -ToSession $s -Path $Exe -Destination 'C:\panda-queda\pandabackup-cli.exe' -Force
Copy-Item -ToSession $s -Path $convidado -Destination 'C:\panda-queda\convidado.ps1' -Force
$r = Invoke-Command -Session $s { param($b, $f) & 'C:\panda-queda\convidado.ps1' -Modo Preparar -Base $b -Formato $f; $LASTEXITCODE } -ArgumentList $base, $Formato
if ($r[-1] -ne 0) { throw "preparação falhou: $r" }
Remove-PSSession $s

$rng = [Random]::new()
for ($rodada = 1; $rodada -le $Rodadas; $rodada++) {
    $s = Sessao
    # O laço roda dentro da VM até a energia cair.
    Invoke-Command -Session $s -AsJob { param($b, $f) & 'C:\panda-queda\convidado.ps1' -Modo Laco -Base $b -Formato $f } -ArgumentList $base, $Formato | Out-Null
    $espera = $rng.Next($MinSeg, $MaxSeg + 1)
    Start-Sleep -Seconds $espera
    Stop-VM -Name $VM -TurnOff -Force
    Get-Job | Remove-Job -Force
    Remove-PSSession $s -ErrorAction SilentlyContinue
    Start-VM -Name $VM
    $s = Sessao
    $saida = Invoke-Command -Session $s { param($b, $f) & 'C:\panda-queda\convidado.ps1' -Modo Conferir -Base $b -Formato $f 2>&1 | Out-String; $LASTEXITCODE } -ArgumentList $base, $Formato
    Remove-PSSession $s
    $codigo = $saida[-1]
    Log "rodada $rodada (corte após $espera s): $($saida[0..($saida.Count - 2)] -join ' ')"
    if ($codigo -ne 0) {
        Log "FALHA na rodada ${rodada}: a VM ficou como está para análise"
        exit 1
    }
}
Log "== $Rodadas queda(s) de energia: tudo conferido"
