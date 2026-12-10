# Parte de dentro da máquina virtual do teste de queda de energia (Fase
# 13a, ADR-034). Chamado por queda-de-energia-vm.ps1; não roda sozinho
# fora de uma VM de teste.
#
#   -Modo Laco     : muda a pasta de origem, grava o "estado" esperado (com
#                    flush até o disco) e faz backup, sem parar, até a VM
#                    ser desligada "na tomada".
#   -Modo Conferir : depois de religar, confere o repositório: verificação
#                    completa, nenhum snapshot pela metade e cada snapshot
#                    concluído restaurando exatamente um dos estados
#                    gravados antes de um backup. Sai com 0 (tudo certo) ou
#                    1 (falha, com o motivo).
param(
    [Parameter(Mandatory = $true)][ValidateSet('Preparar', 'Laco', 'Conferir')][string]$Modo,
    [string]$Exe = 'C:\panda-queda\pandabackup-cli.exe',
    [string]$Base = 'C:\panda-queda'
)
$ErrorActionPreference = 'Continue'
$dados = Join-Path $Base 'dados'
$repo = Join-Path $Base 'repo'
$origem = Join-Path $Base 'origem'
$estados = Join-Path $Base 'estados'

function Invoke-PandaCli([string[]]$a) {
    $saida = & $Exe --data-dir $dados --vss nunca @a 2>&1 | Out-String
    [pscustomobject]@{ Codigo = $LASTEXITCODE; Texto = $saida }
}
function Arvore([string]$raiz) {
    (Get-ChildItem $raiz -Recurse -File | Sort-Object FullName | ForEach-Object {
        $_.FullName.Substring($raiz.Length) + ' ' + (Get-FileHash $_.FullName -Algorithm SHA256).Hash
    }) -join "`n"
}
function Grava-Duravel([string]$caminho, [string]$texto) {
    # Grava e só volta depois do flush até o disco (FlushFileBuffers).
    $b = [Text.Encoding]::UTF8.GetBytes($texto)
    $f = [IO.FileStream]::new($caminho, 'Create', 'Write', 'None', 4096, 'WriteThrough')
    try { $f.Write($b, 0, $b.Length); $f.Flush($true) } finally { $f.Dispose() }
}

switch ($Modo) {
    'Preparar' {
        foreach ($p in @($dados, $origem, $estados)) { New-Item -ItemType Directory -Force $p | Out-Null }
        $rng = [Random]::new()
        for ($i = 0; $i -lt 300; $i++) {
            $b = New-Object byte[] ($rng.Next(1, 300000))
            $rng.NextBytes($b)
            [IO.File]::WriteAllBytes((Join-Path $origem ("arquivo-{0:D3}.bin" -f $i)), $b)
        }
        $r = Invoke-PandaCli @('repo', 'init', '--formato', '2', $repo)
        if ($r.Codigo -ne 0) { Write-Host $r.Texto; exit 1 }
        Write-Host 'preparado'
    }
    'Laco' {
        $rng = [Random]::new()
        $n = (Get-ChildItem $estados -File -ErrorAction SilentlyContinue).Count
        while ($true) {
            $arquivos = Get-ChildItem $origem -File
            for ($k = 0; $k -lt 15; $k++) {
                $a = $arquivos[$rng.Next(0, $arquivos.Count)]
                $b = New-Object byte[] ($rng.Next(1, 300000))
                $rng.NextBytes($b)
                [IO.File]::WriteAllBytes($a.FullName, $b)
            }
            # O estado vai para o disco ANTES do backup começar.
            Grava-Duravel (Join-Path $estados ("estado-{0:D6}.txt" -f $n)) (Arvore $origem)
            $n++
            Invoke-PandaCli @('snapshot', 'create', $repo, '--dir', $origem) | Out-Null
        }
    }
    'Conferir' {
        $falhou = $false
        $r = Invoke-PandaCli @('repo', 'verify', $repo, '--full')
        if ($r.Codigo -ne 0) { Write-Host "FALHA verificação completa:`n$($r.Texto)"; $falhou = $true }
        $lista = (Invoke-PandaCli @('--json', 'snapshot', 'list', $repo)).Texto | ConvertFrom-Json
        $meio = @($lista | Where-Object { $_.status -notin @('committed', 'failed') })
        if ($meio.Count -gt 0) { Write-Host "FALHA snapshot pela metade: $($meio.id -join ', ')"; $falhou = $true }
        $conhecidos = @{}
        Get-ChildItem $estados -File | ForEach-Object {
            $conhecidos[[IO.File]::ReadAllText($_.FullName)] = $_.Name
        }
        $concluidos = @($lista | Where-Object { $_.status -eq 'committed' })
        foreach ($s in $concluidos) {
            $dest = Join-Path $Base ('conferir-' + $s.id)
            $r = Invoke-PandaCli @('restore', $repo, $s.id, '--to', $dest)
            if ($r.Codigo -ne 0) {
                Write-Host "FALHA restaurar $($s.id):`n$($r.Texto)"; $falhou = $true; continue
            }
            $arv = Arvore $dest
            if (-not $conhecidos.ContainsKey($arv)) {
                Write-Host "FALHA $($s.id) restaurou algo que não é nenhum estado gravado"; $falhou = $true
            }
            Remove-Item $dest -Recurse -Force
        }
        Get-ChildItem $Base -Directory -Filter '*.panda-parcial-*' | Remove-Item -Recurse -Force
        Write-Host "conferidos: $($concluidos.Count) snapshot(s) concluído(s), $(@($lista).Count) no total"
        if ($falhou) { exit 1 }
        Write-Host 'ok'
    }
}
