# STORAGE PROVIDERS --- Destinos de armazenamento

## 1. Contrato comum

Cada provider implementa operações equivalentes: - `capabilities()` -
`put_object(object_id, stream, metadata)` - `get_object(object_id)` -
`head_object(object_id)` - `delete_object(object_id)` quando permitido -
`list_objects(prefix)` quando suportado -
`verify_object(object_id, expected_integrity)` - `health_check()`

Documentar semântica de consistência, atomicidade, limites, tamanho
máximo, retomada e custo de requisições.

## 2. Ordem de implementação

1.  Diretório local em NTFS.
2.  Unidade removível.
3.  SMB/NAS.
4.  SFTP.
5.  S3 compatível.
6.  Integrações específicas de nuvem (Drive, OneDrive, Dropbox etc.).

## 3. Upload seguro

-   Enviar objeto imutável.
-   Usar multipart/resumable quando disponível.
-   Validar tamanho e checksum.
-   Só publicar commit depois da confirmação.
-   Persistir estado da transferência.
-   Retomar sem duplicar ou corromper.
-   Respeitar rate limit e retry com backoff.
-   Nunca expor tokens em logs.

## 4. Rede e disponibilidade

-   Fila local de envio.
-   Retentativas com backoff exponencial e jitter.
-   Limite de banda e concorrência.
-   Pausar ao detectar rede indisponível.
-   Não marcar snapshot como remoto até confirmação.
-   Exibir estado local/remoto separadamente.

## 5. Credenciais

Guardar segredos em Windows Credential Manager/DPAPI ou solução
apropriada. Permitir revogar e atualizar credenciais. Não embutir
credenciais em URL ou configuração exportada.

## 6. S3 e imutabilidade

(Implementação atual na §11; Object Lock na §12, Fase 11b, ADR-024;
multipart ficou fora, ADR-021.)

-   Suporte a multipart upload.
-   ETag não deve ser tratado universalmente como checksum do conteúdo.
-   Usar checksum explícito quando suportado.
-   Object Lock exige configuração e permissões específicas no bucket.
-   Testar retenção e governança do lado do serviço.
-   Custos de API, egress e armazenamento devem ser
    exibidos/documentados.

## 7. SMB/NAS

-   Lidar com desconexão, credenciais expiradas e mudança de endereço.
-   Não presumir rename atômico.
-   Validar leitura após escrita.
-   Testar locks e concorrência.
-   Evitar que caminho de rede alterado aponte para servidor não
    confiável.

## 8. Teste de conformidade

Todos os providers passam por testes comuns: objeto truncado, rede
interrompida, retry, duplicidade, checksum inválido, destino somente
leitura, falta de espaço e remoção durante job.

## 9. Implementação atual (Fase 9: pasta)

- Crate `panda-storage`: trait `StorageProvider` (ADR-019) e
  `FolderProvider` (disco local, removível e pasta de rede pelo caminho
  `\\servidor\compartilhamento\...` ou letra mapeada).
- Não há `delete_object` no contrato: a cópia só cresce até a coleta de
  lixo (Fase 10). Só os temporários `*.panda-envio.tmp` do próprio envio
  são apagados.
- Consistência: `put_new` grava em temporário, faz flush, relê e compara,
  e renomeia **sem substituir**; o nome final só aparece com o conteúdo
  conferido. Não presume rename atômico substituindo arquivo (§7): o
  único caso de substituição são as fatias de chave, regravadas inteiras
  e conferidas antes.
- Tipo de mídia (`GetDriveTypeW`; caminho UNC = rede) decide o
  `FILE_FLAG_WRITE_THROUGH` e a recusa de repositório sem criptografia
  em rede.
- Erros: `destination.unavailable` (unidade/servidor fora: transitório,
  o próximo envio continua), `destination.root_missing`,
  `destination.conflict`, `destination.verify_failed`,
  `destination.reparse_point`, `destination.busy` (outro envio no mesmo
  destino), `destination.too_large`, `destination.file_missing`.
- Suíte de conformidade (`panda_storage::conformance::run`) aprovada em
  disco local e em pasta de rede real (`\\localhost\C$`).
