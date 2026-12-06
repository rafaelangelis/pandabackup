#!/usr/bin/env bash
# Servidores S3 de TESTE no WSL (Fase 9c), só em 127.0.0.1:
#   SeaweedFS (porta 8333): S3 com gravações condicionais (o servidor
#     principal dos testes); porta 8334 = o mesmo S3 em HTTPS com
#     certificado autoassinado (o cliente tem de recusar).
#   Garage (porta 3900): S3 que NÃO respeita If-None-Match (aceita e
#     sobrescreve): prova que o cadastro recusa servidor assim.
# Uso (como root): setup-wsl.sh <pasta dos binários> <chave> <segredo> <chave garage> <segredo garage>
set -euo pipefail
BIN_SRC="$1"; KEY="$2"; SECRET="$3"; GKEY="$4"; GSECRET="$5"
BASE=/opt/panda-s3
DATA=/var/lib/panda-s3

# Binários conferidos pelo SHA-256 fixado (releases oficiais).
check() {
    local f="$1" want="$2"
    local got; got=$(sha256sum "$f" | cut -d' ' -f1)
    [ "$got" = "$want" ] || { echo "SHA-256 errado: $f ($got)" >&2; exit 1; }
}
mkdir -p "$BASE" "$DATA/seaweed" "$DATA/garage/meta" "$DATA/garage/data"
check "$BIN_SRC/seaweedfs-linux/linux_amd64.tar.gz" a8e88eddf8d3d11bcc1ed9da13f005a62f30d2c960d0f33e1ad1c34642223a77
check "$BIN_SRC/garage/garage" c270bd65431ca32f0b0d5df23bab71e3b64a08517fdf9037968f146ed17c51c7
tar -xzf "$BIN_SRC/seaweedfs-linux/linux_amd64.tar.gz" -C "$BASE" weed
install -m 755 "$BIN_SRC/garage/garage" "$BASE/garage"
chmod 755 "$BASE/weed"

# SeaweedFS: uma identidade só (ler, gravar, listar; sem administrar).
cat > "$BASE/seaweed-s3.json" <<EOF
{"identities":[{"name":"panda","credentials":[{"accessKey":"$KEY","secretKey":"$SECRET"}],"actions":["Read","Write","List"]}]}
EOF
chmod 600 "$BASE/seaweed-s3.json"

# Certificado autoassinado (ninguém confia nele) para a porta HTTPS 8334:
# prova que o cliente recusa certificado desconhecido.
if [ ! -f "$BASE/tls.crt" ]; then
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
        -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 -days 3650 \
        -keyout "$BASE/tls.key" -out "$BASE/tls.crt" 2>/dev/null
    chmod 600 "$BASE/tls.key"
fi

# Garage: um nó, réplica 1, tudo em 127.0.0.1.
RPC=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')
cat > "$BASE/garage.toml" <<EOF
metadata_dir = "$DATA/garage/meta"
data_dir = "$DATA/garage/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:3901"
rpc_public_addr = "127.0.0.1:3901"
rpc_secret = "$RPC"
[s3_api]
s3_region = "garage"
api_bind_addr = "127.0.0.1:3900"
[admin]
api_bind_addr = "127.0.0.1:3903"
EOF
chmod 600 "$BASE/garage.toml"
G="$BASE/garage -c $BASE/garage.toml"
$G server >"$DATA/garage-setup.log" 2>&1 &
GPID=$!
trap 'kill $GPID 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do $G status >/dev/null 2>&1 && break; sleep 0.2; done
NODE=$($G node id -q | cut -d@ -f1)
$G layout assign -z dc1 -c 1G "$NODE" >/dev/null
$G layout apply --version 1 >/dev/null 2>&1 || true
$G key import --yes "$GKEY" "$GSECRET" -n panda-teste >/dev/null 2>&1 || true
$G bucket create panda-teste >/dev/null 2>&1 || true
$G bucket allow --read --write panda-teste --key "$GKEY" >/dev/null
echo "garage pronto (nó $NODE)"
