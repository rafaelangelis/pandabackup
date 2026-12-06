# Servidor SFTP de TESTE no Windows, para o CI (Fase 9b). Exige
# administrador e mexe no OpenSSH Server da máquina: use só em máquina
# descartável (runner do GitHub). Escuta só em 127.0.0.1:2222, com um
# usuário local próprio (pandateste, senha aleatória, sem ser
# administrador). Exporta as variáveis PANDA_SFTP_TEST_* no GITHUB_ENV
# (ou mostra, fora do Actions).
#
# Uso: powershell -ExecutionPolicy Bypass -File windows-ci.ps1 -Out <pasta>
param([Parameter(Mandatory = $true)][string]$Out)
$ErrorActionPreference = 'Stop'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'precisa de administrador'
}

$ssh = Join-Path $env:WINDIR 'System32\OpenSSH'
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
    Write-Host 'Instalando o OpenSSH Server do Windows...'
    Add-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0' | Out-Null
}
$sshd = Join-Path $ssh 'sshd.exe'
if (-not (Test-Path $sshd)) { throw "sshd.exe não encontrado em $ssh" }

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

# Usuário de teste (comum, sem administrador) com senha aleatória.
$pw = 'Pb9b-' + [guid]::NewGuid().ToString('N') + '-x!'
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
if (Get-LocalUser pandateste -ErrorAction SilentlyContinue) {
    Set-LocalUser pandateste -Password $sec
} else {
    New-LocalUser pandateste -Password $sec -PasswordNeverExpires -AccountNeverExpires | Out-Null
}
[IO.File]::WriteAllText((Join-Path $Out 'senha.txt'), $pw)

# Chave do cliente (ed25519, sem frase). cmd /c: o PowerShell não passa
# argumento vazio para programas de forma igual em todas as versões.
$key = Join-Path $Out 'id_ed25519'
Remove-Item -Force -ErrorAction SilentlyContinue $key, "$key.pub"
cmd /c "`"$ssh\ssh-keygen.exe`" -q -t ed25519 -N `"`" -f `"$key`""
if ($LASTEXITCODE -ne 0) { throw 'ssh-keygen falhou' }

# Primeira partida do serviço: gera as chaves do servidor em
# %ProgramData%\ssh com as permissões que o sshd exige.
Set-Service sshd -StartupType Manual
Start-Service sshd
Stop-Service sshd

$data = Join-Path $env:ProgramData 'ssh'
# Chave autorizada fora do perfil (o perfil do usuário ainda não existe):
# só Administradores e SYSTEM (por SID, independente do idioma).
$auth = Join-Path $data 'panda_authorized_keys'
Copy-Item -Force "$key.pub" $auth
icacls $auth /inheritance:r /grant:r '*S-1-5-32-544:F' '*S-1-5-18:F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'icacls falhou (chave autorizada)' }

@"
Port 2222
ListenAddress 127.0.0.1
HostKey __PROGRAMDATA__/ssh/ssh_host_ed25519_key
AuthorizedKeysFile __PROGRAMDATA__/ssh/panda_authorized_keys
PubkeyAuthentication yes
PasswordAuthentication yes
AllowUsers pandateste
Subsystem sftp sftp-server.exe
"@ | Set-Content -Encoding ascii (Join-Path $data 'sshd_config')
& $sshd -t -f (Join-Path $data 'sshd_config')
if ($LASTEXITCODE -ne 0) { throw 'sshd_config inválido' }

# Pasta dos testes, só para o usuário de teste (e administradores).
$dir = 'C:\panda-sftp-teste'
New-Item -ItemType Directory -Force $dir | Out-Null
icacls $dir /inheritance:r /grant:r '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-18:(OI)(CI)F' 'pandateste:(OI)(CI)F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'icacls falhou (pasta de teste)' }

Start-Service sshd
$ok = $false
for ($i = 0; $i -lt 30 -and -not $ok; $i++) {
    try {
        $c = New-Object Net.Sockets.TcpClient('127.0.0.1', 2222)
        $c.Close()
        $ok = $true
    } catch {
        Start-Sleep -Milliseconds 500
    }
}
if (-not $ok) { throw 'o sshd não abriu a porta 2222' }

$vars = [ordered]@{
    PANDA_SFTP_TEST_HOST          = '127.0.0.1'
    PANDA_SFTP_TEST_PORT          = '2222'
    PANDA_SFTP_TEST_USER          = 'pandateste'
    PANDA_SFTP_TEST_KEY           = $key
    PANDA_SFTP_TEST_PASSWORD_FILE = (Join-Path $Out 'senha.txt')
    PANDA_SFTP_TEST_DIR           = '/C:/panda-sftp-teste'
    # Criar link no Windows exige privilégio que o usuário de teste não tem.
    PANDA_SFTP_TEST_SYMLINKS_OPTIONAL = '1'
}
foreach ($k in $vars.Keys) {
    if ($env:GITHUB_ENV) {
        Add-Content -Encoding utf8 $env:GITHUB_ENV "$k=$($vars[$k])"
    } else {
        Write-Host "`$env:$k = '$($vars[$k])'"
    }
}
Write-Host "ok: sshd de teste em 127.0.0.1:2222 ($((Get-Item $sshd).VersionInfo.ProductVersion))"
