#!/usr/bin/env bash
# Servidor SFTP de TESTE no WSL (Fase 9b). Só escuta em 127.0.0.1:2222,
# usuário próprio (pandateste), chave do servidor própria. Não mexe no
# serviço ssh padrão da distribuição.
# Uso (como root): setup-wsl.sh <arquivo .pub da chave do cliente> <senha>
set -euo pipefail
PUB="$1"
SENHA="$2"
CONF=/etc/ssh/panda_test
mkdir -p "$CONF" /run/sshd
if ! id pandateste >/dev/null 2>&1; then
    useradd --create-home --shell /usr/sbin/nologin pandateste
fi
echo "pandateste:$SENHA" | chpasswd
install -d -m 700 -o pandateste -g pandateste /home/pandateste/.ssh
install -m 600 -o pandateste -g pandateste "$PUB" /home/pandateste/.ssh/authorized_keys
install -d -m 755 -o pandateste -g pandateste /home/pandateste/sftp
[ -f "$CONF/ssh_host_ed25519_key" ] || ssh-keygen -q -t ed25519 -N '' -f "$CONF/ssh_host_ed25519_key"
cat > "$CONF/sshd_config" <<EOF
Port 2222
ListenAddress 127.0.0.1
HostKey $CONF/ssh_host_ed25519_key
PidFile /run/panda_test_sshd.pid
AllowUsers pandateste
PubkeyAuthentication yes
PasswordAuthentication yes
KbdInteractiveAuthentication no
UsePAM no
PermitRootLogin no
X11Forwarding no
AllowTcpForwarding no
Subsystem sftp internal-sftp
EOF
/usr/sbin/sshd -t -f "$CONF/sshd_config"
echo "ok: $CONF/sshd_config"
