# Ensaio de restauração "perdi o computador" (Fase 13c). Segue o guia
# docs\usuario\perdi-o-computador.md: com só o repositório e a chave de
# recuperação, recupera tudo num computador "novo".
#
#   1. computador antigo: instala, cria um repositório cifrado, faz dois
#      backups e anota a chave de recuperação mostrada uma única vez;
#   2. perda: desinstala, APAGA %LOCALAPPDATA%\PandaBackup (catálogo e
#      chaves lembradas) e a pasta de origem; o repositório vai para outro
#      caminho, como um disco externo ligado noutro computador;
#   3. computador novo: instala do zero, traz os snapshots para o catálogo
#      com a chave de recuperação, verifica, restaura os dois e confere
#      byte a byte; define uma senha nova com a chave e confere que ela
#      abre o repositório;
#   5. com um servidor SFTP de teste (PANDA_SFTP_TEST_*, obrigatório com
#      PANDA_REQUIRE_SFTP_TESTS=1): outro computador novo, SEM o
#      repositório, só com a cópia que estava no servidor (R135): baixa
#      sem cadastro, abre com a chave de recuperação e restaura.
#
# Apaga dados do usuário do Windows em que roda: SÓ na CI (runner
# descartável), sem opção para forçar.
param([Parameter(Mandatory = $true)][string]$Instalador)
$ErrorActionPreference = 'Continue'
if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'O ensaio apaga o catálogo e as chaves deste usuário do Windows: roda só na CI.'
}
$Instalador = (Resolve-Path $Instalador).Path
$pasta = Join-Path $env:ProgramFiles 'PANDA BACKUP'
$cli = Join-Path $pasta 'pandabackup-cli.exe'
$dados = Join-Path $env:LOCALAPPDATA 'PandaBackup'
$base = Join-Path $env:RUNNER_TEMP 'ensaio'
$origem = Join-Path $base 'Documentos'
$repoAntigo = Join-Path $base 'disco-externo-no-pc-antigo\backup'
$repoNovo = Join-Path $base 'disco-externo-no-pc-novo\backup'
$senha = 'senha-do-ensaio-de-restauracao-1'
$senhaNova = 'senha-nova-depois-do-ensaio-2'
$falhas = New-Object System.Collections.Generic.List[string]

function Confere([bool]$ok, [string]$o_que) {
    if ($ok) { Write-Host "  ok    $o_que" }
    else { Write-Host "  FALHA $o_que" -ForegroundColor Red; $falhas.Add($o_que) }
}
function Exige([bool]$ok, [string]$o_que) {
    Confere $ok $o_que
    if (-not $ok) { Write-Host "FALHAS: $($falhas -join '; ')" -ForegroundColor Red; exit 1 }
}
function Wait-Codigo($p) {
    if (-not $p.WaitForExit(900000)) { $p.Kill(); return -999 }
    $p.ExitCode
}
function Invoke-Panda([string[]]$a, [string]$entrada = '') {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $cli
    foreach ($x in $a) { $psi.ArgumentList.Add($x) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    $p.StandardInput.Write($entrada)
    $p.StandardInput.Close()
    $out = $p.StandardOutput.ReadToEndAsync()
    $err = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(600000)) { $p.Kill(); throw "tempo esgotado: $a" }
    [pscustomobject]@{ Codigo = $p.ExitCode; Saida = $out.Result; Erro = $err.Result }
}
function Arvore([string]$raiz) {
    Get-ChildItem $raiz -Recurse -File | Sort-Object FullName | ForEach-Object {
        $_.FullName.Substring($raiz.Length) + ' ' + (Get-FileHash $_.FullName -Algorithm SHA256).Hash
    }
}
function Instalar {
    Wait-Codigo (Start-Process -FilePath $Instalador -ArgumentList @('/S', '/SEMSERVICO') -PassThru)
}
function Desinstalar {
    $p = Start-Process -FilePath (Join-Path $pasta 'uninstall.exe') -ArgumentList @('/S', "_?=$pasta") -PassThru
    $c = Wait-Codigo $p
    Remove-Item (Join-Path $pasta 'uninstall.exe') -ErrorAction SilentlyContinue
    Remove-Item $pasta -ErrorAction SilentlyContinue
    $c
}

