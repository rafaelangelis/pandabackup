# Teste do instalador (Fase 13b, ADR-035): instala, atualiza, recusa
# versão anterior, recusa desinstalar com os backups entregues ao serviço,
# desinstala sem apagar dados e reinstala. Usa o nome padrão do serviço
# (PandaBackup) e mexe em Arquivos de Programas, no registro e no
# Gerenciador de Serviços: roda SÓ na CI (runner descartável), sem opção
# para forçar.
#
#   -Antigo / -Novo  instaladores de duas versões (Novo > Antigo)
#   -Impressao       impressão digital do certificado que deve ter
#                    assinado tudo (opcional)
param(
    [Parameter(Mandatory = $true)][string]$Antigo,
    [Parameter(Mandatory = $true)][string]$Novo,
    [string]$Impressao
)
$ErrorActionPreference = 'Continue'
if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'Este teste instala o PANDA BACKUP e o serviço no computador: roda só na CI.'
}
$Antigo = (Resolve-Path $Antigo).Path
$Novo = (Resolve-Path $Novo).Path
$pasta = Join-Path $env:ProgramFiles 'PANDA BACKUP'
$cli = Join-Path $pasta 'pandabackup-cli.exe'
$pastaServico = Join-Path $env:ProgramFiles 'PandaBackup'
$chave = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\PANDA BACKUP'
$base = Join-Path $env:RUNNER_TEMP 'teste-instalador'
$origem = Join-Path $base 'origem'
$repo = Join-Path $base 'repo'
$senha = 'senha-de-teste-do-instalador-123'
$falhas = New-Object System.Collections.Generic.List[string]

function Confere([bool]$ok, [string]$o_que) {
    if ($ok) { Write-Host "  ok    $o_que" }
    else { Write-Host "  FALHA $o_que" -ForegroundColor Red; $falhas.Add($o_que) }
}
function Exige([bool]$ok, [string]$o_que) {
    Confere $ok $o_que
    if (-not $ok) { Resumo; exit 1 }
}
function Resumo {
    if ($falhas.Count -gt 0) {
        Write-Host "FALHAS ($($falhas.Count)):" -ForegroundColor Red
        $falhas | ForEach-Object { Write-Host "  $_" }
    }
}
# Espera um processo (no máximo 15 min: uma janela de erro inesperada no
# modo passivo não pode segurar a CI); devolve o código de saída.
function Wait-Codigo($p) {
    if (-not $p.WaitForExit(900000)) { $p.Kill(); return -999 }
    $p.ExitCode
}
# Instalador em modo silencioso (/S) ou passivo (/P: com janela de
# progresso, sem perguntas); devolve o código de saída.
function Invoke-Instalador([string]$exe, [string[]]$extra = @(), [string]$modo = '/S') {
    Wait-Codigo (Start-Process -FilePath $exe -ArgumentList (@($modo) + $extra) -PassThru)
}
# Desinstalador no lugar (_?=): sem isso ele se copia para a pasta
# temporária e o processo inicial termina antes da desinstalação.
function Invoke-Desinstalador {
    $u = Join-Path $pasta 'uninstall.exe'
    if (-not (Test-Path $u)) { return -1 }
    Wait-Codigo (Start-Process -FilePath $u -ArgumentList @('/S', "_?=$pasta") -PassThru)
}
function Invoke-Panda([string]$exe, [string[]]$a, [string]$entrada = '') {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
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
    if (-not $p.WaitForExit(300000)) { $p.Kill(); throw "tempo esgotado: $a" }
    [pscustomobject]@{ Codigo = $p.ExitCode; Saida = $out.Result; Erro = $err.Result; Tudo = $out.Result + $err.Result }
}
function Versao([string]$exe) {
    if (-not (Test-Path $exe)) { return $null }
    ((Invoke-Panda $exe @('--version')).Saida -split '\s+')[1]
}
function Servico { Get-CimInstance Win32_Service -Filter "Name='PandaBackup'" }
function VersaoRegistrada { (Get-ItemProperty $chave -ErrorAction SilentlyContinue).DisplayVersion }
function Arvore([string]$raiz) {
    Get-ChildItem $raiz -Recurse -File | Sort-Object FullName | ForEach-Object {
        $_.FullName.Substring($raiz.Length) + ' ' + (Get-FileHash $_.FullName -Algorithm SHA256).Hash
    }
}
function Snapshots {
    $r = Invoke-Panda $cli @('--json', 'snapshot', 'list', $repo)
    @($r.Saida | ConvertFrom-Json)
}

