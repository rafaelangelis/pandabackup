# Teste de aceitação do serviço (fases Agente A, B1 e B2, ADR-025/026/027).
#
# Instala o serviço de verdade, adota um repositório, confere o que um
# usuário SEM elevação consegue (e o que não consegue) fazer, as tarefas
# automáticas (envio, conferência, verificação, retenção), a bandeja e o
# `repo init` pelo serviço, a cópia de sombra e a pasta de rede pelo
# serviço (B2), devolve e desinstala. Exige administrador e mexe no Gerenciador de Serviços e nas
# permissões de pastas: roda na CI (runner descartável). Localmente só com
# -Forcar, e o usuário precisa ter aceitado (CLAUDE.md: UAC uma vez).
#
# O "usuário sem elevação" é o mesmo usuário com o token restrito
# (Administradores só para negar, sem privilégios): no executável, pela
# variável PANDA_RESTRINGIR_TOKEN; nas tentativas diretas de gravar/apagar,
# pela classe Restrito abaixo.
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string]$Servico = 'PandaBackupTeste',
    [string]$Pasta = (Join-Path $env:RUNNER_TEMP 'panda-agente'),
    [switch]$Forcar
)
$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true' -and -not $Forcar) {
    throw 'Este teste instala um serviço e troca permissões: rode só na CI ou com -Forcar.'
}
$Exe = (Resolve-Path $Exe).Path
$falhas = New-Object System.Collections.Generic.List[string]
function Confere([bool]$ok, [string]$o_que) {
    if ($ok) { Write-Host "  ok    $o_que" }
    else { Write-Host "  FALHA $o_que" -ForegroundColor Red; $falhas.Add($o_que) }
}

# Para passos de que o resto depende: sem eles, as conferências seguintes
# rodariam sem o serviço e dariam resultados enganosos.
function Exige([bool]$ok, [string]$o_que) {
    Confere $ok $o_que
    if (-not $ok) {
        $log = Join-Path $env:ProgramData "$Servico\agente.log"
        if (Test-Path $log) { Write-Host "=== $log"; Get-Content $log -Tail 80 }
        Write-Host 'Interrompido: passo obrigatório falhou.' -ForegroundColor Red
        exit 1
    }
}

Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
public static class Restrito {
    [StructLayout(LayoutKind.Sequential)] public struct SidAttr { public IntPtr Sid; public uint Attributes; }
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool OpenProcessToken(IntPtr p, uint a, out IntPtr t);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool ConvertStringSidToSid(string s, out IntPtr sid);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool CreateRestrictedToken(IntPtr t, uint flags,
        uint nDisable, SidAttr[] disable, uint nPriv, IntPtr priv, uint nRestrict, IntPtr restrict, out IntPtr nt);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool ImpersonateLoggedOnUser(IntPtr t);
    [DllImport("advapi32.dll")] static extern bool RevertToSelf();
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateNamedPipeW(string n,
        uint mode, uint pmode, uint max, uint outb, uint inb, uint timeout, IntPtr sa);