# Um teste anterior no mesmo runner pode deixar a pasta (o desinstalador
# rodado com _?= não apaga a si mesmo): vale o programa não estar lá.
Exige (-not (Test-Path $cli)) 'nada instalado antes do ensaio'
# Dados de um teste anterior no mesmo runner: guardados ao lado, não
# apagados.
if (Test-Path $dados) {
    Move-Item $dados "$dados.antes-do-ensaio-$PID"
    Write-Host "  (catálogo de um teste anterior guardado em $dados.antes-do-ensaio-$PID)"
}

Write-Host '== 1. Computador antigo'
Exige ((Instalar) -eq 0) 'instalado'
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
foreach ($d in 'Contratos', 'Fotos\2026', 'Planilhas') {
    New-Item -ItemType Directory -Force (Join-Path $origem $d) | Out-Null
}
for ($i = 0; $i -lt 60; $i++) {
    $d = @('Contratos', 'Fotos\2026', 'Planilhas')[$i % 3]
    $b = New-Object byte[] (1024 * (1 + ($i * 37) % 900))
    $rng.GetBytes($b)
    [IO.File]::WriteAllBytes((Join-Path $origem "$d\arquivo-$i.bin"), $b)
}
Set-Content (Join-Path $origem 'leia-me com acentuação.txt') 'Relatório anual — versão final' -Encoding utf8
New-Item -ItemType Directory -Force (Split-Path $repoAntigo) | Out-Null
Confere ((Invoke-Panda @('catalog', 'init')).Codigo -eq 0) 'catálogo criado'
$r = Invoke-Panda @('--senha-stdin', 'repo', 'init', '--kdf-minimo', '--lembrar', $repoAntigo) "$senha`n$senha`n"
Exige ($r.Codigo -eq 0) "repositório cifrado criado $($r.Erro)"
$m = [regex]::Match($r.Saida, '=+ CHAVE DE RECUPERAÇÃO =+\r?\n(.+?)\r?\n=+')
Exige $m.Success 'chave de recuperação mostrada na criação'
$chave = $m.Groups[1].Value.Trim()
$r = Invoke-Panda @('snapshot', 'create', $repoAntigo, '--dir', $origem)
Confere ($r.Codigo -eq 0) "primeiro backup $($r.Erro)"
$arvore1 = Arvore $origem
Set-Content (Join-Path $origem 'Planilhas\orcamento.csv') 'mes;valor' -Encoding utf8
Remove-Item (Join-Path $origem 'Contratos\arquivo-0.bin')
$r = Invoke-Panda @('snapshot', 'create', $repoAntigo, '--dir', $origem)
Confere ($r.Codigo -eq 0) "segundo backup $($r.Erro)"
$arvore2 = Arvore $origem