Exige ($null -eq (Servico)) 'nenhum serviço PandaBackup antes do teste'
Exige (-not (Test-Path $pasta)) 'nada instalado antes do teste'

Write-Host '== 1. Instalação (silenciosa, com o serviço)'
$codigo = Invoke-Instalador $Antigo
Exige ($codigo -eq 0) "instalador terminou bem ($codigo)"
foreach ($f in 'panda-backup.exe', 'pandabackup-cli.exe', 'pandabackup-bandeja.exe', 'uninstall.exe') {
    Confere (Test-Path (Join-Path $pasta $f)) "instalado: $f"
}
$vA = Versao $cli
Confere ($null -ne $vA -and (VersaoRegistrada) -eq $vA) "versão registrada no Windows = versão da CLI ($(VersaoRegistrada) / $vA)"
$s = Servico
Exige ($null -ne $s -and $s.State -eq 'Running') "serviço instalado e rodando ($($s.State))"
Confere ($s.StartName -eq 'NT SERVICE\PandaBackup') "conta virtual própria ($($s.StartName))"
Confere ((Versao (Join-Path $pastaServico 'pandabackup-cli.exe')) -eq $vA) 'o serviço roda a mesma versão'
$atalho = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\PANDA BACKUP.lnk'
Confere (Test-Path $atalho) 'atalho no menu Iniciar (para todos os usuários)'
$acl = (Get-Acl $pasta).Access | Where-Object {
    $_.IdentityReference -match 'Users|Usuários|Authenticated' -and
    ($_.FileSystemRights.ToString() -match 'Write|Modify|FullControl')
}
Confere ($null -eq $acl) 'usuários comuns não gravam na pasta do programa'
if ($Impressao) {
    foreach ($f in @($Antigo) + (Get-ChildItem $pasta -Filter '*.exe' | ForEach-Object FullName)) {
        $sig = Get-AuthenticodeSignature $f
        Confere ($sig.SignerCertificate.Thumbprint -eq $Impressao) "assinado: $(Split-Path -Leaf $f)"
    }
}

Write-Host '== 2. Dados do usuário e entrega ao serviço'
New-Item -ItemType Directory -Force $origem | Out-Null
1..20 | ForEach-Object { Set-Content (Join-Path $origem "arquivo-$_.txt") "conteúdo $_" }
Confere ((Invoke-Panda $cli @('catalog', 'init')).Codigo -eq 0) 'catálogo criado'
$r = Invoke-Panda $cli @('--senha-stdin', 'repo', 'init', '--kdf-minimo', '--lembrar', $repo) "$senha`n$senha`n"
Exige ($r.Codigo -eq 0) "repositório cifrado criado $($r.Erro)"
$r = Invoke-Panda $cli @('snapshot', 'create', $repo, '--dir', $origem)
Confere ($r.Codigo -eq 0) "backup local $($r.Erro)"
$r = Invoke-Panda $cli @('agente', 'adotar')
Exige ($r.Codigo -eq 0) "backups entregues ao serviço $($r.Tudo)"
Add-Content (Join-Path $origem 'arquivo-1.txt') 'mudou'
$r = Invoke-Panda $cli @('snapshot', 'create', $repo, '--dir', $origem)
Confere ($r.Codigo -eq 0) "backup pelo serviço $($r.Erro)"
Confere ((Snapshots).Count -eq 2) "2 snapshots ($((Snapshots).Count))"

