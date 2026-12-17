# Servidores S3 de teste (Fase 9c)

Só para testes; tudo em `127.0.0.1`, com segredos aleatórios gerados na
hora (nunca no repositório).

| Servidor | Para quê | Onde |
|---|---|---|
| SeaweedFS 4.56 (`weed mini`), porta 8333 | S3 com gravações condicionais: o servidor principal dos testes | WSL (local) e Windows (CI) |
| o mesmo S3 em HTTPS, porta 8334 | certificado autoassinado: o cliente tem de recusar | WSL e Windows |
| Garage 2.6.0, porta 3900 | S3 que **ignora** `If-None-Match`/`If-Match`: o cadastro tem de recusar | só WSL (local) |

## Binários (conferidos pelo SHA-256 fixado nos scripts)

- SeaweedFS: release oficial `4.56` em
  `https://github.com/seaweedfs/seaweedfs/releases` — `linux_amd64.tar.gz`
  (`a8e88edd…3a77`) e `windows_amd64.zip` (`b794397c…2fd1`).
- Garage: `https://garagehq.deuxfleurs.fr/_releases/v2.6.0/x86_64-unknown-linux-musl/garage`
  (`c270bd65…51c7`; o projeto não publica checksum, o valor foi calculado
  no download).

Localmente, baixe para `%TEMP%\panda-s3-teste\dl\` (`seaweedfs-linux\`,
`seaweedfs-win\`, `garage\`).

## Local (WSL Ubuntu)

```powershell
powershell -File scripts\s3-teste\wsl.ps1 preparar   # instala em /opt/panda-s3, chaves e configuração
powershell -File scripts\s3-teste\wsl.ps1 rodar      # os servidores (Ctrl+C para parar)
. "$env:TEMP\panda-s3-teste\env.ps1"                 # variáveis PANDA_S3_*
$env:PANDA_REQUIRE_S3_TESTS = "1"; $env:PANDA_REQUIRE_S3_EXTRA_TESTS = "1"
cargo test --workspace
```

## Windows (CI)

`windows-ci.ps1 -Out <pasta> [-Zip <windows_amd64.zip>] [-Port 8333] [-SemGithubEnv]`
baixa (ou usa o zip dado), confere o SHA-256, sobe o SeaweedFS e o S3 em
HTTPS (certificado com o `openssl` do Git para Windows) e exporta as
variáveis no `GITHUB_ENV` (fora do Actions ou com `-SemGithubEnv`, grava
`env.ps1` na pasta). Os processos ficam rodando.

No CI o servidor sobe no MESMO passo dos testes (com `-SemGithubEnv` e
`env.ps1`): iniciado num passo separado, o `weed` já não respondia quando
os testes chegaram (1ª execução do CI da 9c). Se algum passo falhar, o
passo seguinte mostra os logs `weed-*`.

Na máquina de desenvolvimento, pare os servidores do WSL antes: as portas
do `weed mini` (mestre 9333, filer 8888 etc.) são as mesmas.

## Variáveis

- `PANDA_S3_TEST_{ENDPOINT,REGION,BUCKET,ACCESS_KEY,SECRET_FILE}`:
  servidor principal. Sem elas os testes S3 avisam e passam, exceto com
  `PANDA_REQUIRE_S3_TESTS=1` (CI), em que falham.
- `PANDA_S3_TLS_ENDPOINT`: porta HTTPS (teste do certificado recusado).
- `PANDA_S3_NOCOND_*`: Garage (teste do servidor sem condições).
- `PANDA_REQUIRE_S3_EXTRA_TESTS=1`: torna os dois acima obrigatórios.

## Local em Docker (no lugar da AWS)

Com o Docker Desktop instalado (aqui em `D:\Docker`):

```powershell
powershell -File scripts\s3-teste\docker\docker.ps1 subir   # 1ª vez gera chaves e cria os buckets travados
. "D:\Docker\panda-s3\env.ps1"                              # variáveis PANDA_S3_*
$env:PANDA_REQUIRE_S3_TESTS = "1"
cargo test -p panda-storage --test s3 -p panda-engine --test destinations_s3 -p panda-cli --test destinos_s3
powershell -File scripts\s3-teste\docker\docker.ps1 parar
```

SeaweedFS 4.56 (mesmo da CI) só em `127.0.0.1:8333`, com as identidades
`panda`, `semtrava` e `admin` e os buckets `panda-teste`, `panda-trava`
(COMPLIANCE) e `panda-trava-gov` (GOVERNANCE). Chaves e marcas em
`D:\Docker\panda-s3` (nunca no repositório); dados no volume Docker
`panda-s3-dados`. Ver TESTING §31.
