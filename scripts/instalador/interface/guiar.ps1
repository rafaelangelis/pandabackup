# Piloto do teste do instalador COM INTERFACE (R130). Roda DENTRO da VM de
# teste, na sessão da área de trabalho (tarefa agendada interativa, criada
# por executar-r130.ps1), nunca no computador de trabalho.
#
# Dirige as janelas do instalador (caixas Win32 do NSIS e do Windows) pelos
# próprios controles delas: lê títulos, textos, botões e opções; aciona o
# botão como o clique de uma pessoa (a mesma mensagem BN_CLICKED); tira uma
# captura da janela e da tela da VM a cada mudança. Cada cenário tem regras: "se
# aparecer tal texto, clique tal botão". Janela inesperada fica registrada
# como FALHA (e é respondida com o botão de saída para o teste não travar).
#
#   guiar.ps1 -Cenario <nome> -Pasta C:\r130
#
# Saída em <Pasta>\saida\<cenario>\: passos.txt (o que apareceu e o que foi
# feito), tela-NN.png, comandos.txt (saída da CLI) e fim.txt (OK/FALHA).
param(
    [Parameter(Mandatory = $true)][string]$Cenario,
    [string]$Pasta = 'C:\r130'
)
$ErrorActionPreference = 'Stop'
# A CLI escreve UTF-8; sem isto o PowerShell lê a saída dela na página
# de código do console e os acentos chegam trocados ao comandos.txt.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class Jan {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, StringBuilder l, uint f, uint t, out IntPtr r);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint f);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public static List<IntPtr> Topo() {
        var l = new List<IntPtr>();
        EnumWindows(delegate (IntPtr h, IntPtr p) { if (IsWindowVisible(h)) l.Add(h); return true; }, IntPtr.Zero);
        return l;
    }
    public static List<IntPtr> Filhos(IntPtr j) {
        var l = new List<IntPtr>();
        EnumChildWindows(j, delegate (IntPtr h, IntPtr p) { l.Add(h); return true; }, IntPtr.Zero);
        return l;
    }
    public static string Classe(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
    // WM_GETTEXT (o GetWindowText não lê controles de outro processo).
    public static string Texto(IntPtr h) {
        IntPtr r;
        SendMessageTimeout(h, 0x000E, IntPtr.Zero, IntPtr.Zero, 2, 3000, out r);
        int n = (int)r;
        if (n <= 0) return "";
        var s = new StringBuilder(n + 2);
        SendMessageTimeout(h, 0x000D, (IntPtr)(n + 1), s, 2, 3000, out r);
        return s.ToString();
    }
    public static int Marcado(IntPtr h) { IntPtr r; SendMessageTimeout(h, 0x00F0, IntPtr.Zero, IntPtr.Zero, 2, 3000, out r); return (int)r; }
    public static uint Pid(IntPtr h) { uint p; GetWindowThreadProcessId(h, out p); return p; }
    // O que o botão faz ao ser clicado: WM_COMMAND(id, BN_CLICKED) para a
    // janela dona. PostMessage: não fica preso se a ação abre outra caixa.
    public static void Clicar(IntPtr b) { PostMessage(GetParent(b), 0x0111, (IntPtr)(GetDlgCtrlID(b) & 0xFFFF), b); }
    public static void Desmarcar(IntPtr b) {
        IntPtr r;
        SendMessageTimeout(b, 0x00F1, IntPtr.Zero, IntPtr.Zero, 2, 3000, out r);
        PostMessage(GetParent(b), 0x0111, (IntPtr)(GetDlgCtrlID(b) & 0xFFFF), b);
    }
}
'@

$saida = Join-Path $Pasta "saida\$Cenario"
if (Test-Path $saida) { Remove-Item $saida -Recurse -Force }
New-Item -ItemType Directory -Force $saida | Out-Null
$passos = Join-Path $saida 'passos.txt'
$script:falhas = New-Object System.Collections.Generic.List[string]
$script:telas = 0
$script:assinaturas = @{}

