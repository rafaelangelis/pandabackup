# Servidor SFTP de teste no WSL (Ubuntu), só em 127.0.0.1:2222.
#   powershell -File scripts\sftp-teste\wsl.ps1 preparar   # cria usuário, chaves e configuração
#   powershell -File scripts\sftp-teste\wsl.ps1 rodar      # sshd em primeiro plano (Ctrl+C para parar)
# Depois de "preparar", carregue as variáveis com:
#   . "$env:TEMP\panda-sftp-teste\env.ps1"
param([string]$Acao = "preparar", [string]$Distro = "Ubuntu-24.04")
$ErrorActionPreference = "Stop"
$dir = Join-Path $env:TEMP "panda-sftp-teste"
$key = Join-Path $dir "cliente_ed25519"

function To-Wsl([string]$p) {
    $full = [IO.Path]::GetFullPath($p)
    "/mnt/" + $full.Substring(0, 1).ToLower() + $full.Substring(2).Replace('\', '/')
}

if ($Acao -eq "preparar") {
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    if (-not (Test-Path $key)) {
        & "$env:WINDIR\System32\OpenSSH\ssh-keygen.exe" -q -t ed25519 -N '""' -C panda-sftp-teste -f $key
        if ($LASTEXITCODE -ne 0) { throw "ssh-keygen falhou" }
    }
    $senhaFile = Join-Path $dir "senha.txt"
    if (-not (Test-Path $senhaFile)) {
        $bytes = New-Object byte[] 18
        [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
        [IO.File]::WriteAllText($senhaFile, ([Convert]::ToBase64String($bytes) -replace '[+/=]', 'x'))
    }
    $senha = [IO.File]::ReadAllText($senhaFile)
    $script = To-Wsl (Join-Path $PSScriptRoot "setup-wsl.sh")
    wsl -d $Distro -u root -- bash -c "tr -d '\r' < '$script' > /tmp/panda-setup.sh && bash /tmp/panda-setup.sh '$(To-Wsl "$key.pub")' '$senha'"
    if ($LASTEXITCODE -ne 0) { throw "configuração no WSL falhou" }
    $envFile = Join-Path $dir "env.ps1"
    @(
        "`$env:PANDA_SFTP_TEST_HOST = '127.0.0.1'",
        "`$env:PANDA_SFTP_TEST_PORT = '2222'",
        "`$env:PANDA_SFTP_TEST_USER = 'pandateste'",
        "`$env:PANDA_SFTP_TEST_KEY = '$key'",
        "`$env:PANDA_SFTP_TEST_PASSWORD_FILE = '$senhaFile'",
        "`$env:PANDA_SFTP_TEST_DIR = '/home/pandateste/sftp'",
        "`$env:PANDA_SFTP_TEST_MAP = 'wsl'"
    ) | Set-Content -Path $envFile -Encoding utf8
    "pronto; variáveis em $envFile"
} elseif ($Acao -eq "rodar") {
    wsl -d $Distro -u root -- bash -c "mkdir -p /run/sshd && exec /usr/sbin/sshd -D -e -f /etc/ssh/panda_test/sshd_config"
} else {
    throw "ação desconhecida: $Acao"
}