    // Grava, apaga ou lê `caminho` como o usuário sem elevação. "ok" ou o
    // tipo do erro.
    public static string Tentar(string acao, string caminho) {
        IntPtr t, admins, r;
        if (!OpenProcessToken(GetCurrentProcess(), 0xF01FF, out t)) return "token " + Marshal.GetLastWin32Error();
        ConvertStringSidToSid("S-1-5-32-544", out admins);
        var d = new SidAttr[] { new SidAttr { Sid = admins, Attributes = 0 } };
        if (!CreateRestrictedToken(t, 1, 1, d, 0, IntPtr.Zero, 0, IntPtr.Zero, out r)) return "restrito " + Marshal.GetLastWin32Error();
        if (!ImpersonateLoggedOnUser(r)) return "personificar " + Marshal.GetLastWin32Error();
        try {
            if (acao == "gravar") File.WriteAllText(caminho, "intruso");
            else if (acao == "apagar") File.Delete(caminho);
            else if (acao == "ler") File.ReadAllBytes(caminho);
            else if (acao == "criar-pasta") Directory.CreateDirectory(caminho);
            else if (acao == "pipe") {
                // Outra instância do pipe do serviço (um impostor).
                IntPtr h = CreateNamedPipeW(@"\\.\pipe\" + caminho, 3, 0, 255, 65536, 65536, 0, IntPtr.Zero);
                if (h == new IntPtr(-1)) return "erro " + Marshal.GetLastWin32Error();
                CloseHandle(h);
            }
            return "ok";
        } catch (Exception e) {
            return e.GetType().Name;
        } finally {
            RevertToSelf(); CloseHandle(r); CloseHandle(t);
        }
    }
}
'@

# Roda o executável; -Restrito = sem elevação. Devolve código e saídas.
function Invoke-Panda([string[]]$a, [string]$entrada = '', [switch]$Restrito) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    if ($null -ne $psi.ArgumentList) { foreach ($x in $a) { $psi.ArgumentList.Add($x) } }
    else {
        # Windows PowerShell 5.1: monta a linha com as regras do Windows.
        $psi.Arguments = ($a | ForEach-Object {
                if ($_ -notmatch '[\s"]' -and $_ -ne '') { $_ } else { '"' + (($_ -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1') + '"' }
            }) -join ' '
    }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ($Restrito) { $psi.Environment['PANDA_RESTRINGIR_TOKEN'] = '1' }
    $p = [System.Diagnostics.Process]::Start($psi)
    $p.StandardInput.Write($entrada)
    $p.StandardInput.Close()
    $out = $p.StandardOutput.ReadToEndAsync()
    $err = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(300000)) { $p.Kill(); throw "tempo esgotado: $a" }
    [pscustomobject]@{ Codigo = $p.ExitCode; Saida = $out.Result; Erro = $err.Result; Tudo = $out.Result + $err.Result }
}

$senha = 'senha-de-teste-do-agente-123'
$origem = Join-Path $Pasta 'origem'
$repo = Join-Path $Pasta 'repo'
New-Item -ItemType Directory -Force $origem | Out-Null
Set-Content (Join-Path $origem 'a.txt') 'conteudo do usuario'
$soSystem = Join-Path $origem 'so-system.txt'
Set-Content $soSystem 'o usuario nao pode ler'
icacls $soSystem /inheritance:r /grant:r '*S-1-5-18:F' | Out-Null

# USN Journal (parte B, ADR-033): o PANDA só LÊ o journal, nunca o cria.
# Se o disco da pasta de teste não tiver um, o runner descartável cria
# aqui, para a prova de que a conta do serviço lê sem administrador.
$volume = Split-Path -Qualifier $origem
fsutil usn queryjournal $volume *> $null
if ($LASTEXITCODE -ne 0) {
    fsutil usn createjournal m=33554432 a=4194304 $volume | Out-Null
    Write-Host "  (journal criado em $volume só para este teste)"
}

Write-Host '== Preparação (modo local)'
Confere ((Invoke-Panda @('catalog', 'init')).Codigo -eq 0) 'catálogo local criado'
$r = Invoke-Panda @('--senha-stdin', 'repo', 'init', '--kdf-minimo', '--lembrar', $repo) "$senha`n$senha`n"
Confere ($r.Codigo -eq 0) "repositório cifrado criado com chave lembrada $($r.Erro)"
$r = Invoke-Panda @('monitor', 'add', $repo, '--dir', $origem, '--estabilidade', '2s', '--teto', '10s')
Confere ($r.Codigo -eq 0) "pasta monitorada cadastrada $($r.Erro)"

Write-Host '== Instalação e adoção'
$r = Invoke-Panda @('agente', 'instalar', '--nome', $Servico)
Exige ($r.Codigo -eq 0) "serviço instalado $($r.Tudo)"
$conta = (Get-CimInstance Win32_Service -Filter "Name='$Servico'").StartName
Confere ($conta -eq "NT SERVICE\$Servico") "conta virtual própria ($conta)"
$r = Invoke-Panda @('agente', 'adotar', '--nome', $Servico)
Exige ($r.Codigo -eq 0) "adoção $($r.Tudo)"
Confere ($r.Saida -match 'BitLocker') 'adoção recomenda o BitLocker (R139)'
$r = Invoke-Panda @('agente', 'status', '--nome', $Servico)
Exige ($r.Saida -match 'rodando') 'status: rodando'
$r = Invoke-Panda @('agente', 'desinstalar', '--nome', $Servico)
Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.adopted') 'desinstalar com adoção é recusado'

Write-Host '== Usuário sem elevação, pelo serviço'
$r = Invoke-Panda @('repo', 'list') -Restrito
Confere ($r.Codigo -eq 0) "lista repositórios pelo serviço $($r.Erro)"
$r = Invoke-Panda @('snapshot', 'create', $repo, '--dir', $origem) -Restrito
Confere ($r.Codigo -eq 0) "snapshot pelo serviço $($r.Erro)"
$lista = (Invoke-Panda @('--json', 'snapshot', 'list', $repo) -Restrito).Saida | ConvertFrom-Json
$snap = $lista[0].id
$destino = Join-Path $Pasta 'restaurado'
$r = Invoke-Panda @('restore', $repo, $snap, '--to', $destino) -Restrito
Confere ($r.Codigo -eq 0) "restauração na própria pasta $($r.Erro)"
Confere (Test-Path (Join-Path $destino 'a.txt')) 'arquivo do usuário restaurado'
Confere (-not (Test-Path (Join-Path $destino 'so-system.txt'))) 'arquivo que o usuário não lê NÃO foi copiado'
$dono = (Get-Acl (Join-Path $destino 'a.txt')).Owner
Confere ($dono -eq [System.Security.Principal.WindowsIdentity]::GetCurrent().Name) "restaurado pertence ao usuário ($dono)"
$proibido = Join-Path $env:windir "panda-agente-teste-$PID"
$r = Invoke-Panda @('restore', $repo, $snap, '--to', $proibido) -Restrito
Confere ($r.Codigo -ne 0 -and -not (Test-Path $proibido)) 'restaurar em C:\Windows é negado'
foreach ($c in @(
        @('repo', 'gc', $repo),
        @('seguranca', 'resolver', 'qualquer', '--fui-eu'),
        @('monitor', 'pausar', $origem),
        @('destino', 'remover', 'qualquer'))) {
    $r = Invoke-Panda $c -Restrito
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.needs_admin') "recusado sem elevação: $($c[0..1] -join ' ')"
}
$outro = Join-Path $Pasta 'outro'
$r = Invoke-Panda @('--senha-stdin', 'repo', 'init', '--kdf-minimo', $outro) "$senha`n$senha`n" -Restrito
Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.needs_admin' -and -not (Test-Path $outro)) 'repo init pelo serviço sem elevação é recusado (e nada é criado)'

Write-Host '== Usuário sem elevação, direto no repositório'
$arquivoRepo = (Get-ChildItem $repo -Recurse -File | Select-Object -First 1).FullName
Confere ([Restrito]::Tentar('gravar', (Join-Path $repo 'intruso.txt')) -ne 'ok') 'gravar no repositório é negado'
Confere ([Restrito]::Tentar('apagar', $arquivoRepo) -ne 'ok') 'apagar no repositório é negado'
Confere ([Restrito]::Tentar('ler', $arquivoRepo) -ne 'ok') 'ler o repositório é negado'
Confere (Test-Path $arquivoRepo) 'arquivo do repositório continua lá'
$r = Invoke-Panda @('--local', 'repo', 'verify', $repo) -Restrito
Confere ($r.Codigo -ne 0) 'modo local sem elevação não abre o repositório'

Write-Host '== Monitor dentro do serviço'
$antes = ((Invoke-Panda @('--json', 'snapshot', 'list', $repo)).Saida | ConvertFrom-Json).Count
Set-Content (Join-Path $origem 'b.txt') 'novo arquivo'
$depois = $antes
for ($i = 0; $i -lt 60 -and $depois -le $antes; $i++) {
    Start-Sleep -Seconds 2
    $depois = ((Invoke-Panda @('--json', 'snapshot', 'list', $repo)).Saida | ConvertFrom-Json).Count
}
Confere ($depois -gt $antes) "o monitor do serviço gravou um snapshot ($antes -> $depois)"
# O ciclo seguinte ao primeiro (que confere a pasta inteira) usa o USN
# Journal, lido pela conta virtual do serviço, sem administrador.
$jornal = $null
for ($i = 0; $i -lt 30; $i++) {
    $st = (Invoke-Panda @('--json', 'monitor', 'status')).Saida | ConvertFrom-Json
    $jornal = @($st | Where-Object { $_.folder.sourcePath -eq $origem })[0].journal
    if ($jornal -and $jornal.lastByJournal) { break }
    Set-Content (Join-Path $origem 'c.txt') "mais um $i"
    Start-Sleep -Seconds 2
}
Confere ($jornal -and $jornal.lastByJournal) "ciclo do serviço pelo USN Journal ($($jornal | ConvertTo-Json -Compress))"
$logServico = Join-Path $env:ProgramData "$Servico\agente.log"
# Maiúsculas contam: "administrador: true/false" aparece em toda linha de pedido.
Confere (-not (Select-String -Path $logServico -Pattern 'ADMINISTRADOR' -SimpleMatch -CaseSensitive -Quiet)) 'monitor do serviço não se diz administrador'
# O serviço abre cada instância seguinte do pipe; se não pudesse, o nome
# ficaria livre enquanto ele atende e qualquer um criaria um pipe novo.
Confere (-not (Select-String -Path $logServico -Pattern 'pipe: ' -SimpleMatch -CaseSensitive -Quiet)) 'serviço não teve erro ao abrir instâncias do pipe'

Write-Host '== Tarefas automáticas (Agente B)'
# Uma rodada de tarefas por minuto no serviço: as esperas vão até 4 min.
function Estado([string]$tarefa, [string]$r = $repo) {
    $j = (Invoke-Panda @('--json', 'agenda', 'mostrar', '--repo', $r) -Restrito).Saida | ConvertFrom-Json
    @($j.estados | Where-Object { $_.task -eq $tarefa })[0]
}
# Roda um comando como SYSTEM (tarefa agendada temporária) e espera o fim.
# Só para conferir o que fica em pastas que nem o administrador lê.
function Invoke-ComoSistema([string]$comando, [int]$segundos = 90) {
    $nome = "PandaAceitacaoSistema"
    $arq = Join-Path $Pasta 'como-sistema.ps1'
    $fim = Join-Path $Pasta 'como-sistema.fim'
    Remove-Item $fim -ErrorAction SilentlyContinue
    Set-Content -Path $arq -Encoding UTF8 -Value "try { $comando } finally { Set-Content -Path '$fim' -Value ok }"
    $acao = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$arq`""
    Register-ScheduledTask -TaskName $nome -Action $acao -User 'SYSTEM' -RunLevel Highest -Force | Out-Null
    try {
        Start-ScheduledTask -TaskName $nome
        $limite = (Get-Date).AddSeconds($segundos)
        while (-not (Test-Path $fim) -and (Get-Date) -lt $limite) { Start-Sleep -Milliseconds 500 }
        return [bool](Test-Path $fim)
    } finally {
        Unregister-ScheduledTask -TaskName $nome -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item $arq, $fim -ErrorAction SilentlyContinue
    }
}
function Espera([scriptblock]$cond, [int]$segundos = 240) {
    $fim = (Get-Date).AddSeconds($segundos)
    while ((Get-Date) -lt $fim) {
        if (& $cond) { return $true }
        Start-Sleep -Seconds 5
    }
    return [bool](& $cond)
}
$copia = Join-Path $Pasta 'copia'
$r = Invoke-Panda @('destino', 'adicionar', $repo, '--pasta', $copia) -Restrito
Exige ($r.Codigo -eq 0) "destino em pasta cadastrado pelo serviço $($r.Tudo)"
foreach ($t in @('envio', 'conferencia', 'verificacao')) {
    $r = Invoke-Panda @('agenda', 'definir', $repo, $t, '--a-cada', '1m') -Restrito
    Confere ($r.Codigo -eq 0) "usuário deixa '$t' mais frequente $($r.Erro)"
}
foreach ($c in @(
        @('agenda', 'desligar', $repo, 'envio'),
        @('agenda', 'definir', $repo, 'verificacao', '--a-cada', '30d'),
        @('agenda', 'definir', $repo, 'retencao', '--a-cada', '1m'),
        @('agenda', 'executar-agora', $repo, 'retencao'))) {
    $r = Invoke-Panda $c -Restrito
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.needs_admin') "recusado sem elevação: $($c[0..1] + $c[3] -join ' ')"
}
Confere (Espera { $e = Estado 'send'; $e -and $e.lastOutcome -eq 'ok' }) "envio automático depois do snapshot do monitor ($((Estado 'send') | ConvertTo-Json -Compress))"
Confere ((Test-Path $copia) -and @(Get-ChildItem $copia -Recurse -File).Count -gt 0) 'a cópia em pasta recebeu os arquivos'
Confere (Espera { $e = Estado 'copyCheck'; $e -and $e.lastOutcome -eq 'ok' }) "conferência agendada da cópia ($((Estado 'copyCheck') | ConvertTo-Json -Compress))"
Confere (Espera { $e = Estado 'repoCheck'; $e -and $e.lastOutcome -eq 'ok' }) "verificação agendada do repositório ($((Estado 'repoCheck') | ConvertTo-Json -Compress))"
$aud = (Invoke-Panda @('--json', 'auditoria', 'listar', '--limite', '1000') -Restrito).Saida
Confere ($aud -match 'task\.send' -and $aud -match 'task\.copy_check' -and $aud -match 'task\.repo_check') 'tarefas automáticas na auditoria'
Confere ($aud -match 'schedule\.set') 'mudança de agenda na auditoria'

# Retenção: só o administrador liga; a primeira rodada é só prévia.
$r = Invoke-Panda @('--senha-stdin', 'repo', 'retencao', 'definir', $repo, '--manter-ultimos', '1', '--periodo-seguranca', '1') "$senha`n"
Confere ($r.Codigo -eq 0) "regras de retenção (administrador) $($r.Tudo)"
$r = Invoke-Panda @('agenda', 'definir', $repo, 'retencao', '--a-cada', '1m')
Confere ($r.Codigo -eq 0) "administrador liga a retenção $($r.Tudo)"
Confere (Espera { $e = Estado 'retention'; $e -and $e.lastOutcome -eq 'preview' }) "primeira retenção automática é só prévia ($((Estado 'retention') | ConvertTo-Json -Compress))"
Confere ((Invoke-Panda @('--json', 'auditoria', 'listar', '--limite', '1000') -Restrito).Saida -match 'repository\.gc_simulated') 'prévia da retenção na auditoria'
Confere (Espera { $e = Estado 'retention'; $e -and $e.lastOutcome -eq 'ok' }) "segunda retenção automática aplica ($((Estado 'retention') | ConvertTo-Json -Compress))"
$r = Invoke-Panda @('seguranca', 'congelar', $repo) -Restrito
Confere ($r.Codigo -eq 0) "usuário congela as exclusões $($r.Erro)"
$r = Invoke-Panda @('--json', 'agenda', 'executar-agora', $repo, 'retencao')
Confere ($r.Tudo -match 'security\.frozen') "congelado: a retenção espera $($r.Tudo)"

# Rodada perdida: com o serviço parado além do intervalo, ela roda ao voltar.
$antes = (Estado 'repoCheck').lastDoneAt
Stop-Service $Servico
Start-Sleep -Seconds 90
Start-Service $Servico
Confere (Espera { $e = Estado 'repoCheck'; $e -and $e.lastDoneAt -ne $antes } 180) "verificação perdida roda depois que o serviço volta ($antes -> $((Estado 'repoCheck').lastDoneAt))"

Write-Host '== Bandeja e resumo'
$r = Invoke-Panda @('--json', 'agente', 'resumo') -Restrito
$resumo = $null
try { $resumo = $r.Saida | ConvertFrom-Json } catch { }
Confere ($r.Codigo -eq 0 -and $resumo -and $resumo.nivel) "resumo do serviço para o dono $($r.Erro)"
Confere (-not ($r.Saida -match [regex]::Escape($Pasta))) 'o resumo não traz caminhos'
$bandeja = Join-Path $env:ProgramFiles "$Servico\pandabackup-bandeja.exe"
Confere (Test-Path $bandeja) 'bandeja instalada ao lado do executável do serviço'
$run = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue)."PandaBackup-bandeja-$Servico"
Confere ($run -and $run -match [regex]::Escape($bandeja)) "bandeja abre no login ($run)"
if (Test-Path $bandeja) {
    $vistos = Join-Path $env:LOCALAPPDATA 'PandaBackup\bandeja.json'
    Remove-Item $vistos -ErrorAction SilentlyContinue
    $b1 = Start-Process $bandeja -ArgumentList @('--servico', $Servico) -PassThru
    Start-Sleep -Seconds 10
    Confere (-not $b1.HasExited) 'bandeja do dono continua aberta'
    Confere (Test-Path $vistos) 'bandeja consultou o serviço e guardou os avisos vistos'
    $b2 = Start-Process $bandeja -ArgumentList @('--servico', $Servico) -PassThru
    Confere ($b2.WaitForExit(10000)) 'segunda bandeja na mesma sessão fecha sozinha'
    if (-not $b1.HasExited) { Stop-Process -Id $b1.Id -Force }
}

Write-Host '== repo init pelo serviço (administrador)'
$novo = Join-Path $Pasta 'novo'
$r = Invoke-Panda @('--senha-stdin', 'repo', 'init', '--kdf-minimo', $novo) "$senha`n$senha`n"
Confere ($r.Codigo -eq 0) "administrador cria repositório pelo serviço $($r.Erro)"
Confere ((Invoke-Panda @('repo', 'list') -Restrito).Saida -match [regex]::Escape($novo)) 'repositório novo é do serviço'
Confere ([Restrito]::Tentar('gravar', (Join-Path $novo 'intruso.txt')) -ne 'ok') 'usuário sem elevação não grava no repositório novo'
# Sem --lembrar no init: o snapshot pede a senha (repassada pelo pipe).
$r = Invoke-Panda @('--senha-stdin', 'snapshot', 'create', $novo, '--dir', $origem) "$senha`n" -Restrito
Confere ($r.Codigo -eq 0) "snapshot no repositório novo pelo serviço $($r.Erro)"

Write-Host '== Cópia de sombra pelo serviço (Agente B2)'
$travado = Join-Path $origem 'em-uso.txt'
Set-Content $travado 'conteudo em uso' -Encoding ascii
$trava = [System.IO.File]::Open($travado, 'Open', 'ReadWrite', 'None')
try {
    $r = Invoke-Panda @('agente', 'vss', 'estado', '--nome', $Servico)
    Confere ($r.Codigo -eq 0 -and $r.Saida -match 'desligada') "VSS desligado por padrão $($r.Tudo)"
    $r = Invoke-Panda @('--json', '--vss', 'sempre', 'snapshot', 'create', $repo, '--dir', $origem) -Restrito
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'vss.not_allowed') "desligado: --vss sempre recusa com o motivo $($r.Tudo)"
    $r = Invoke-Panda @('--json', 'snapshot', 'create', $repo, '--dir', $origem) -Restrito
    Confere ($r.Codigo -eq 0 -and $r.Saida -match 'vss.not_allowed') "desligado: auto segue sem cópia de sombra e diz por quê $($r.Erro)"
    $r = Invoke-Panda @('agente', 'vss', 'ligar', '--nome', $Servico) -Restrito
    Confere ($r.Codigo -ne 0) 'ligar o VSS sem elevação é recusado'
    $r = Invoke-Panda @('agente', 'vss', 'ligar', '--nome', $Servico)
    Exige ($r.Codigo -eq 0 -and $r.Saida -match 'LIGADA') "administrador liga o VSS $($r.Tudo)"
    $membros = (Get-LocalGroupMember -SID 'S-1-5-32-551' -ErrorAction SilentlyContinue).Name
    Confere ($membros -contains "NT SERVICE\$Servico") "conta do serviço no grupo Operadores de Backup ($membros)"
    Exige ((Invoke-Panda @('agente', 'status', '--nome', $Servico)).Saida -match 'rodando') 'serviço reiniciado e rodando'
    $r = Invoke-Panda @('--json', '--vss', 'sempre', 'snapshot', 'create', $repo, '--dir', $origem) -Restrito
    Confere ($r.Codigo -eq 0) "ligado: snapshot com cópia de sombra pelo serviço $($r.Erro)"
    $snapVss = ($r.Saida | ConvertFrom-Json).snapshotId
    $vssDestino = Join-Path $Pasta 'restaurado-vss'
    $r = Invoke-Panda @('restore', $repo, $snapVss, '--to', $vssDestino) -Restrito
    Confere ($r.Codigo -eq 0) "restauração do snapshot com VSS $($r.Erro)"
    $lido = Get-Content (Join-Path $vssDestino 'em-uso.txt') -ErrorAction SilentlyContinue
    Confere ($lido -eq 'conteudo em uso') "arquivo em uso (aberto sem compartilhamento) foi lido pela cópia de sombra ($lido)"
    Confere (-not (Test-Path (Join-Path $vssDestino 'so-system.txt'))) 'com VSS, o que o usuário não lê continua de fora'
    $privs = (& sc.exe qprivs $Servico) -join ' '
    Confere ($privs -notmatch 'SeRestorePrivilege') 'o serviço continua sem o privilégio de restaurar'
    $r = Invoke-Panda @('agente', 'vss', 'desligar', '--nome', $Servico)
    Confere ($r.Codigo -eq 0 -and $r.Saida -match 'DESLIGADA') "administrador desliga o VSS $($r.Tudo)"
    $membros = (Get-LocalGroupMember -SID 'S-1-5-32-551' -ErrorAction SilentlyContinue).Name
    Confere ($membros -notcontains "NT SERVICE\$Servico") 'conta do serviço saiu do grupo'
    Exige ((Invoke-Panda @('agente', 'status', '--nome', $Servico)).Saida -match 'rodando') 'serviço rodando depois de desligar o VSS'
} finally {
    $trava.Close()
}

Write-Host '== Pasta de rede pelo serviço (Agente B2, R98)'
$share = Join-Path $Pasta 'compartilhada'
New-Item -ItemType Directory -Force $share | Out-Null
$redeUsuario = 'pandab2rede'
$redeSenha = -join ((48..57) + (65..90) + (97..122) | Get-Random -Count 20 | ForEach-Object { [char]$_ }) + '!a1'
New-LocalUser -Name $redeUsuario -Password (ConvertTo-SecureString $redeSenha -AsPlainText -Force) -PasswordNeverExpires | Out-Null
icacls $share /grant "${redeUsuario}:(OI)(CI)M" | Out-Null
New-SmbShare -Name 'pandab2rede' -Path $share -FullAccess "$env:COMPUTERNAME\$redeUsuario" | Out-Null
try {
    $unc = '\\localhost\pandab2rede\copia'
    $r = Invoke-Panda @('destino', 'adicionar', $repo, '--pasta', $unc) -Restrito
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.network_folder') "pasta de rede sem usuário é recusada pelo serviço $($r.Erro)"
    $r = Invoke-Panda @('--senha-stdin', 'destino', 'adicionar', $repo, '--pasta', $unc, '--usuario-rede', "$env:COMPUTERNAME\$redeUsuario") "$redeSenha`n" -Restrito
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'agent.needs_admin') 'cadastrar usuário da rede sem elevação é recusado'
    $r = Invoke-Panda @('--senha-stdin', 'destino', 'adicionar', $repo, '--pasta', $unc, '--usuario-rede', "$env:COMPUTERNAME\$redeUsuario") "senha-errada`n"
    Confere ($r.Codigo -ne 0 -and $r.Erro -match 'destination.network_login') "senha errada da pasta de rede é recusada no cadastro $($r.Erro)"
    Confere ($r.Tudo -notmatch 'senha-errada') 'a senha não aparece na mensagem'
    $r = Invoke-Panda @('--json', '--senha-stdin', 'destino', 'adicionar', $repo, '--pasta', $unc, '--usuario-rede', "$env:COMPUTERNAME\$redeUsuario") "$redeSenha`n"
    Exige ($r.Codigo -eq 0) "administrador cadastra a pasta de rede com usuário $($r.Tudo)"
    $redeId = ($r.Saida | ConvertFrom-Json).id
    $r = Invoke-Panda @('destino', 'enviar', $redeId) -Restrito
    Confere ($r.Codigo -eq 0) "envio para a pasta de rede pelo serviço $($r.Tudo)"
    Confere ((Get-ChildItem (Join-Path $share 'copia') -Recurse -File).Count -gt 0) 'arquivos chegaram na pasta compartilhada'
    $r = Invoke-Panda @('destino', 'verificar', $redeId) -Restrito
    Confere ($r.Codigo -eq 0) "conferência da cópia na pasta de rede $($r.Tudo)"
    # As chaves do serviço ficam numa pasta só do serviço e do SYSTEM: nem o
    # administrador lista. Quem confere o arquivo é uma tarefa como SYSTEM,
    # que copia o arquivo (cifrado) para a pasta do teste.
    $base = Join-Path $env:ProgramData "$Servico"
    $visto = @(Get-ChildItem $base -Recurse -Filter "destino-$redeId.segredo" -ErrorAction SilentlyContinue)
    Confere ($visto.Count -eq 0) 'administrador não lê as chaves do serviço'
    $copiaSegredo = Join-Path $Pasta 'segredo-copiado.bin'
    Remove-Item $copiaSegredo -ErrorAction SilentlyContinue
    $ok = Invoke-ComoSistema "`$s = Get-ChildItem '$base' -Recurse -Filter 'destino-$redeId.segredo' | Select-Object -First 1; if (`$s) { Copy-Item -LiteralPath `$s.FullName -Destination '$copiaSegredo' }"
    Confere $ok 'tarefa como SYSTEM rodou'
    Confere (Test-Path $copiaSegredo) 'usuário da rede guardado na pasta do serviço'
    if (Test-Path $copiaSegredo) {
        $bytes = [System.IO.File]::ReadAllBytes($copiaSegredo)
        $comoTexto = [System.Text.Encoding]::UTF8.GetString($bytes) + [System.Text.Encoding]::Unicode.GetString($bytes)
        Confere ($comoTexto -notmatch [regex]::Escape($redeSenha)) 'a senha não fica em texto puro'
        Remove-Item $copiaSegredo -ErrorAction SilentlyContinue
    }
    $log = Get-Content (Join-Path $env:ProgramData "$Servico\agente.log") -Raw -ErrorAction SilentlyContinue
    Confere ($log -notmatch [regex]::Escape($redeSenha)) 'a senha não aparece no log do serviço'
    $r = Invoke-Panda @('--json', 'destino', 'remover', $redeId)
    Confere ($r.Codigo -eq 0) "destino de rede removido $($r.Tudo)"
} finally {
    Remove-SmbShare -Name 'pandab2rede' -Force -ErrorAction SilentlyContinue
    Remove-LocalUser -Name $redeUsuario -ErrorAction SilentlyContinue
}

