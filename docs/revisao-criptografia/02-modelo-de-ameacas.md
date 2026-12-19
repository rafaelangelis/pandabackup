# 02 — Modelo de ameaças da criptografia

Base: `SECURITY.md` §2, §3, §4, §6, §7.1, §8.1–§8.4; `docs/RISKS.md`;
`DECISIONS.md` ADR-017, ADR-024, ADR-025. Este documento reúne o que se
aplica à criptografia e deixa explícito o que **não** é objetivo.

## 1. Ativos

| Ativo | Onde fica |
|---|---|
| Conteúdo dos arquivos do usuário | objetos do repositório (`objects\`) e das cópias |
| Metadados: nomes, caminhos, datas, tamanhos lógicos, permissões (SIDs/SDDL), fluxos alternativos | manifests, commits, journal (cifrados no formato 3) |
| Catálogo local (índice, histórico, alertas, destinos, auditoria) | `catalog.db` (SQLCipher) |
| Senha do repositório | só na memória, durante a operação |
| Chave de recuperação | papel do usuário; slot `keys\recovery` (cifrado) |
| Chave mestra e keyset | memória; slots e `keys\keyset` (cifrados); chave lembrada (DPAPI), opcional |
| Segredos de destinos (senha SFTP, frase SSH, segredo S3, senha de pasta de rede) | arquivos DPAPI na pasta de chaves |
| Chave do catálogo | `catalog.key` (DPAPI) |

## 2. Atacantes considerados

### A1 — Acesso à pasta do repositório ou a uma cópia (sem a senha)

Exemplos: disco ou pendrive roubado, cópia em pasta de rede, servidor SFTP
ou bucket S3 lidos por terceiros, backup antigo guardado.

- **Pode**: ler, copiar, apagar, alterar, renomear, trocar e reordenar
  qualquer arquivo; voltar arquivos a versões antigas (inclusive fatias de
  chave antigas); plantar arquivos.
- **Objetivo de segurança**: sem a senha ou a chave de recuperação, não ler
  conteúdo nem metadados cifrados; qualquer alteração de um registro
  cifrado é **recusada** na leitura (nunca aceita como o gravado); arquivo
  movido para outro nome, tipo ou repositório não abre; o cabeçalho em claro
  não pode ser alterado sem o keyset recusar; rebaixar para formato sem
  cifra é recusado (`SECURITY.md:89-98`; `REPOSITORY_FORMAT.md` §12.4,
  §12.8). Formato 4: o mesmo vale para pacotes e índices (`01-desenho.md`
  §15); perder ou adulterar o índice do repositório nunca pode fazer a
  coleta apagar dados em uso (P28).
- **Força bruta da senha**: limitada pelo Argon2id calibrado (§5.2 do
  `01-desenho.md`) e pela regra mínima de 10 caracteres. A chave de
  recuperação tem 256 bits.

### A2 — Malware com os direitos do usuário

- **Pode**: tudo o que o usuário pode: ler a senha quando digitada, usar a
  chave mestra lembrada (DPAPI, sem pergunta), usar os segredos de destinos
  (DPAPI), abrir o catálogo, apagar ou cifrar o repositório local
  (`docs/RISKS.md`: R42 linha 48, R61 linha 67, R79 linha 85).
- **Objetivo de segurança**: **não** é objetivo impedir que ele leia ou
  estrague o que o usuário alcança. A defesa declarada é externa ao
  computador: cópia remota **imutável** (S3 com Object Lock, ADR-024), com
  uma chave S3 que não consegue apagar nem sobrescrever versões dentro do
  prazo; e, depois da adoção, repositório pertencente ao serviço do Windows,
  que o usuário sem elevação não lê nem grava (ADR-025, `SECURITY.md` §7.1).
- Limite declarado (`SECURITY.md:17-20`): software num computador
  totalmente comprometido não garante sozinho a integridade dos backups
  locais.

### A3 — Servidor remoto malicioso ou comprometido (pasta de rede, SFTP, S3)

- **Pode**: ver tudo o que fica visível sem a senha (§4 abaixo), apagar,
  trocar, reter, servir versões antigas, responder com dados arbitrários
  (listagens XML do S3, cabeçalhos HTTP), mentir sobre o Object Lock.
- **Objetivo de segurança**: o servidor só recebe arquivos já cifrados; o
  envio não usa a senha (`SECURITY.md:439-440, 471-472, 503-504`); o que ele
  devolve é conferido ao abrir com a senha (mesmo código e mesma verificação
  do original); alteração é recusada na leitura; arquivo **apagado** só é
  percebido ao abrir com a senha (snapshots afetados apontados) e a
  restauração falha no arquivo que falta em vez de restaurar errado
  (`SECURITY.md:473-480`); a chave do servidor SFTP é conferida antes de
  qualquer segredo ser enviado (`SECURITY.md:456-461`); o segredo S3 nunca
  trafega (só assina) e só HTTPS é aceito (`SECURITY.md:495-502`).
- Imutabilidade só é provada por comportamento (apagar versão recusado com
  403, retenção estendida e relida), não só por cabeçalho; um serviço que
  mentisse de forma consistente passaria (R89, `docs/RISKS.md:96`).
- Respostas do servidor são entrada não confiável (fuzzing do alvo
  `s3_listing`; ver `04-testes-e-vetores.md`).

### A4 — Usuário local sem privilégio contra o serviço do Windows

- Contexto: depois da adoção (ADR-025), o serviço (conta virtual própria,
  com `SeBackupPrivilege` e `SeImpersonatePrivilege`) é dono dos
  repositórios e guarda, com DPAPI **da conta do serviço**, o catálogo do
  serviço, as chaves mestras lembradas e os segredos de destinos.
- **Pode**: conectar no pipe do serviço (usuários autenticados leem e
  gravam dados), mandar quadros arbitrários, tentar se passar pelo dono.
- **Objetivo de segurança**: não obter chaves, senhas, conteúdo nem
  metadados de repositórios que não são dele; não conseguir reduzir a
  proteção (operações sensíveis exigem administrador + senha digitada, com
  a chave lembrada ignorada); segredos só trafegam no pipe depois de o
  cliente conferir o processo do serviço; quadros com segredos são zerados
  e nunca vão para o log (`SECURITY.md:115-148`).
- Este atacante está aqui por causa da guarda das chaves; o pipe, as ACLs e
  a personificação são tema de pentest (fora do escopo principal, ver
  `README.md` §2.3). Riscos: R94–R101 (`docs/RISKS.md:101-108`).
- Limite conhecido (R139, `docs/RISKS.md:145`, achado A7 da revisão
  interna): o DPAPI da conta virtual do serviço depende só de segredos da
  máquina. Quem leva o disco (sem BitLocker) decifra as chaves lembradas,
  os segredos de destinos e a chave do catálogo do serviço sem nenhuma
  senha. Antes da adoção, o segredo de logon do usuário também era
  necessário. Recomendação ao usuário: BitLocker no disco do sistema.

### A5 — Erro acidental (não atacante)

Falha de energia, corrupção de disco, cópia truncada. Objetivo: detectar
(BLAKE3 do envelope separa corrupção de adulteração), nunca restaurar errado
em silêncio, recuperar operações interrompidas; nonces aleatórios, sem
contador a perder (`DECISIONS.md:524-527`).

## 3. Objetivos de segurança (o que deve valer)

1. **Confidencialidade** de conteúdo e metadados do formato 3 contra A1 e A3.
2. **Integridade e autenticidade por registro**: objeto, manifest, commit e
   journal alterados nunca são aceitos com conteúdo diferente do gravado; o
   fuzzing confere essa propriedade (`crates/panda-fuzz/src/targets.rs:257-302`).
3. **Ligação ao contexto**: tipo, id do repositório, nome lógico, versão,
   codec, algoritmo e id da chave autenticados; o cabeçalho autenticado
   pelo keyset.
4. **Resistência a rebaixamento**: pasta com `keys\` ou registros cifrados
   nunca abre como formato 1/2; catálogo recusa repositório conhecido como
   formato 3 que aparece com formato menor (`REPOSITORY_FORMAT.md` §12.8).
5. **Senha não é a chave**: troca de senha e nova chave de recuperação sem
   recifrar dados; senha nunca por argumento nem variável de ambiente.
6. **Recuperação**: a chave de recuperação abre o repositório sem a senha;
   perder as duas torna o backup irrecuperável **de propósito** (sem porta
   dos fundos; R44, `docs/RISKS.md:50`).
7. **Segredos fora de disco em claro**: nada de senha, chave ou segredo no
   catálogo, logs, configuração ou mensagens; segredos guardados no
   computador só com DPAPI e entropia por finalidade.
8. **Leitores robustos**: entrada vinda do disco ou da rede não derruba o
   processo, não gasta memória/tempo sem limite (tetos do Argon2id antes de
   rodar; descompressão limitada; limites de tamanho de arquivo).

## 4. Não objetivos (aceitos e documentados)

| Não objetivo | Detalhe | Risco |
|---|---|---|
| Esconder tamanhos e quantidades | Sem a senha ficam visíveis: tamanho de cada objeto no disco (comprimido antes de cifrar), quantidade de objetos e snapshots, datas no sistema de arquivos, o cabeçalho (tamanhos dos pedaços, data de criação, id). A sequência de tamanhos pode reconhecer arquivos conhecidos; quem põe um arquivo na origem e vê o repositório descobre se o conteúdo já estava lá (deduplicação observável). Não há preenchimento. No formato 4 os pedaços ficam em pacotes de ~16 MiB, mas o tamanho de cada pedaço continua legível no prefixo do envelope: ganho parcial (`01-desenho.md` §15). A semente da divisão tem 64 bits e provavelmente pode ser recuperada com texto conhecido e tamanhos (R140) | R43 (`docs/RISKS.md:49`), R140 (`docs/RISKS.md:146`); `REPOSITORY_FORMAT.md` §12.6 |
| Revogar a senha antiga | Troca de senha só regrava o slot da mesma chave mestra; cópias antigas (inclusive versões travadas no S3) abrem com a senha antiga | R46 (`docs/RISKS.md:52`), R87 (`docs/RISKS.md:94`) |
| Proteger contra malware com os direitos do usuário quando a chave está lembrada | DPAPI do usuário não distingue programas | R42 (`docs/RISKS.md:48`), R61, R79 |
| Autenticar formatos 1 e 2 | Só detectam corrupção acidental; quem grava na pasta altera sem ser notado | R16 (`docs/RISKS.md:22`), R38 (`docs/RISKS.md:44`), `SECURITY.md:94-98` |
| Garantir completude/atualidade do conjunto de snapshots sem o catálogo | Cada registro é autenticado isoladamente; um snapshot apagado inteiro (commit + dados) só é percebido pelo catálogo local ou pela linha do tempo do destino imutável | `SECURITY.md:408-425, 473-480`; ver P8 em `05-perguntas-abertas.md` |
| Zerar todas as cópias de segredos na memória | Restam cópias no buffer da entrada padrão, nos buffers do `serde_json` do pipe e na biblioteca SSH | R133 (`docs/RISKS.md:139`), `SECURITY.md:486-488` |
| Rotação de chaves | Só a chave de dados tem rotação, e só no formato (sem comando); índice, metadados e mestra não rodam | `REPOSITORY_FORMAT.md:826-829` |
| Garantia de imutabilidade pelo app | Quem garante é o servidor (Object Lock); o app prova e mantém. Brechas: marca de exclusão, GOVERNANCE com contorno, trava que vence sem envios, conta do bucket | R83–R90 (`docs/RISKS.md:90-97`) |

## 5. Riscos do `docs/RISKS.md` ligados à criptografia

| Risco | Linha | Resumo |
|---|---|---|
| R38 | 44 | `index.key` em claro no formato 2 (resolvido só no formato 3) |
| R42 | 48 | chave mestra lembrada (DPAPI) usável por qualquer programa do usuário |
| R43 | 49 | vazamento por tamanhos, quantidades e deduplicação |
| R44 | 50 | senha + chave de recuperação perdidas = irrecuperável; rebaixamento residual |
| R45 | 51 | criptografia sem revisão profissional independente (este pacote) |
| R46 | 52 | troca de senha não revoga |
| R57 | 63 | cópia em pasta/servidor não é imutável |
| R61 | 67 | segredo de destino (DPAPI) usável por malware do usuário |
| R79 | 85 | malware do usuário apaga/cifra o local e resolve alertas |
| R83–R90 | 90-97 | brechas e custos do destino S3 imutável |
| R87 | 94 | fatia de chave antiga travada no bucket continua abrindo com a senha antiga |
| R96, R97, R101 | 103, 104, 108 | serviço com privilégios de personificação/backup e cópia do token do dono |
| R106 | 113 | senha da pasta de rede guardada com DPAPI da conta do serviço |
| R117 | 123 | SIDs e permissões no manifest (cifrado no formato 3) |
| R133 | 139 | cópias de segredos não zeradas na memória |
| R136, R137 | 142, 143 | formato 4: dano num pacote atinge vários arquivos; cópias que só acrescentam guardam pacotes antigos |
| R139 | 145 | depois da adoção, DPAPI da conta do serviço sem BitLocker: quem leva o disco decifra as chaves guardadas (aberto) |
| R140 | 146 | semente de 64 bits da divisão por conteúdo provavelmente recuperável com texto conhecido e tamanhos (aberto) |
| R141 | 147 | formato 4: a leitura usa só a cópia do pedaço que o índice aponta; só disponibilidade (aberto) |