# Cópia num servidor SFTP (cadastrada e enviada no computador antigo).
$sftp = $null
if ($env:PANDA_SFTP_TEST_HOST) {
    $sftp = [pscustomobject]@{
        Local = "$($env:PANDA_SFTP_TEST_USER)@$($env:PANDA_SFTP_TEST_HOST):$($env:PANDA_SFTP_TEST_PORT)$($env:PANDA_SFTP_TEST_DIR)/ensaio-$PID"
        Senha = (Get-Content $env:PANDA_SFTP_TEST_PASSWORD_FILE -Raw -Encoding utf8).Trim()
        Impressao = $null
    }
    # A impressão digital viria do administrador do servidor; aqui, a que o
    # servidor apresenta (o app mostra a verdadeira quando a dada não bate).
    $r = Invoke-Panda @('--senha-stdin', 'destino', 'adicionar', $repoAntigo, '--sftp', $sftp.Local, '--impressao', 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA') "$($sftp.Senha)`n"
    $m = [regex]::Matches($r.Saida + $r.Erro, 'SHA256:[A-Za-z0-9+/]{43}') | Where-Object { $_.Value -notmatch '^SHA256:A{43}$' } | Select-Object -First 1
    Exige ($null -ne $m) "impressão digital do servidor SFTP ($($r.Erro.Trim()))"
    $sftp.Impressao = $m.Value
    $r = Invoke-Panda @('--senha-stdin', 'destino', 'adicionar', $repoAntigo, '--sftp', $sftp.Local, '--impressao', $sftp.Impressao) "$($sftp.Senha)`n"
    Exige ($r.Codigo -eq 0) "cópia SFTP cadastrada $($r.Erro)"
    # O cadastro guarda o caminho canônico do servidor: envia pelo id.
    $id = @((Invoke-Panda @('--json', 'destino', 'listar')).Saida | ConvertFrom-Json)[0].id
    $r = Invoke-Panda @('destino', 'enviar', $id)
    Exige ($r.Codigo -eq 0) "cópia SFTP enviada $($r.Erro)"
} elseif ($env:PANDA_REQUIRE_SFTP_TESTS -eq '1') {
    Exige $false 'PANDA_REQUIRE_SFTP_TESTS=1 mas o servidor SFTP de teste não foi configurado'
} else {
    Write-Host '  (sem servidor SFTP de teste: passo 5 pulado)'
}

Write-Host '== 2. Perda do computador'
Confere ((Desinstalar) -eq 0) 'desinstalado'
Remove-Item $dados -Recurse -Force
Remove-Item $origem -Recurse -Force
New-Item -ItemType Directory -Force (Split-Path $repoNovo) | Out-Null
Move-Item $repoAntigo $repoNovo
Exige (-not (Test-Path $dados) -and -not (Test-Path $origem)) 'catálogo, chaves e originais apagados'

Write-Host '== 3. Computador novo, só com o repositório e a chave de recuperação'
$cronometro = [System.Diagnostics.Stopwatch]::StartNew()
Exige ((Instalar) -eq 0) 'instalado do zero'
Confere ((Invoke-Panda @('catalog', 'init')).Codigo -eq 0) 'catálogo novo'
# Como o guia (passo 3): abrir o repositório existente com a chave.
$r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'repo', 'abrir', $repoNovo) "$chave`n"
Exige ($r.Codigo -eq 0) "repositório aberto com a chave $($r.Erro)"
Confere ($r.Saida -match '2 versão\(ões\) concluída\(s\)') "as 2 versões encontradas ao abrir"
$r = Invoke-Panda @('--senha-stdin', 'repo', 'verify', $repoNovo) "$senha-errada`n"
Confere ($r.Codigo -ne 0 -and $r.Erro -match 'senha|password') "senha errada não abre ($($r.Erro.Trim()))"
# Computador novo: nenhuma chave lembrada; abrir pede a chave.
$r = Invoke-Panda @('--json', '--chave-recuperacao', '--senha-stdin', 'snapshot', 'list', $repoNovo) "$chave`n"
$lista = @($r.Saida | ConvertFrom-Json | Where-Object { $_.status -eq 'committed' })
Exige ($lista.Count -eq 2) "os 2 snapshots aparecem ($($lista.Count)) $($r.Erro)"
$r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'repo', 'verify', $repoNovo, '--full') "$chave`n"
Confere ($r.Codigo -eq 0) "verificação completa $($r.Erro)"
$restaurados = @()
foreach ($s in $lista) {
    $dest = Join-Path $base "restaurado-$($s.id)"
    $r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'restore', $repoNovo, $s.id, '--to', $dest) "$chave`n"
    Confere ($r.Codigo -eq 0) "restauração de $($s.id) $($r.Erro)"
    $restaurados += , (Arvore $dest)
}
$iguais1 = @($restaurados | Where-Object { $null -eq (Compare-Object $_ $arvore1) }).Count
$iguais2 = @($restaurados | Where-Object { $null -eq (Compare-Object $_ $arvore2) }).Count
Confere ($iguais1 -eq 1 -and $iguais2 -eq 1) 'cada snapshot restaurou exatamente a pasta do seu momento'
$cronometro.Stop()
Write-Host ("MEDIDA recuperação completa (instalar, sincronizar, verificar, restaurar 2 snapshots): {0:N1} s" -f $cronometro.Elapsed.TotalSeconds)