function Passo([string]$m) {
    $l = "$(Get-Date -Format 'HH:mm:ss') $m"
    Add-Content -Path $passos -Value $l -Encoding UTF8
}
function Falha([string]$m) { if (-not $script:falhas.Contains($m)) { $script:falhas.Add($m); Passo "FALHA: $m" } }

# Captura da tela inteira; com -Janela, também só a janela (PrintWindow
# pega a janela mesmo se outra estiver por cima).
function Tela([string]$motivo, [IntPtr]$Janela = [IntPtr]::Zero) {
    $script:telas++
    $nome = 'tela-{0:D2}.png' -f $script:telas
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size) }
    finally { $g.Dispose() }
    $bmp.Save((Join-Path $saida $nome), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    if ($Janela -ne [IntPtr]::Zero) {
        $r = New-Object Jan+RECT
        if ([Jan]::GetWindowRect($Janela, [ref]$r) -and $r.R -gt $r.L -and $r.B -gt $r.T) {
            $bj = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
            $gj = [System.Drawing.Graphics]::FromImage($bj)
            $hdc = $gj.GetHdc()
            try { [Jan]::PrintWindow($Janela, $hdc, 2) | Out-Null } finally { $gj.ReleaseHdc($hdc); $gj.Dispose() }
            $bj.Save((Join-Path $saida ('janela-{0:D2}.png' -f $script:telas)), [System.Drawing.Imaging.ImageFormat]::Png)
            $bj.Dispose()
        }
    }
    Passo "captura $nome ($motivo)"
}

function NomeProcesso([uint32]$id) { try { (Get-Process -Id $id -ErrorAction Stop).ProcessName } catch { '?' } }

# Caixas de diálogo visíveis (#32770: páginas do NSIS e caixas de mensagem).
function Janelas {
    foreach ($h in [Jan]::Topo()) {
        if ([Jan]::Classe($h) -eq '#32770') {
            [pscustomobject]@{ H = $h; Titulo = [Jan]::Texto($h); Processo = (NomeProcesso ([Jan]::Pid($h))) }
        }
    }
}
function JanelaDoApp {
    Get-Process panda-backup -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } | Select-Object -First 1
}

function Limpo([string]$t) { (($t -replace '&', '') -replace '\s+', ' ').Trim() }

function Descrever($janela) {
    $textos = @(); $botoes = @(); $opcoes = @()
    foreach ($x in [Jan]::Filhos($janela.H)) {
        if (-not [Jan]::IsWindowVisible($x)) { continue }
        $n = Limpo ([Jan]::Texto($x))
        if (-not $n) { continue }
        $cl = [Jan]::Classe($x)
        if ($cl -eq 'Button') {
            $estilo = [Jan]::GetWindowLong($x, -16) -band 0xF
            $ligado = [Jan]::IsWindowEnabled($x)
            if ($estilo -in 2, 3, 5, 6) { $opcoes += "[$(if ([Jan]::Marcado($x) -eq 1) {'x'} else {' '})] $n" }
            elseif ($estilo -in 4, 9) { $opcoes += "($(if ([Jan]::Marcado($x) -eq 1) {'x'} else {' '})) $n" }
            elseif ($estilo -eq 7) { $textos += $n }
            elseif ($ligado) { $botoes += $n } else { $botoes += "($n)" }
        } else { $textos += $n }
    }
    [pscustomobject]@{
        Titulo = $janela.Titulo; Processo = $janela.Processo
        Textos = ($textos | Select-Object -Unique); Botoes = $botoes; Opcoes = $opcoes
        Tudo   = (@($janela.Titulo) + $textos + $opcoes) -join ' | '
    }
}