- Credenciais: SMB usa o login do Windows; nenhuma senha é guardada.
  SFTP (9b) e S3 (9c) vão guardar credenciais protegidas pelo Windows.
- Pendente (fase do agente): fila de envio, retentativas com espera,
  limite de banda, envio automático depois do backup.

## 10. Implementação atual (Fase 9b: SFTP)

- `panda_storage::SftpProvider` (ADR-020): `russh` + `russh-sftp`, Rust
  puro. Local no catálogo: `sftp://usuario@servidor:porta/caminho`
  (servidor em minúsculas, caminho canônico do servidor); mídia `network`
  (repositório sem criptografia recusado).
- Exige do servidor `fsync@openssh.com` e `posix-rename@openssh.com`
  (anunciadas e provadas); sem elas, `destination.server_unsupported`.
- Consistência: igual à pasta (§9), com `fsync` do servidor antes da
  releitura e rename do protocolo, que no OpenSSH não sobrescreve. A
  releitura vem do servidor (não há cache do cliente no meio), mas um
  servidor pode confirmar o `fsync` sem gravar no disco (mesma ressalva
  do NAS, R54).
- Concorrência: reserva com prazo (`repo.lock`, REPOSITORY_FORMAT §13.6)
  em vez do lock do Windows.
- Rede: conexão em até 20 s; keepalive 15 s (4 sem resposta = queda);
  cada pedido em até 60 s. Queda = `destination.unavailable`; a conexão
  marcada como quebrada não é reaproveitada.
- Erros novos: `destination.host_key_changed`,
  `destination.host_key_not_confirmed`, `destination.auth_failed`,
  `destination.secret_missing`, `destination.server_unsupported`,
  `destination.invalid_location`, `destination.download_required`,
  `destination.download_incomplete`, `destination.download_overlaps`,
  `destination.download_other`, `destination.copy_corrupt`,
  `destination.copy_empty`, `destination.copy_foreign`.
- Credenciais: senha do servidor ou frase da chave SSH protegidas por
  DPAPI fora do catálogo (DATABASE §8.12); a chave SSH fica onde o
  usuário a guarda (o catálogo só tem o caminho). Atualizar: `destino
  senha` (confere no servidor antes de guardar). Revogar: `destino
  remover` apaga o segredo junto.
- Conformidade: `panda_storage::conformance::run` aprovada no OpenSSH
  (WSL Ubuntu) e no OpenSSH Server do Windows (CI), mais quedas reais
  (proxy TCP que corta e que para de responder), servidor desligado,
  chave do servidor trocada, autenticação errada, links simbólicos e
  reserva abandonada.
- Volta (download): `destino baixar`, `destino verificar --completo
  --baixar-em` e `restore --copia … --baixar-em` trazem a cópia para uma
  pasta local, conferindo cada arquivo; retomável.

## 11. Implementação atual (Fase 9c: S3 compatível)

- `panda_storage::S3Provider` (ADR-021): `ureq` + SigV4 própria +
  `rustls` com os certificados do Windows. Local no catálogo:
  `https://servidor[:porta]/bucket[/pasta]`; mídia `network`
  (repositório sem criptografia recusado). O bucket precisa existir
  (`destination.bucket_missing`).
- Exige gravações condicionais (`If-None-Match: *` e `If-Match`),
  **provadas** no cadastro e a cada envio; servidor que as ignora (Garage)
  ou recusa = `destination.server_unsupported`. AWS S3 e Cloudflare R2
  as suportam (documentação dos serviços; não testados de verdade nesta
  fase, decisão 9).
- Consistência: PUT atômico (nunca objeto pela metade com o nome final);
  `If-None-Match` impede sobrescrever; releitura BLAKE3 de cada objeto;
  `x-amz-checksum-sha256` em todo PUT. ETag nunca é usado como checksum
  do conteúdo (só como versão para `If-Match`).
- **Nunca apaga nada no servidor** (nenhum `DELETE`): reserva liberada
  é regravada como livre; não há temporários (`clean_temp` = 0). Única
  exceção (Fase 11b): o cadastro imutável manda dois `DELETE` no próprio
  objeto de prova em `tmp/` (§12).
