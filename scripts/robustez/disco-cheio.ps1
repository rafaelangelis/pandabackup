# Disco cheio (Fase 13a, ADR-034): o repositório num disco virtual pequeno
# (96 MB) recebe um backup maior que o espaço livre.
#
# Confere:
#   1. o backup falha com erro claro (nunca "concluído");
#   2. a verificação completa do repositório continua passando;
#   3. o snapshot interrompido fica "failed", nenhum fica pela metade;
#   4. com menos dados, o backup volta a funcionar (depois da coleta, se
#      for preciso liberar o que o interrompido gravou) e restaura igual;
#   5. uma restauração para o disco cheio falha sem publicar o destino.
#
# Cria, formata e monta um disco virtual (diskpart): exige administrador e
# mexe nos discos da máquina. Roda SÓ na CI (runner descartável); fora dela
# se recusa, sem opção para forçar.
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string]$Letra = 'R'
)
$ErrorActionPreference = 'Continue'
if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'Este teste cria e monta um disco virtual: roda só na CI.'
}
$Exe = (Resolve-Path $Exe).Path
$base = Join-Path $env:RUNNER_TEMP 'disco-cheio'
New-Item -ItemType Directory -Force $base | Out-Null
$vhd = Join-Path $base 'pequeno.vhdx'
$dados = Join-Path $base 'dados'
New-Item -ItemType Directory -Force $dados | Out-Null
$origem = Join-Path $base 'origem'
$repo = "${Letra}:\repo"
$falhas = New-Object System.Collections.Generic.List[string]
function Confere([bool]$ok, [string]$o_que) {
    if ($ok) { Write-Host "  ok    $o_que" }
    else { Write-Host "  FALHA $o_que" -ForegroundColor Red; $falhas.Add($o_que) }
}
function Invoke-PandaCli([string[]]$a) {
    $saida = & $Exe --data-dir $dados --vss nunca @a 2>&1 | Out-String
    [pscustomobject]@{ Codigo = $LASTEXITCODE; Texto = $saida }
}
# Falta de espaço (ERROR_DISK_FULL = 112, ERROR_HANDLE_DISK_FULL = 39),
# e não outro motivo qualquer.
function Sem-Espaco([string]$texto) {
    $texto -match 'os error (112|39)\b' -or $texto -match '(?i)espa[cç]o|space'
}
function Arvore([string]$raiz) {
    Get-ChildItem $raiz -Recurse -File | Sort-Object FullName | ForEach-Object {
        $_.FullName.Substring($raiz.Length) + ' ' + (Get-FileHash $_.FullName -Algorithm SHA256).Hash
    }
}
# Nome diferente de "diskpart": o PowerShell não diferencia maiúsculas, e
# uma função "Diskpart" chamaria a si mesma em vez do diskpart.exe.
function Invoke-Diskpart([string]$roteiro) {
    $f = Join-Path $base 'diskpart.txt'
    Set-Content -Path $f -Value $roteiro -Encoding ascii
    & diskpart.exe /s $f | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "diskpart terminou com código $LASTEXITCODE" }
}