# Controle visível e habilitado cujo texto casa com $nome. $tipo: 'botao'
# (de apertar) ou 'caixa' (de marcar).
function Achar($janela, [string]$tipo, [string]$nome) {
    foreach ($x in [Jan]::Filhos($janela.H)) {
        if ([Jan]::Classe($x) -ne 'Button' -or -not [Jan]::IsWindowVisible($x) -or -not [Jan]::IsWindowEnabled($x)) { continue }
        $estilo = [Jan]::GetWindowLong($x, -16) -band 0xF
        $ehCaixa = $estilo -in 2, 3, 5, 6
        $ehBotao = $estilo -in 0, 1, 0xB
        if (($tipo -eq 'caixa' -and -not $ehCaixa) -or ($tipo -eq 'botao' -and -not $ehBotao)) { continue }
        if ((Limpo ([Jan]::Texto($x))) -match $nome) { return $x }
    }
    $null
}
function Clicar($janela, [string]$nome) {
    $b = Achar $janela 'botao' $nome
    if (-not $b) { return $false }
    Passo "clica [$(Limpo ([Jan]::Texto($b)))] em '$($janela.Titulo)'"
    [Jan]::Clicar($b)
    Start-Sleep -Milliseconds 1500
    $true
}
function Desmarcar($janela, [string]$nome) {
    $c = Achar $janela 'caixa' $nome
    if ($c -and [Jan]::Marcado($c) -eq 1) {
        [Jan]::Desmarcar($c)
        Start-Sleep -Milliseconds 300
        if ([Jan]::Marcado($c) -eq 0) { Passo "desmarca [$(Limpo ([Jan]::Texto($c)))]" } else { Falha "não consegui desmarcar [$(Limpo ([Jan]::Texto($c)))]" }
    }
}

# Dirige até não sobrar processo nem janela do instalador. $Regras: lista de
# @{ Se = 'regex no título+textos'; Clique = 'regex do botão'; Nota = '...';
#    Falha = $true (o texto não devia aparecer); Desmarque = 'regex' }.
# As regras padrão de avanço vêm por último. Caixa de mensagem sem regra
# por 30 s: FALHA e é fechada pelo botão de saída, para o teste não travar.
function Dirigir([string[]]$processos, [object[]]$Regras, [int]$Segundos = 600) {
    $padrao = @(
        @{ Se = '.'; Clique = '^(Próximo|Instalar|Desinstalar|Concluir|Fechar)\b' }
    )
    $todas = @($Regras) + $padrao
    $fim = (Get-Date).AddSeconds($Segundos)
    $vazio = 0
    $vistas = 0
    $desde = @{}
    while ((Get-Date) -lt $fim) {
        $vivos = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $p = $_.ProcessName; $processos | Where-Object { $p -like $_ } })
        $js = @(Janelas)
        if ($js.Count -eq 0) {
            if ($vivos.Count -eq 0) { $vazio++; if ($vazio -ge 4) { break } }
            Start-Sleep -Milliseconds 700; continue
        }
        $vazio = 0
        # O tempo de "parada" conta só enquanto a mesma janela continua na
        # tela (o NSIS reaproveita janelas entre páginas).
        foreach ($k in @($desde.Keys)) { if (-not ($js | Where-Object { "$($_.H)|" -eq $k.Substring(0, $k.IndexOf('|') + 1) })) { $desde.Remove($k) } }
        foreach ($j in $js) {
            $d = Descrever $j
            $assin = "$($j.H)|$($d.Tudo) || $($d.Botoes -join ',')"
            if (-not $script:assinaturas.ContainsKey($assin)) {
                $script:assinaturas[$assin] = $true
                $vistas++
                Passo "JANELA '$($d.Titulo)' [$($d.Processo)]"
                foreach ($t in $d.Textos) { Passo "   texto: $t" }
                foreach ($o in $d.Opcoes) { Passo "   opção: $o" }
                Passo "   botões: $($d.Botoes -join ' / ')"
                [Jan]::SetForegroundWindow($j.H) | Out-Null
                Start-Sleep -Milliseconds 300
                Tela $d.Titulo $j.H
            }
            $feito = $false
            foreach ($r in $todas) {
                if ($d.Tudo -notmatch $r.Se) { continue }
                if ($r.Falha) { Falha "apareceu: $($r.Nota) — $($d.Tudo)" }
                elseif ($r.Nota -and -not $r.Contado) { Passo "OK: $($r.Nota)"; $r.Contado = $true }
                if ($r.Desmarque) { Desmarcar $j $r.Desmarque }
                if ($r.Clique -and (Clicar $j $r.Clique)) { $feito = $true; break }
            }
            if (-not $desde.ContainsKey($assin)) { $desde[$assin] = Get-Date }
            $assistente = @($d.Botoes | Where-Object { $_ -match 'Próximo|Voltar|Instalar|Desinstalar|Concluir' }).Count -gt 0
            # Só caixa esperando resposta: tem botão habilitado (os
            # desabilitados aparecem entre parênteses).
            $esperando = @($d.Botoes | Where-Object { $_ -notmatch '^\(' }).Count -gt 0
            if (-not $feito -and -not $assistente -and $esperando -and ((Get-Date) - $desde[$assin]).TotalSeconds -gt 30) {
                Falha "janela sem regra: $($d.Tudo) [botões: $($d.Botoes -join ' / ')]"
                Clicar $j '^(OK|Não|No|Cancelar|Cancel|Fechar)$' | Out-Null
                $desde[$assin] = Get-Date
            }
        }
        Start-Sleep -Milliseconds 700
    }
    if ((Get-Date) -ge $fim) { Falha "tempo esgotado ($Segundos s) com janela aberta"; Tela 'tempo esgotado' }
    $vistas
}