Write-Host '== 4. Senha nova com a chave de recuperação'
$r = Invoke-Panda @('--senha-stdin', 'repo', 'senha', 'redefinir', $repoNovo, '--kdf-minimo') "$chave`n$senhaNova`n$senhaNova`n"
Confere ($r.Codigo -eq 0) "senha redefinida $($r.Erro)"
$r = Invoke-Panda @('--senha-stdin', 'repo', 'verify', $repoNovo) "$senhaNova`n"
Confere ($r.Codigo -eq 0) "a senha nova abre o repositório $($r.Erro)"
$r = Invoke-Panda @('--senha-stdin', 'repo', 'verify', $repoNovo) "$senha`n"
Confere ($r.Codigo -ne 0) 'a senha antiga não abre mais'
$r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'repo', 'verify', $repoNovo) "$chave`n"
Confere ($r.Codigo -eq 0) 'a chave de recuperação continua abrindo'

if ($sftp) {
    Write-Host '== 5. Outro computador novo, só com a cópia no servidor SFTP'
    $cronometro = [System.Diagnostics.Stopwatch]::StartNew()
    Remove-Item $dados -Recurse -Force
    Remove-Item $repoNovo -Recurse -Force
    Exige (-not (Test-Path $dados) -and -not (Test-Path $repoNovo)) 'catálogo e repositório apagados: só sobrou o servidor'
    Confere ((Invoke-Panda @('catalog', 'init')).Codigo -eq 0) 'catálogo novo'
    $baixada = Join-Path $base 'baixada-do-servidor'
    $r = Invoke-Panda @('--senha-stdin', 'destino', 'recuperar', $baixada, '--sftp', $sftp.Local, '--impressao', $sftp.Impressao) "senha-errada-do-servidor`n"
    Confere ($r.Codigo -ne 0 -and -not (Test-Path (Join-Path $baixada 'PANDA-REPOSITORY'))) 'senha do servidor errada: nada baixado'
    $r = Invoke-Panda @('--senha-stdin', '--json', 'destino', 'recuperar', $baixada, '--sftp', $sftp.Local, '--impressao', $sftp.Impressao) "$($sftp.Senha)`n"
    Exige ($r.Codigo -eq 0) "cópia baixada sem cadastro $($r.Erro)"
    $d = $r.Saida | ConvertFrom-Json
    Confere ($d.complete -and $d.snapshots -eq 2) "cópia completa com 2 snapshots ($($d.snapshots))"
    # A cópia saiu antes da senha nova: a chave de recuperação abre.
    $r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'repo', 'abrir', $baixada) "$chave`n"
    Exige ($r.Codigo -eq 0) "cópia baixada aberta com a chave $($r.Erro)"
    $r = Invoke-Panda @('--json', '--chave-recuperacao', '--senha-stdin', 'snapshot', 'list', $baixada) "$chave`n"
    $lista = @($r.Saida | ConvertFrom-Json | Where-Object { $_.status -eq 'committed' })
    Exige ($lista.Count -eq 2) "os 2 snapshots aparecem na cópia baixada ($($lista.Count))"
    $restaurados = @()
    foreach ($s in $lista) {
        $dest = Join-Path $base "restaurado-do-servidor-$($s.id)"
        $r = Invoke-Panda @('--chave-recuperacao', '--senha-stdin', 'restore', $baixada, $s.id, '--to', $dest) "$chave`n"
        Confere ($r.Codigo -eq 0) "restauração de $($s.id) $($r.Erro)"
        $restaurados += , (Arvore $dest)
    }
    $iguais1 = @($restaurados | Where-Object { $null -eq (Compare-Object $_ $arvore1) }).Count
    $iguais2 = @($restaurados | Where-Object { $null -eq (Compare-Object $_ $arvore2) }).Count
    Confere ($iguais1 -eq 1 -and $iguais2 -eq 1) 'cada snapshot da cópia restaurou exatamente a pasta do seu momento'
    $cronometro.Stop()
    Write-Host ("MEDIDA recuperação só do servidor SFTP (baixar, abrir, restaurar 2 snapshots): {0:N1} s" -f $cronometro.Elapsed.TotalSeconds)
}

Confere ((Desinstalar) -eq 0) 'desinstalado no fim'
if ($falhas.Count -gt 0) {
    Write-Host "FALHAS ($($falhas.Count)):" -ForegroundColor Red
    $falhas | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host 'ensaio de restauração ok'