- Concorrência: reserva por CAS (REPOSITORY_FORMAT §13.7).
- Rede: conexão em até 15 s; cada pedido em até 60 s mais o tempo do
  corpo a 32 KiB/s (um objeto de 256 MiB tem até ~2 h); até 3 novas
  tentativas em 500/502/503/504 só nos pedidos seguros. Queda, 408 e 429
  = `destination.unavailable`; certificado não confiável = erro de E/S
  ("certificado do servidor recusado"). Porta padrão escrita
  (`https://servidor:443/…`) é a mesma que sem porta.
- Objeto que não passa na releitura é regravado vazio por quem o criou
  (CAS) e substituído no envio seguinte (REPOSITORY_FORMAT §13.7): nunca
  fica como "já enviado".
- Listagem: resposta sem `ListBucketResult` literal (ex.: prefixo de
  namespace) ou marcador de continuação repetido = erro, nunca "vazio" nem
  laço sem fim.
- Erros: `destination.bucket_missing`, `destination.auth_failed`
  (chave desconhecida, assinatura errada), relógio fora de hora
  (`RequestTimeTooSkewed`, mensagem pede para acertar o relógio),
  `destination.server_unsupported`, além dos da 9b.
- Credenciais: Access Key ID no catálogo, segredo com DPAPI fora dele;
  `destino senha` confere antes de guardar; `destino remover` apaga.
- Conformidade: `conformance::run` aprovada no SeaweedFS (WSL e
  Windows/CI), listagem com mais de 1000 objetos (paginação), quedas
  reais (proxy TCP), servidor desligado, credencial errada, bucket
  inexistente, certificado autoassinado, servidor sem condições,
  reserva abandonada/renovada/perdida e nenhum `DELETE` enviado.
- Custos (cobrados pelo serviço, não medidos aqui): por arquivo enviado,
  1 PUT + 1 GET de releitura (o tamanho do arquivo em tráfego de saída);
  por envio, a conferência das condições (4 PUTs, 1 HEAD, 1 GET),
  listagens e 1 PUT por renovação da reserva (a cada 30 s).

## 12. Implementação atual (Fase 11b: S3 imutável)

- Destino imutável (ADR-024): `destino adicionar --s3 … --imutavel-dias
  N`. O bucket tem versionamento e Object Lock com retenção padrão de
  pelo menos N dias, configurados pelo dono (o app **nunca** muda a
  configuração do bucket). Pasta do bucket vazia.
- Prova no cadastro (`S3Provider::prove_lock`): objeto novo
  `tmp/s3-trava-<uuid>.panda-tmp` precisa voltar com modo
  (`COMPLIANCE`/`GOVERNANCE`) e data de retenção ≥ agora + N − 1 h;
  `DELETE ?versionId` dele precisa ser recusado com 403; em GOVERNANCE,
  o mesmo com `x-amz-bypass-governance-retention: true` também (chave
  que contorna = recusada); trava estendida em 1 dia e conferida (sem
  `s3:PutObjectRetention` = recusado); um `DELETE` sem versão diz se a
  chave cria marca de exclusão (aviso); a data da versão de prova na
  listagem de versões vira `proven_at` (relógio do servidor). Qualquer
  falha = `destination.not_immutable`, nada cadastrado.
- Envio: antes de gravar, a data garantida (`renewed_until`) desce para
  agora + N − 1 h (a trava dos arquivos novos). A releitura de cada
  objeto confere modo (COMPLIANCE exige COMPLIANCE) e data
  (`require_lock`); objeto sem trava = `destination.not_immutable`,
  fatal (nada publicado; data garantida apagada). Depois do envio
  (`keep_lock`): se a menor trava garantida (a de antes do envio e a
  menor relida nele) estiver a menos de N/2 dias, `ListObjectVersions` +
  `PUT ?retention&versionId` em todas as versões dos arquivos da cópia
  (cabeçalho, `keys/`, `objects/`, `manifests/`, `commits/`, `journal/`)
  até agora + 1,5 × N; versão cuja trava já vai além (o servidor não
  encurta) é só conferida. Falhas são contadas e o envio termina com
  `destination.lock_not_renewed` (data garantida apagada). Fatias de
  chave enviadas vão para a auditoria na hora (`destination.keys_sent`).