# ATENÇÃO: não chamar de "Cli": "cli" é apelido embutido de Clear-Item e
# ganha da função.
function Invoke-PandaCli([string[]]$a, [string]$entrada = '') {
    $exe = 'C:\Program Files\PANDA BACKUP\pandabackup-cli.exe'
    if (-not (Test-Path $exe)) {
        Falha "a CLI não está instalada ($exe)"
        return [pscustomobject]@{ Codigo = -1; Texto = '' }
    }
    $ErrorActionPreference = 'Continue'
    $o = if ($entrada) { $entrada | & $exe @a 2>&1 | Out-String } else { & $exe @a 2>&1 | Out-String }
    $c = $LASTEXITCODE
    Add-Content -Path (Join-Path $saida 'comandos.txt') -Value "> pandabackup-cli $($a -join ' ')`r`n(código $c)`r`n$o" -Encoding UTF8
    [pscustomobject]@{ Codigo = $c; Texto = $o }
}

function AppAbriu {
    for ($i = 0; $i -lt 30; $i++) {
        $p = JanelaDoApp
        if ($p) { return $p }
        Start-Sleep -Seconds 1
    }
    $null
}

$rc3 = Join-Path $Pasta 'setup-rc3.exe'
$rc99 = Join-Path $Pasta 'setup-rc99.exe'
$desinst = 'C:\Program Files\PANDA BACKUP\uninstall.exe'
function Iniciar([string]$exe) {
    if (-not (Test-Path $exe)) { throw "não existe: $exe" }
    Start-Process $exe | Out-Null
}
$sen = "senha-r130-teste`nsenha-r130-teste`n"
$sen1 = "senha-r130-teste`n"
# O desinstalador do NSIS se copia para %TEMP% e roda como Un.exe/Au_.exe.
$nomesInst = @('setup-rc*', 'uninstall', 'Un', 'Un_*', 'Au_*')