Write-Host '== Pipe: impostor e lixo'
foreach ($lixo in @([byte[]](0xff, 0xff, 0xff, 0x7f), [byte[]](5, 0, 0, 0, 0x7b, 0x6c, 0x69, 0x78, 0x6f))) {
    $c = New-Object System.IO.Pipes.NamedPipeClientStream('.', $Servico, [System.IO.Pipes.PipeDirection]::InOut)
    $c.Connect(5000); $c.Write($lixo, 0, $lixo.Length); $c.Flush(); Start-Sleep -Milliseconds 300; $c.Dispose()
}
$r = Invoke-Panda @('repo', 'list') -Restrito
Confere ($r.Codigo -eq 0) 'serviço segue atendendo depois de quadros inválidos'
Confere ([Restrito]::Tentar('pipe', $Servico) -ne 'ok') 'usuário sem elevação não cria outra instância do pipe do serviço'

Write-Host '== Devolução e desinstalação'
$r = Invoke-Panda @('agente', 'devolver', '--nome', $Servico)
Confere ($r.Codigo -eq 0) "devolução $($r.Tudo)"
Confere ([Restrito]::Tentar('ler', $arquivoRepo) -eq 'ok') 'o usuário volta a ler o repositório'
$r = Invoke-Panda @('--json', 'catalog', 'sync', $repo) -Restrito
Confere ($r.Codigo -eq 0) "catalog sync traz os snapshots do serviço $($r.Erro)"
$r = Invoke-Panda @('repo', 'verify', $repo) -Restrito
Confere ($r.Codigo -eq 0) "repositório íntegro depois de tudo $($r.Tudo)"
$r = Invoke-Panda @('agente', 'vss', 'ligar', '--nome', $Servico)
Confere ($r.Codigo -eq 0) "VSS ligado antes de desinstalar $($r.Tudo)"
$r = Invoke-Panda @('agente', 'desinstalar', '--nome', $Servico)
Confere ($r.Codigo -eq 0) "desinstalação $($r.Tudo)"
$membros = @(Get-LocalGroupMember -SID 'S-1-5-32-551' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name; $_.SID.Value })
Confere (-not ($membros -match [regex]::Escape($Servico))) "desinstalar tira a conta do grupo Operadores de Backup ($membros)"
Confere (-not (Get-Service $Servico -ErrorAction SilentlyContinue)) 'serviço removido'
Confere (-not (Test-Path (Join-Path $env:ProgramFiles "$Servico\pandabackup-bandeja.exe"))) 'bandeja removida'
$run = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue)."PandaBackup-bandeja-$Servico"
Confere (-not $run) 'bandeja não abre mais no login'
Confere (Test-Path (Join-Path $env:ProgramData $Servico)) 'dados do serviço preservados'

if ($falhas.Count -gt 0) {
    $log = Join-Path $env:ProgramData "$Servico\agente.log"
    if (Test-Path $log) { Write-Host "=== $log"; Get-Content $log -Tail 80 }
    Write-Host "$($falhas.Count) falha(s)" -ForegroundColor Red
    exit 1
}
Write-Host 'Aceitação do agente: tudo ok'