Write-Host '== 3. Desinstalar com os backups entregues ao serviço'
$codigo = Invoke-Desinstalador
Confere ($codigo -ne 0) "desinstalação recusada ($codigo)"
Confere (Test-Path $cli) 'nada removido (CLI)'
Confere (Test-Path (Join-Path $pasta 'panda-backup.exe')) 'nada removido (app)'
Confere ((Servico).State -eq 'Running') 'serviço continua rodando'
Confere ($null -ne (Get-ItemProperty $chave -ErrorAction SilentlyContinue)) 'continua registrado no Windows'

Write-Host '== 4. Atualização por cima (modo passivo: passa pela conferência de versão ao abrir)'
$codigo = Invoke-Instalador $Novo @() '/P'
Exige ($codigo -eq 0) "instalador novo terminou bem ($codigo)"
$vB = Versao $cli
Confere ($vB -ne $vA) "CLI na versão nova ($vA -> $vB)"
Confere ((VersaoRegistrada) -eq $vB) "versão registrada no Windows ($(VersaoRegistrada))"
Confere ((Versao (Join-Path $pastaServico 'pandabackup-cli.exe')) -eq $vB) 'o serviço foi atualizado'
Confere ((Servico).State -eq 'Running') 'serviço rodando depois da atualização'
Confere (@(Get-ChildItem $pastaServico -Filter '*.anterior*').Count -eq 0) 'sem sobras da versão anterior'
$r = Invoke-Panda $cli @('agente', 'status')
Confere ($r.Saida -match 'rodando') "entrega ao serviço mantida ($($r.Saida.Trim()))"
Confere ((Snapshots).Count -eq 2) 'snapshots mantidos'
Add-Content (Join-Path $origem 'arquivo-2.txt') 'mudou de novo'
$antes = @((Snapshots).id)
$r = Invoke-Panda $cli @('snapshot', 'create', $repo, '--dir', $origem)
Confere ($r.Codigo -eq 0) "backup pelo serviço atualizado $($r.Erro)"
$ultimo = @((Snapshots) | Where-Object { $antes -notcontains $_.id })[0].id
Confere ($null -ne $ultimo) 'snapshot novo listado'
$r = Invoke-Panda $cli @('repo', 'verify', $repo, '--full')
Confere ($r.Codigo -eq 0) "verificação completa $($r.Erro)"

Write-Host '== 4b. "Desinstalar antes de instalar" da atualização com interface'
# A página de reinstalação do instalador com interface roda o desinstalador
# da versão instalada; PANDA_BACKUP_ATUALIZANDO (definida ao abrir) diz a
# ele que é uma atualização: o serviço e a entrega ficam.
$env:PANDA_BACKUP_ATUALIZANDO = '1'
$codigo = Invoke-Desinstalador
Remove-Item Env:\PANDA_BACKUP_ATUALIZANDO
Confere ($codigo -eq 0) "desinstalador da atualização terminou bem ($codigo)"
Confere (-not (Test-Path $cli)) 'arquivos do programa removidos para a cópia nova'
Confere ((Servico).State -eq 'Running') 'serviço continua rodando'
Remove-Item (Join-Path $pasta 'uninstall.exe') -ErrorAction SilentlyContinue
$codigo = Invoke-Instalador $Novo
Confere ($codigo -eq 0) "instalação depois dele terminou bem ($codigo)"
$r = Invoke-Panda $cli @('agente', 'status')
Confere ($r.Saida -match 'rodando') 'entrega ao serviço mantida'
Confere ((Snapshots).Count -eq 3) 'snapshots mantidos'

Write-Host '== 5. Versão anterior por cima da nova'
$codigo = Invoke-Instalador $Antigo
Confere ($codigo -ne 0) "recusada ($codigo)"
Confere ((Versao $cli) -eq $vB) 'CLI continua na versão nova'
Confere ((VersaoRegistrada) -eq $vB) 'registro continua na versão nova'
Confere ((Versao (Join-Path $pastaServico 'pandabackup-cli.exe')) -eq $vB) 'serviço continua na versão nova'
Confere ((Servico).State -eq 'Running') 'serviço continua rodando'