try {
    Passo "== cenário $Cenario"
    # A primeira entrada do Windows abre o menu Iniciar por cima de tudo.
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    Start-Sleep -Milliseconds 500
    Tela 'início'
    switch ($Cenario) {
        'uac' {
            # Sem elevação: o Windows tem de pedir administrador (consent.exe).
            # Abre por um cmd: o pedido de elevação prende quem abre até a
            # resposta, e quem fica preso é o cmd, não o piloto.
            Start-Process cmd.exe -ArgumentList '/c', 'start', '""', "`"$rc3`"" -WindowStyle Hidden | Out-Null
            $c = @()
            for ($i = 0; $i -lt 30 -and -not $c.Count; $i++) { Start-Sleep -Seconds 1; $c = @(Get-Process consent -ErrorAction SilentlyContinue) }
            if ($c.Count) { Passo 'OK: o Windows pediu administrador (consent.exe abriu)' } else { Falha 'nenhum pedido de administrador apareceu' }
            Set-Content -Path (Join-Path $saida 'consent.txt') -Value $c.Count -Encoding UTF8
        }
        'instalar' {
            Iniciar $rc3
            Dirigir $nomesInst @(
                @{ Se = 'Instalar também o serviço'; Clique = '^Yes$|^Sim$'; Nota = 'pergunta do serviço apareceu; respondido Sim' }
                @{ Se = 'não ficou pronto'; Falha = $true; Nota = 'serviço não ficou pronto' }
                @{ Se = 'Ã[\u0080-\u00BF]|Â[\u0080-\u00BF ]|\uFFFD'; Falha = $true; Nota = 'caracteres trocados' }
            ) | Out-Null
            $app = AppAbriu
            if ($app) { Start-Sleep -Seconds 5; Passo "OK: o aplicativo abriu ('$($app.MainWindowTitle)')"; Tela 'aplicativo aberto' $app.MainWindowHandle } else { Falha 'o aplicativo não abriu depois de Concluir' }
            Get-Process panda-backup -ErrorAction SilentlyContinue | Stop-Process -Force
        }
        'primeiro-uso' {
            New-Item -ItemType Directory -Force 'C:\Dados', 'C:\Backups' | Out-Null
            1..25 | ForEach-Object { $b = New-Object byte[] (30000 + $_); (New-Object Random $_).NextBytes($b); [IO.File]::WriteAllBytes("C:\Dados\arquivo$_.bin", $b) }
            $r = Invoke-PandaCli @('--senha-stdin', 'repo', 'init', '--kdf-minimo', '--lembrar', 'C:\Backups\repo') $sen
            if ($r.Codigo -ne 0) { Falha 'repo init' }
            $r = Invoke-PandaCli @('--senha-stdin', '--vss', 'nunca', 'snapshot', 'create', 'C:\Backups\repo', '--dir', 'C:\Dados') $sen1
            if ($r.Codigo -ne 0) { Falha 'snapshot create' }
            $r = Invoke-PandaCli @('agente', 'adotar')
            if ($r.Codigo -ne 0) { Falha 'agente adotar' }
            $r = Invoke-PandaCli @('agente', 'status')
            if ($r.Texto -notmatch '(?i)adot|entreg') { Falha 'status não mostra a entrega' }
        }
        'desinstalar-bloqueado' {
            Iniciar $desinst
            Dirigir $nomesInst @(
                @{ Se = 'O PANDA BACKUP foi removido'; Falha = $true; Nota = 'desinstalou mesmo com backups entregues' }
                @{ Se = 'Desinstalação Abortada'; Clique = '^(Fechar|Cancelar)$'; Nota = 'página final: desinstalação abortada, nada removido' }
                @{ Se = '(?i)devolv|cancelad|guarda'; Clique = '^OK$'; Nota = 'aviso de desinstalação cancelada apareceu' }
            ) | Out-Null
        }
        'atualizar' {
            Iniciar $rc99
            Dirigir $nomesInst @(
                @{ Se = '(?i)cancelad|devolv'; Falha = $true; Clique = '^OK$'; Nota = 'janela de desinstalação cancelada numa atualização' }
                @{ Se = 'Já instalado|será atualizada'; Nota = 'página "já instalado" apareceu' }
                @{ Se = '\(x\) Desinstalar antes de instalar'; Nota = 'opção padrão: Desinstalar antes de instalar' }
                @{ Se = '\[x\] (Executar|Run)'; Desmarque = 'Executar|Run' }
            ) | Out-Null
        }
        'anterior' {
            Iniciar $rc3
            Dirigir $nomesInst @(
                @{ Se = 'versão mais nova'; Clique = '^OK$'; Nota = 'recusou a versão anterior por cima' }
                @{ Se = 'Instalar também|Concluir'; Falha = $true; Nota = 'instalador seguiu com versão anterior' }
            ) | Out-Null
        }
        'app-aberto' {
            Iniciar 'C:\Program Files\PANDA BACKUP\panda-backup.exe'
            if (-not (AppAbriu)) { Falha 'o aplicativo não abriu para o teste' }
            Iniciar $rc99
            Dirigir $nomesInst @(
                @{ Se = 'está aberto'; Clique = '^OK$'; Nota = 'instalador avisou que o app está aberto e ofereceu fechar' }
                @{ Se = '\[x\] (Executar|Run)'; Desmarque = 'Executar|Run' }
            ) | Out-Null
            if (Get-Process panda-backup -ErrorAction SilentlyContinue) { Falha 'o aplicativo continuou aberto depois da instalação' } else { Passo 'OK: o aplicativo foi fechado pelo instalador' }
        }
        'devolver-desinstalar' {
            $r = Invoke-PandaCli @('agente', 'devolver')
            if ($r.Codigo -ne 0) { Falha 'agente devolver' }
            Iniciar $desinst
            Dirigir $nomesInst @(
                @{ Se = 'nunca são apagados'; Nota = 'caixa do cache diz que backups/catálogo/chaves/configurações nunca são apagados' }
                @{ Se = 'foi removido.*Nada dos seus dados'; Clique = '^OK$'; Nota = 'janela final diz onde os dados ficaram' }
                @{ Se = '(?i)cancelad'; Falha = $true; Clique = '^OK$'; Nota = 'desinstalação cancelada depois de devolver' }
            ) | Out-Null
        }
        'reinstalar' {
            Iniciar $rc99
            Dirigir $nomesInst @(
                @{ Se = 'Instalar também o serviço'; Clique = '^No$|^Não$'; Nota = 'pergunta do serviço; respondido Não' }
                @{ Se = '\[x\] (Executar|Run)'; Desmarque = 'Executar|Run' }
            ) | Out-Null
            $r = Invoke-PandaCli @('--senha-stdin', '--json', 'snapshot', 'list', 'C:\Backups\repo') $sen1
            $n = try { @($r.Texto | ConvertFrom-Json).Count } catch { 0 }
            if ($n -ge 1) { Passo "OK: o repositório e $n snapshot(s) voltaram" } else { Falha 'snapshots não aparecem depois de reinstalar' }
        }
        'sem-servico' {
            Iniciar $rc3
            Dirigir $nomesInst @(
                @{ Se = 'Instalar também o serviço'; Clique = '^No$|^Não$'; Nota = 'pergunta do serviço; respondido Não' }
            ) | Out-Null
            $app = AppAbriu
            if ($app) { Start-Sleep -Seconds 5; Passo "OK: o aplicativo abriu ('$($app.MainWindowTitle)')"; Tela 'aplicativo aberto' $app.MainWindowHandle } else { Falha 'o aplicativo não abriu' }
            Get-Process panda-backup -ErrorAction SilentlyContinue | Stop-Process -Force
            $r = Invoke-PandaCli @('agente', 'status')
        }
        default { Falha "cenário desconhecido: $Cenario" }
    }
} catch {
    Falha "erro do piloto: $($_.Exception.Message) (linha $($_.InvocationInfo.ScriptLineNumber))"
    try { Tela 'erro' } catch {}
} finally {
    $res = if ($script:falhas.Count) { "FALHA`r`n" + ($script:falhas -join "`r`n") } else { 'OK' }
    Set-Content -Path (Join-Path $saida 'fim.txt') -Value $res -Encoding UTF8
}