- Leitura numa data (`DestAccess::as_of` → `view_as_of`): para cada nome,
  a versão mais nova com `LastModified` ≤ DATA (marca de exclusão =
  ausente); `list`, `head` e `get` leem dessa vista, gravações são
  recusadas e nenhuma reserva é gravada (basta uma chave de leitura). `destino baixar --em`, `restore --copia --em`. Só S3
  (`destination.as_of_unsupported`).
- Linha do tempo (`destino historico`, `copy_history`): por minuto,
  arquivos novos, gravados por cima, apagados e fatias de chave trocadas;
  o app só cria arquivos novos (e troca fatias de chave, registradas na
  auditoria), então gravação por cima, troca de chave sem registro ou
  marca de exclusão vêm de fora: a data sugerida é um segundo antes da
  primeira. Versões de antes da prova do cadastro não entram.
- Testado no SeaweedFS 4.x com Object Lock real (buckets COMPLIANCE e
  GOVERNANCE criados por `scripts/s3-teste/bucket-trava.py`, chave do app
  com `PutObjectRetention`, chave sem ela). Comportamento verificado:
  gravar por cima cria versão, DELETE cria marca, apagar versão é
  recusado (até para o administrador em COMPLIANCE), encurtar a trava,
  desligar o versionamento e mudar a regra são recusados para a chave do
  app. AWS/R2/B2: não testados (pendente, ADR-024 decisão 7).
- Custos (do serviço, não medidos aqui): cada versão fica guardada N
  dias; cada envio grava ao menos 2 versões de `repo.lock` (reserva e
  liberação) e mais 1 a cada 30 s de reserva; troca de senha deixa a
  fatia antiga; a extensão custa 1 `PUT ?retention` por versão a cada
  N/2 dias (mais a listagem das versões).

## 13. Envio e conferência automáticos (Fase Agente B1, ADR-026)

- Com o serviço, cada destino recebe o envio depois de cada snapshot
  novo (no máximo a cada 15 min) e no mínimo uma vez por dia; falha tenta
  de novo com espera crescente (30 s até 1 h). Envio parcial conta como
  falha.
- Conferência sem senha semanal (todos os destinos) e completa mensal
  (só cópias em pasta: decifra tudo com a chave lembrada).
- Cópia em pasta e SFTP com chave SSH: gravadas/lidas **como o dono**,
  que precisa ter falado com o serviço nos últimos 10 min (a bandeja faz
  isso a cada minuto). Sem isso, a tarefa espera (`agent.user_absent`).
  SFTP com senha e S3 não dependem disso.
- O resumo (bandeja) avisa cópia sem envio bem-sucedido há mais de 3
  dias, tarefa com 3 falhas seguidas, conferência com problema e trava de
  cópia imutável vencendo em menos de 7 dias.

## 14. Pasta de rede pelo serviço (Fase Agente B2, ADR-027)

Pelo serviço, o token do dono não autentica na rede. Para uma cópia em
pasta compartilhada, o administrador cadastra um usuário da pasta:

```
pandabackup-cli destino adicionar C:\Repos\Principal --pasta \\nas\backup\panda --usuario-rede NAS\backup-panda
```

-   A senha é pedida e conferida na hora (conexão de verdade); errada,
    nada é cadastrado (`destination.network_login`, com o motivo do
    Windows: usuário/senha, pasta não encontrada, conflito de usuário).
-   Guardada com DPAPI da conta do serviço; `destino senha <destino>`
    troca a senha (o usuário fica).
-   Em cada envio, conferência ou download pelo serviço (inclusive nas
    tarefas automáticas), o serviço conecta a pasta com esse usuário,
    trabalha como ele mesmo e desfaz a conexão no fim. Não depende do
    dono estar logado.
-   Use o caminho `\\servidor\pasta`; letras de unidade mapeadas não
    existem no serviço. Repositório principal em rede continua recusado.
-   **Recomendado:** uma conta só para o backup, com acesso só àquela
    pasta (R106). Quem tem essa senha pode apagar as cópias; para cópia
    que nem o computador consegue apagar, use S3 com Object Lock (§12).
-   Fora do serviço (`--local`), `--usuario-rede` é recusado: o Windows
    usa a conexão do próprio usuário.