Write-Host '== 6. Desinstalação (depois de devolver os backups)'
$r = Invoke-Panda $cli @('agente', 'devolver')
Exige ($r.Codigo -eq 0) "backups devolvidos ao usuário $($r.Tudo)"
# Uma cópia da CLI fora da pasta do programa, para conferir depois.
$fora = Join-Path $base 'cli-fora.exe'
Copy-Item $cli $fora
$codigo = Invoke-Desinstalador
Confere ($codigo -eq 0) "desinstalação terminou bem ($codigo)"
Confere ($null -eq (Servico)) 'serviço removido'
foreach ($f in 'panda-backup.exe', 'pandabackup-cli.exe', 'pandabackup-bandeja.exe') {
    Confere (-not (Test-Path (Join-Path $pasta $f))) "removido: $f"
}
Confere (-not (Test-Path (Join-Path $pastaServico 'pandabackup-cli.exe'))) 'executável do serviço removido'
Confere ($null -eq (Get-ItemProperty $chave -ErrorAction SilentlyContinue)) 'saiu de Programas e Recursos'
Confere (-not (Test-Path $atalho)) 'atalho removido'
# O desinstalador rodado no lugar não apaga a si mesmo.
Remove-Item (Join-Path $pasta 'uninstall.exe') -ErrorAction SilentlyContinue
Remove-Item $pasta -ErrorAction SilentlyContinue
Confere (Test-Path (Join-Path $env:LOCALAPPDATA 'PandaBackup')) 'dados do usuário mantidos (catálogo e chaves)'
Confere (Test-Path (Join-Path $env:ProgramData 'PandaBackup')) 'dados do serviço mantidos'
Confere (Test-Path $repo) 'repositório mantido'
$r = Invoke-Panda $fora @('repo', 'verify', $repo, '--full')
Confere ($r.Codigo -eq 0) "repositório íntegro depois de desinstalar $($r.Erro)"

Write-Host '== 7. Rollback: a versão ANTERIOR, sem o serviço (/SEMSERVICO), com os mesmos dados'
# Procedimento de docs\MIGRACAO_E_ROLLBACK.md sem mudança de esquema:
# desinstalar (nada de dados sai) e instalar a versão anterior.
$codigo = Invoke-Instalador $Antigo @('/SEMSERVICO')
Exige ($codigo -eq 0) "versão anterior instalada depois de desinstalar ($codigo)"
Confere ((Versao $cli) -eq $vA) "CLI na versão anterior ($(Versao $cli))"
Confere ($null -eq (Servico)) 'sem serviço, como pedido'
$r = Invoke-Panda $cli @('catalog', 'verify')
Confere ($r.Codigo -eq 0) "a versão anterior abre o catálogo $($r.Erro)"
$r = Invoke-Panda $cli @('catalog', 'sync', $repo)
Confere ($r.Codigo -eq 0) "catálogo sincronizado com o repositório $($r.Erro)"
$lista = Snapshots
Confere ($lista.Count -eq 3) "os 3 snapshots continuam ($($lista.Count))"
$destino = Join-Path $base 'restaurado'
$r = Invoke-Panda $cli @('restore', $repo, $ultimo, '--to', $destino)
Confere ($r.Codigo -eq 0) "restauração depois de reinstalar $($r.Erro)"
Confere ($null -eq (Compare-Object (Arvore $origem) (Arvore $destino))) 'restaurado igual à origem'

Write-Host '== 8. Desinstalação final'
$codigo = Invoke-Desinstalador
Confere ($codigo -eq 0) "desinstalação terminou bem ($codigo)"
Confere (-not (Test-Path $cli)) 'removido'

Resumo
if ($falhas.Count -gt 0) { exit 1 }
Write-Host 'instalador ok'
