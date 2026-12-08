# Teste de aceitação do serviço (fase Agente A, ADR-025).
#
# Instala o serviço de verdade, adota um repositório, confere o que um
# usuário SEM elevação consegue (e o que não consegue) fazer, devolve e
# desinstala. Exige administrador e mexe no Gerenciador de Serviços e nas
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
    foreach ($x in $a) { $psi.ArgumentList.Add($x) }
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
$r = Invoke-Panda @('repo', 'init', (Join-Path $Pasta 'outro')) -Restrito
Confere ($r.Codigo -ne 0 -and $r.Erro -match 'not_allowed') 'repo init pelo serviço é recusado'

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
$logServico = Join-Path $env:ProgramData "$Servico\agente.log"
# Maiúsculas contam: "administrador: true/false" aparece em toda linha de pedido.
Confere (-not (Select-String -Path $logServico -Pattern 'ADMINISTRADOR' -SimpleMatch -CaseSensitive -Quiet)) 'monitor do serviço não se diz administrador'
# O serviço abre cada instância seguinte do pipe; se não pudesse, o nome
# ficaria livre enquanto ele atende e qualquer um criaria um pipe novo.
Confere (-not (Select-String -Path $logServico -Pattern 'pipe: ' -SimpleMatch -CaseSensitive -Quiet)) 'serviço não teve erro ao abrir instâncias do pipe'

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
$r = Invoke-Panda @('agente', 'desinstalar', '--nome', $Servico)
Confere ($r.Codigo -eq 0) "desinstalação $($r.Tudo)"
Confere (-not (Get-Service $Servico -ErrorAction SilentlyContinue)) 'serviço removido'
Confere (Test-Path (Join-Path $env:ProgramData $Servico)) 'dados do serviço preservados'

if ($falhas.Count -gt 0) {
    $log = Join-Path $env:ProgramData "$Servico\agente.log"
    if (Test-Path $log) { Write-Host "=== $log"; Get-Content $log -Tail 80 }
    Write-Host "$($falhas.Count) falha(s)" -ForegroundColor Red
    exit 1
}
Write-Host 'Aceitação do agente: tudo ok'