Write-Host '== Disco virtual de 96 MB'
Invoke-Diskpart @"
create vdisk file="$vhd" maximum=96 type=fixed
select vdisk file="$vhd"
attach vdisk
create partition primary
format fs=ntfs quick label=PANDACHEIO
assign letter=$Letra
"@
if (-not (Test-Path "${Letra}:\")) { throw "o disco virtual não montou em ${Letra}:" }

try {
    Write-Host '== Origem com 160 MB que não comprimem'
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    New-Item -ItemType Directory -Force $origem | Out-Null
    for ($i = 0; $i -lt 160; $i++) {
        $b = New-Object byte[] 1048576
        $rng.GetBytes($b)
        [IO.File]::WriteAllBytes((Join-Path $origem ("arquivo-{0:D3}.bin" -f $i)), $b)
    }

    $r = Invoke-PandaCli @('repo', 'init', '--formato', '2', $repo)
    Confere ($r.Codigo -eq 0) "repositório criado no disco pequeno ($($r.Codigo))"

    Write-Host '== Backup maior que o disco'
    $r = Invoke-PandaCli @('--json', 'snapshot', 'create', $repo, '--dir', $origem)
    Write-Host $r.Texto
    Confere ($r.Codigo -ne 0) 'o backup sem espaço falha (nunca "concluído")'
    Confere (Sem-Espaco $r.Texto) 'o motivo da falha é a falta de espaço'
    $r = Invoke-PandaCli @('repo', 'verify', $repo, '--full')
    Confere ($r.Codigo -eq 0) "verificação completa depois do disco cheio ($($r.Codigo))"
    if ($r.Codigo -ne 0) { Write-Host $r.Texto }
    $lista = (Invoke-PandaCli @('--json', 'snapshot', 'list', $repo)).Texto | ConvertFrom-Json
    Confere (@($lista | Where-Object { $_.status -eq 'committed' }).Count -eq 0) 'nenhum snapshot concluído com o disco cheio'
    Confere (@($lista | Where-Object { $_.status -notin @('committed', 'failed') }).Count -eq 0) 'nenhum snapshot pela metade'

    Write-Host '== Menos dados: o backup volta a funcionar'
    Get-ChildItem $origem -File | Select-Object -Skip 20 | Remove-Item
    $r = Invoke-PandaCli @('snapshot', 'create', $repo, '--dir', $origem)
    if ($r.Codigo -ne 0) {
        Write-Host '  (sem espaço ainda: coleta do que o backup interrompido gravou)'
        Write-Host $r.Texto
        $g = Invoke-PandaCli @('repo', 'gc', $repo)
        Write-Host $g.Texto
        $r = Invoke-PandaCli @('snapshot', 'create', $repo, '--dir', $origem)
    }
    Confere ($r.Codigo -eq 0) "backup de 20 MB depois de liberar espaço ($($r.Codigo))"
    if ($r.Codigo -ne 0) { Write-Host $r.Texto }
    $lista = (Invoke-PandaCli @('--json', 'snapshot', 'list', $repo)).Texto | ConvertFrom-Json
    $ok = @($lista | Where-Object { $_.status -eq 'committed' })
    Confere ($ok.Count -eq 1) 'um snapshot concluído'
    if ($ok.Count -ge 1) {
        $id = $ok[-1].id
        $dest = Join-Path $base 'restaurado'
        $r = Invoke-PandaCli @('restore', $repo, $id, '--to', $dest)
        Confere ($r.Codigo -eq 0) 'restauração (em outro disco) do snapshot depois do disco cheio'
        Confere ($null -eq (Compare-Object (Arvore $origem) (Arvore $dest))) 'restaurado igual à origem'

        Write-Host '== Restauração para o disco cheio'
        $enche = "${Letra}:\enche.bin"
        $livre = (Get-PSDrive $Letra).Free
        if ($livre -gt 4MB) {
            $f = [IO.File]::Create($enche); $f.SetLength($livre - 2MB); $f.Close()
        }
        $destCheio = "${Letra}:\restaurado"
        $r = Invoke-PandaCli @('restore', $repo, $id, '--to', $destCheio)
        Confere ($r.Codigo -ne 0) 'restauração sem espaço falha'
        Confere (Sem-Espaco $r.Texto) 'o motivo da falha da restauração é a falta de espaço'
        if (-not (Sem-Espaco $r.Texto)) { Write-Host $r.Texto }
        Confere (-not (Test-Path $destCheio)) 'nenhum destino incompleto publicado'
        Remove-Item $enche -ErrorAction SilentlyContinue
        $r = Invoke-PandaCli @('repo', 'verify', $repo, '--full')
        Confere ($r.Codigo -eq 0) 'repositório íntegro no fim'
    }
}
finally {
    Invoke-Diskpart @"
select vdisk file="$vhd"
detach vdisk
"@
}

if ($falhas.Count -gt 0) {
    Write-Host "FALHAS ($($falhas.Count)):" -ForegroundColor Red
    $falhas | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host 'disco cheio: tudo conferido'
