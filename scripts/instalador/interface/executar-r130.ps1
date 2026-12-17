# Teste do instalador COM INTERFACE (R130) numa VM Hyper-V descartável.
# Roda no computador hospedeiro, em PowerShell de ADMINISTRADOR:
#
#   scripts\instalador\interface\executar-r130.ps1 -Iso F:\panda-r130\win11.iso -Pasta F:\panda-r130 -Confirmo
#
# A ISO precisa ser de avaliação DENTRO do prazo: Windows de avaliação
# vencido desliga sozinho a cada hora e derruba a rodada (visto com a 24H2
# de 2024; a 26H2 pt-BR serviu). Repetir só alguns cenários:
# -Cenarios uac -DoZero (rodada nova a partir do ponto "limpa").
#
# <Pasta> precisa ter setup-rc3.exe (versão testada) e setup-rc99.exe (uma
# versão acima, só para a atualização). Cria a VM com login automático
# (criar-vm-queda.ps1 -LoginAutomatico), guarda um ponto de restauração
# "limpa" e roda os cenários do docs\ROTEIRO_TESTE_MANUAL.md seção A com o
# piloto guiar.ps1 dentro da VM, na área de trabalho dela. Depois de cada
# cenário confere o estado (serviço, versão, arquivos) pelo PowerShell
# Direct. Resultado em <Pasta>\saida\<cenario>\ e <Pasta>\resumo.txt.
# Nada roda no computador hospedeiro além do Hyper-V.
param(
    [Parameter(Mandatory = $true)][string]$Iso,
    [Parameter(Mandatory = $true)][string]$Pasta,
    [string]$VM = 'PandaInstalador',
    [string[]]$Cenarios = @('uac', 'instalar', 'primeiro-uso', 'desinstalar-bloqueado', 'atualizar', 'anterior', 'app-aberto', 'devolver-desinstalar', 'reinstalar', 'sem-servico'),
    # Volta a VM ao ponto "limpa" antes do primeiro cenário (rodada nova).
    [switch]$DoZero,
    [switch]$Confirmo
)
$ErrorActionPreference = 'Stop'
if (-not $Confirmo) { throw "Cria/usa a VM '$VM' em '$Pasta'. Rode de novo com -Confirmo." }
foreach ($f in 'setup-rc3.exe', 'setup-rc99.exe') { if (-not (Test-Path (Join-Path $Pasta $f))) { throw "falta $f em $Pasta" } }
Start-Transcript -Path (Join-Path $Pasta 'executar-r130.log') -Append | Out-Null
function Log([string]$m) { Write-Host "$(Get-Date -Format s) $m" }
try {
    # Cada VM na sua pasta (disco, senha e log de criação juntos).
    $pastaVm = Join-Path $Pasta $VM
    if (-not (Get-VM -Name $VM -ErrorAction SilentlyContinue)) {
        New-Item -ItemType Directory -Force $pastaVm | Out-Null
        & (Join-Path $PSScriptRoot '..\..\robustez\criar-vm-queda.ps1') -Iso $Iso -Pasta $pastaVm -VM $VM -NomeComputador 'PANDAINST' -LoginAutomatico -Confirmo
    }
    $linhas = Get-Content (Join-Path $pastaVm 'vm-senha.txt') -Encoding UTF8
    $senha = ($linhas | Where-Object { $_ -like 'senha: *' }) -replace '^senha: ', ''
    $cred = [pscredential]::new('panda', (ConvertTo-SecureString $senha -AsPlainText -Force))

    function Sessao {
        if ((Get-VM -Name $VM).State -ne 'Running') { Start-VM -Name $VM }
        for ($i = 0; $i -lt 120; $i++) {
            $s = $null
            try { $s = New-PSSession -VMName $VM -Credential $cred -ErrorAction Stop } catch { Start-Sleep -Seconds 5; continue }
            # Espera a área de trabalho da conta de teste (login automático).
            for ($k = 0; $k -lt 60; $k++) {
                if (Invoke-Command -Session $s { [bool](Get-Process explorer -ErrorAction SilentlyContinue) }) {
                    # Depois de voltar a um ponto de restauração o relógio da
                    # VM está horas atrás e salta quando a sincronização do
                    # Hyper-V o acerta; tarefa disparada antes do salto não
                    # roda (0x41303). Espera o relógio acertar.
                    $dif = 0
                    for ($r = 0; $r -lt 60; $r++) {
                        $dif = [int][math]::Abs(((Get-Date).ToUniversalTime() - (Invoke-Command -Session $s { (Get-Date).ToUniversalTime() })).TotalSeconds)
                        if ($dif -lt 30) { break }
                        Start-Sleep -Seconds 5
                    }
                    Log "relógio da VM: diferença de $dif s"
                    Start-Sleep -Seconds 15
                    return $s
                }
                Start-Sleep -Seconds 5
            }
            throw 'a área de trabalho da VM não apareceu (login automático)'
        }
        throw "a VM $VM não respondeu em 10 minutos"
    }

    # Instaladores e piloto vão para a VM a cada rodada e depois de cada volta
    # ao ponto "limpa" (que guarda o C:\r130 de quando foi criado); o SHA-256
    # de dentro da VM tem de ser o de <Pasta>.
    function Copiar($s) {
        Invoke-Command -Session $s { New-Item -ItemType Directory -Force 'C:\r130' | Out-Null }
        foreach ($f in 'setup-rc3.exe', 'setup-rc99.exe') {
            $origem = Join-Path $Pasta $f
            Copy-Item -ToSession $s -Path $origem -Destination "C:\r130\$f" -Force
            $aqui = (Get-FileHash $origem -Algorithm SHA256).Hash
            $la = Invoke-Command -Session $s -ArgumentList $f { param($n) (Get-FileHash "C:\r130\$n" -Algorithm SHA256).Hash }
            if ($la -ne $aqui) { throw "$f na VM ($la) diferente de $origem ($aqui)" }
            Log "$f na VM: SHA-256 $aqui"
        }
        Copy-Item -ToSession $s -Path (Join-Path $PSScriptRoot 'guiar.ps1') -Destination 'C:\r130\guiar.ps1' -Force
    }

    $s = Sessao
    if (-not (Get-VMSnapshot -VMName $VM -Name 'limpa' -ErrorAction SilentlyContinue)) {
        Remove-PSSession $s
        Set-VM -Name $VM -CheckpointType Standard
        Checkpoint-VM -Name $VM -SnapshotName 'limpa'
        Log 'ponto de restauração "limpa" criado (VM sem o PANDA BACKUP)'
        $s = Sessao
    }
    if ($DoZero) {
        Remove-PSSession $s -ErrorAction SilentlyContinue
        Stop-VM -Name $VM -TurnOff -Force
        Restore-VMSnapshot -VMName $VM -Name 'limpa' -Confirm:$false
        Log 'VM voltou ao ponto "limpa" (rodada nova)'
        $s = Sessao
    }
    Copiar $s

    # Dispara a tarefa e confere que ela começou de fato; senão, tenta de novo.
    # Visto em todas as rodadas: logo depois de voltar ao ponto "limpa", mesmo
    # com o relógio já acertado, a 1ª tentativa fica em 0x41303 e a 2ª roda.
    function IniciarTarefa($s, [string]$nome) {
        for ($t = 1; $t -le 4; $t++) {
            Invoke-Command -Session $s -ArgumentList $nome { param($n) Start-ScheduledTask -TaskName $n }
            for ($k = 0; $k -lt 12; $k++) {
                Start-Sleep -Seconds 5
                $i = Invoke-Command -Session $s -ArgumentList $nome {
                    param($n)
                    $x = Get-ScheduledTaskInfo -TaskName $n
                    [pscustomobject]@{ Rodou = ($x.LastRunTime -gt [datetime]'2001-01-01'); Resultado = $x.LastTaskResult; Estado = "$((Get-ScheduledTask -TaskName $n).State)" }
                }
                if ($i.Rodou -or $i.Estado -eq 'Running') {
                    if ($t -gt 1) { Log "tarefa $nome só começou na tentativa $t" }
                    return
                }
            }
            Log "tarefa $nome não começou em 60 s (estado $($i.Estado), resultado $($i.Resultado)); tentando de novo"
        }
        Log "tarefa $nome não começou depois de 4 tentativas"
    }

    function Estado($s) {
        Invoke-Command -Session $s {
            $svc = Get-Service PandaBackup -ErrorAction SilentlyContinue
            $cli = 'C:\Program Files\PANDA BACKUP\pandabackup-cli.exe'
            $chave = Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
                Where-Object { (Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).DisplayName -eq 'PANDA BACKUP' } | Select-Object -First 1
            [ordered]@{
                servico         = if ($svc) { "$($svc.Status)" } else { 'não instalado' }
                versao_cli      = if (Test-Path $cli) { (& $cli --version 2>&1 | Out-String).Trim() } else { 'ausente' }
                versao_registro = if ($chave) { (Get-ItemProperty $chave.PSPath).DisplayVersion } else { 'ausente' }
                atalho_menu     = [bool](Get-ChildItem 'C:\ProgramData\Microsoft\Windows\Start Menu\Programs' -Recurse -Filter 'PANDA BACKUP*.lnk' -ErrorAction SilentlyContinue)
                pasta_programa  = Test-Path 'C:\Program Files\PANDA BACKUP'
                dados_usuario   = Test-Path 'C:\Users\panda\AppData\Local\PandaBackup'
                dados_servico   = Test-Path 'C:\ProgramData\PandaBackup'
                ligada_desde    = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('s')
                repositorio     = Test-Path 'C:\Backups\repo\PANDA-REPOSITORY'
                app_aberto      = [bool](Get-Process panda-backup -ErrorAction SilentlyContinue)
            }
        }
    }

    $resumo = New-Object System.Collections.Generic.List[string]
    foreach ($cen in $Cenarios) {
      try {
        if ($s.State -ne 'Opened') {
            Log 'sessão com a VM caiu; abrindo outra'
            Remove-PSSession $s -ErrorAction SilentlyContinue
            $s = Sessao
        }
        if ($cen -eq 'sem-servico') {
            Remove-PSSession $s -ErrorAction SilentlyContinue
            Stop-VM -Name $VM -TurnOff -Force
            Restore-VMSnapshot -VMName $VM -Name 'limpa' -Confirm:$false
            Log 'VM voltou ao ponto "limpa" para instalar sem o serviço'
            $s = Sessao
            Copiar $s
        }
        Log "== cenário $cen"
        $nivel = if ($cen -eq 'uac') { 'Limited' } else { 'Highest' }
        Invoke-Command -Session $s -ArgumentList $cen, $nivel {
            param($cen, $nivel)
            Remove-Item "C:\r130\saida\$cen", "C:\r130\logs\$cen.log" -Recurse -Force -ErrorAction SilentlyContinue
            New-Item -ItemType Directory -Force 'C:\r130\saida', 'C:\r130\logs' | Out-Null
            # Pelo cmd para guardar tudo o que o PowerShell do piloto disser
            # (inclusive erro antes de ele criar a pasta de saída).
            $acao = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument "/c powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File C:\r130\guiar.ps1 -Cenario $cen > C:\r130\logs\$cen.log 2>&1"
            $quem = New-ScheduledTaskPrincipal -UserId 'panda' -LogonType Interactive -RunLevel $nivel
            Register-ScheduledTask -TaskName "r130-$cen" -Action $acao -Principal $quem -Force | Out-Null
        }
        IniciarTarefa $s "r130-$cen"
        # Logo após voltar ao ponto "limpa" o piloto leva até ~8 min só para começar
        # (compilação do Add-Type, Defender); 20 min vale para todos, uac incluído.
        $fim = (Get-Date).AddMinutes(20)
        $pronto = $false
        while ((Get-Date) -lt $fim -and -not $pronto) {
            try { $pronto = Invoke-Command -Session $s -ArgumentList $cen { param($c) Test-Path "C:\r130\saida\$c\fim.txt" } }
            catch { Log "sessão caiu durante $cen; abrindo outra"; Remove-PSSession $s -ErrorAction SilentlyContinue; $s = Sessao }
            if (-not $pronto) { Start-Sleep -Seconds 5 }
        }
        if ($s.State -ne 'Opened') { Remove-PSSession $s -ErrorAction SilentlyContinue; $s = Sessao }
        if (-not $pronto) {
            $info = Invoke-Command -Session $s -ArgumentList $cen { param($c) Get-ScheduledTaskInfo -TaskName "r130-$c" -ErrorAction SilentlyContinue | Select-Object LastRunTime, LastTaskResult }
            Log "sem fim.txt em $cen; tarefa: última execução $($info.LastRunTime), resultado $($info.LastTaskResult)"
        }
        Invoke-Command -Session $s -ArgumentList $cen {
            param($cen)
            Stop-ScheduledTask -TaskName "r130-$cen" -ErrorAction SilentlyContinue
            Unregister-ScheduledTask -TaskName "r130-$cen" -Confirm:$false -ErrorAction SilentlyContinue
            # Nada do cenário pode sobrar aberto para o próximo.
            $sobra = @(Get-Process consent, setup-rc*, uninstall, Un, Un_*, Au_*, panda-backup -ErrorAction SilentlyContinue)
            $sobra | Stop-Process -Force -ErrorAction SilentlyContinue
            if ($cen -ne 'uac' -and $sobra.Count) {
                Add-Content -Path "C:\r130\saida\$cen\passos.txt" -Value "(orquestrador) fechado à força no fim: $(($sobra.ProcessName | Sort-Object -Unique) -join ', ')" -Encoding UTF8 -ErrorAction SilentlyContinue
            }
        }
        $dest = Join-Path $Pasta "saida\$cen"
        Remove-Item $dest -Recurse -Force -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force (Join-Path $Pasta 'saida') | Out-Null
        try { Copy-Item -FromSession $s -Path "C:\r130\saida\$cen" -Destination (Join-Path $Pasta 'saida') -Recurse -Force } catch { Log "sem saída do cenário $cen" }
        New-Item -ItemType Directory -Force $dest | Out-Null
        try { Copy-Item -FromSession $s -Path "C:\r130\logs\$cen.log" -Destination (Join-Path $dest 'piloto.log') -Force } catch {}
        $e = Estado $s
        $txt = ($e.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join "`r`n"
        if (Test-Path $dest) { Set-Content -Path (Join-Path $dest 'estado.txt') -Value $txt -Encoding UTF8 }
        $r = if (Test-Path (Join-Path $dest 'fim.txt')) { @(Get-Content (Join-Path $dest 'fim.txt') -Encoding UTF8)[0] } else { 'SEM RESULTADO (tempo esgotado)' }
        Log "$cen -> $r"
        Log ($txt -replace "`r`n", '; ')
        $resumo.Add("$cen : $r | $($txt -replace "`r`n", '; ')")
      } catch {
        Log "$cen -> ERRO do orquestrador: $($_.Exception.Message) (linha $($_.InvocationInfo.ScriptLineNumber))"
        $resumo.Add("$cen : ERRO do orquestrador: $($_.Exception.Message)")
      }
    }
    Set-Content -Path (Join-Path $Pasta 'resumo.txt') -Value $resumo -Encoding UTF8
    Remove-PSSession $s -ErrorAction SilentlyContinue
    Stop-VM -Name $VM -Force
    Log '== R130 terminado'
} catch {
    Log "ERRO: $($_.Exception.Message) (linha $($_.InvocationInfo.ScriptLineNumber))"
} finally {
    Stop-Transcript | Out-Null
}
