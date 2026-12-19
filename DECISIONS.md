# DECISIONS --- Registro de decisões técnicas

## Decisões do produto confirmadas

-   Plataforma inicial: Windows 10/11.
-   Armazenamento: local, removível, rede, NAS, servidor e nuvem.
-   Monitoramento: contínuo.
-   Distribuição: software independente.
-   Interface: premium.
-   Linguagem do motor: Rust.
-   Interface: Tauri 2 + React + TypeScript.

## Decisões técnicas propostas, sujeitas a prova de conceito

-   Compressão Zstandard.
-   Hash de conteúdo BLAKE3.
-   CDC para fragmentação.
-   HMAC para identificadores privados de chunks.
-   AEAD com XChaCha20-Poly1305 ou AES-256-GCM.
-   Argon2id para derivação de chave da senha.
-   SQLite protegido para catálogo.
-   Watcher Windows combinado com USN Journal.
-   VSS para captura consistente quando necessário.
-   Providers por adaptadores.

## ADR-001 --- Captura contínua não é histórico perfeito de cada save

Notificações do sistema podem ser agrupadas e aplicativos podem
sobrescrever arquivos rapidamente. O produto registra estados completos
efetivamente capturados. Para cada transação de aplicação, será
necessária integração específica ou mecanismo compatível.

## ADR-002 --- Catálogo não é a única fonte de verdade

Manifests autenticados e objetos persistentes permitem reconstruir o
índice. Isso reduz risco de perda por corrupção do SQLite.

## ADR-003 --- Deduplicação antes da criptografia

Permite reutilização de blocos idênticos. Identificadores usam HMAC com
chave secreta do repositório para reduzir vazamento de igualdade entre
repositórios.

## ADR-004 --- Backup local e cópia externa

Backup local oferece velocidade; cópia externa com credenciais separadas
e retenção do lado do destino oferece defesa melhor contra
comprometimento do PC.

## ADR-005 --- Toolchain MSVC fixado e build reproduzível (Fase 0, aceito)

**Contexto.** A máquina tinha apenas `stable-x86_64-pc-windows-gnu`, sem
rustfmt/clippy. Tauri, WebView2, a crate `windows` e o ecossistema de
assinatura de código visam o ABI MSVC.

**Opções.** (a) GNU/MinGW; (b) MSVC.

**Escolha.** Rust **1.100.1 `x86_64-pc-windows-msvc`** com rustfmt e
clippy, fixado em `rust-toolchain.toml`. `Cargo.lock` e `pnpm-lock.yaml`
versionados; builds de CI com `--locked` e `--frozen-lockfile`. Perl do
OpenSSL vendored fixado via `PERL` em `.cargo/config.toml`.

**Consequências.** O primeiro build compila o OpenSSL (~10 min). O padrão
global GNU da máquina não muda. Atualizar o toolchain é decisão explícita
(editar o pin, rodar a suíte completa).

**Testes.** Spikes compilam com `--locked`; `cargo fmt --check` e
`cargo clippy --all-targets -- -D warnings` limpos. Ver `docs/ENVIRONMENT.md`.

## ADR-006 --- Modelo de processos: agente por usuário + auxiliar privilegiado mínimo (Fase 0, substituído pelo ADR-025)

> **Substituído pelo ADR-025** (fase Agente A): serviço em conta virtual
> própria, dono dos repositórios adotados.

**Contexto.** ARCHITECTURE.md pede que o motor sobreviva ao fechamento da
janela, com menor privilégio. Medido nesta máquina, em sessão sem
administrador: consultar o estado do USN Journal é permitido, mas **ler
registros do USN** (`fsutil usn readjournal`) retorna "Acesso negado" e
**VSS** (`vssadmin`) exige privilégios administrativos.

**Opções.**
1. Tudo em um Windows Service (LocalSystem ou conta de serviço).
2. Tudo em processo por usuário.
3. Agente por usuário + serviço auxiliar privilegiado mínimo.

**Escolha.** Opção 3, introduzida em etapas:
- Fases 1–3: o motor é biblioteca chamada pelo processo desktop. Não
  existe processo separado ainda (evita abstração prematura).
- A partir da Fase 4: `panda-agent`, processo em segundo plano por
  usuário, iniciado no login. Ele executa watcher, fila, jobs, acesso aos
  arquivos com a identidade do próprio usuário e DPAPI no escopo do
  usuário. A UI Tauri é cliente do agente via **named pipe** com ACL
  restrita ao SID do usuário.
- Fases 4/8: `panda-helper`, Windows Service mínimo, só para operações
  que medimos exigir privilégio (ler registros do USN, criar/remover
  snapshot VSS). Expõe um conjunto fechado de operações validadas, nunca
  comandos arbitrários; não lê nem guarda chaves do repositório.

**Consequências.** Sem monitoramento antes do login do usuário (aceitável
para um produto desktop; documentar). Um serviço com LocalSystem rodando
todo o motor teria superfície de ataque muito maior e acesso a arquivos
de todos os usuários. A divisão será revalidada no início da Fase 4.

**Testes.** Fase 4: agente sem admin falha de forma explícita ao ler o
USN e cai em reconciliação por enumeração quando o helper não existe;
pipe rejeita clientes de outro SID.

## ADR-007 --- Criptografia do catálogo: SQLCipher com OpenSSL estático + chave aleatória protegida por DPAPI (Fase 0, aceito)

**Contexto.** DATABASE.md e SECURITY.md exigem catálogo protegido em
repouso; a partir da Fase 2 ele guarda caminhos e nomes. Converter depois
um catálogo em texto puro seria mais arriscado do que nascer cifrado.

**Opções avaliadas.**
1. `rusqlite` + `bundled-sqlcipher` usando OpenSSL do sistema: no Windows
   exige `OPENSSL_DIR` e DLL `libcrypto` externa (risco de DLL hijacking e
   de distribuição). Rejeitada.
2. `bundled-sqlcipher` com libtomcrypt: o `libsqlite3-sys` 0.40 **não usa**
   libtomcrypt em builds nativos Windows (o build script entra em pânico
   sem `OPENSSL_DIR`). Inviável.
3. SQLite3 Multiple Ciphers (`sqlite3mc-src`): sem integração com
   `rusqlite`; exigiria manter uma crate `-sys` própria. Rejeitada por ora.
4. Criptografia por campo: deixa estrutura e índices expostos e é mais
   sujeita a erros. Rejeitada.
5. **`rusqlite` 0.43 + `bundled-sqlcipher-vendored-openssl`**: SQLCipher
   4.20.0 / SQLite 3.54.1 compilados no binário com OpenSSL 3.6.3
   estático, sem DLL externa. **Escolhida.**

**Chave.** Chave aleatória de 256 bits (CSPRNG do sistema), passada como
chave bruta (`x'…'`, sem PBKDF2, porque já tem entropia total). A chave é
guardada somente protegida por **DPAPI no escopo do usuário**
(`CryptProtectData`), em arquivo separado do banco, e zerada da memória
após o uso (`zeroize`). Nunca aparece em log, config ou mensagem de erro.

**Consequências.**
- O catálogo só abre para o mesmo usuário Windows na mesma máquina. Se o
  perfil/DPAPI for perdido, o catálogo fica ilegível. Isso é aceitável
  porque o catálogo é reconstruível a partir dos manifests (ADR-002); a
  reconstrução vem na Fase 2 em diante.
- Troca de chave (`rekey`) exige sair do modo WAL temporariamente (validado).
- O SQLCipher escreve logs próprios no stderr ao falhar a decriptação
  (só números de página, sem segredos). A Fase 1 deve desligar ou
  redirecionar esse log para o pipeline com redaction.
- A partir da Fase 7, avaliar envelopar também essa chave com a chave
  mestra do repositório.

**Testes (spike `spikes/sqlcipher-poc`, 7/7 aprovados).** Provedor =
openssl; arquivo sem cabeçalho `SQLite format 3` e sem texto puro dos
dados ou do esquema; chave correta lê e `integrity_check` = ok; chave
errada → "file is not a database"; sem chave falha; `rekey` troca a chave;
1 bit alterado numa página é detectado pelo HMAC (`cipher_integrity_check`
e leitura falham).

## ADR-008 --- Política de dependências e licenças (Fase 0, aceito)

**Escolha.**
- `cargo-deny` no CI: `advisories`, `bans`, `licenses`, `sources`
  (somente crates.io).
- Licenças permitidas: MIT, MIT-0, Apache-2.0,
  Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib,
  0BSD, CC0-1.0, Unlicense, Unicode-3.0, `blessing` (SQLite) e WTFPL
  (libtomcrypt, presente no fonte do sqlcipher-src, não compilado no Windows).
- **MPL-2.0** só por exceção nominal (copyleft por arquivo; usamos sem
  modificar). Hoje: `cssparser`, `cssparser-macros`, `selectors`,
  `dtoa-short`, `option-ext` (transitivas do Tauri) e `lightningcss`
  (frontend, somente build).
- Licença tripla com opção LGPL (`r-efi`) é usada sob MIT/Apache.
- GPL/AGPL/LGPL-only: proibidas.
- Frontend: `pnpm audit` no CI; licenças revisadas a cada dependência nova.

**Testes.** Inventário dos spikes: `cargo deny list` (Rust) e
`pnpm licenses list` (frontend); `cargo deny check advisories` e
`pnpm audit` sem vulnerabilidades conhecidas em 2026-12-04.

## ADR-009 --- IPC tipado e superfície mínima no Tauri (Fase 0, aceito)

**Escolha.**
- Somente comandos Tauri próprios, com structs `serde` e validação de
  entrada no lado Rust. Tipos TypeScript gerados do Rust com `ts-rs`; o CI
  falha se o arquivo gerado estiver desatualizado.
- Capabilities: apenas `core:default`. **Sem** plugins `fs`, `shell`,
  `opener` ou `http`.
- CSP restrita: `default-src 'self'`, sem `unsafe-inline`/`unsafe-eval`,
  `object-src 'none'`, `frame-ancestors 'none'`, `connect-src` só IPC.
- A partir da Fase 4, a UI fala com o `panda-agent` por named pipe
  (ADR-006); os comandos Tauri passam a ser fachada fina.

**Testes.** Spike `spikes/tauri-poc`: build release abriu a janela, o
comando `build_info` respondeu pelo IPC sob a CSP acima (captura de tela
conferida). Na Fase 1: teste de que os tipos gerados batem com o commit.

## ADR-010 --- Stack do frontend (Fase 0, aceito)

**Escolha.** pnpm 10.34.5, Vite 8.4, React 19.3, **TypeScript 6.0.3**
(versão fixada pelo template oficial do Tauri), `strict` +
`noUncheckedIndexedAccess`, Vitest e ESLint com `typescript-eslint`.

**TypeScript 7.0.** Disponível (reescrita nativa), mas não adotada agora:
o template oficial ainda fixa 6.0 e a compatibilidade do ESLint precisa
ser comprovada. Reavaliar quando o `typescript-eslint` declarar suporte.

## ADR-011 --- Dependências da Fundação (Fase 1, aceito)

Versões fixadas em `Cargo.toml` (workspace) e `apps/desktop/package.json`
(versões exatas). Todas passam no `cargo deny check` / `pnpm audit`.

| Dependência | Versão | Uso | Justificativa |
|---|---|---|---|
| rusqlite (+ `bundled-sqlcipher-vendored-openssl`, `backup`) | 0.43.0 | catálogo | ADR-007; API de backup para cópia pré-migração |
| blake3 | 1.8.9 | checksum das migrações | algoritmo de hash do projeto (CLAUDE.md §3) |
| getrandom | 0.4.3 | chave do catálogo | CSPRNG do SO, sem camada extra |
| zeroize | 1.9.2 | chaves em memória | zeragem garantida contra otimização |
| windows-sys | 0.61.2 | DPAPI, ACL, MoveFileExW, Known Folders | bindings oficiais da Microsoft; mesma versão já usada pelo Tauri |
| tracing / tracing-subscriber / tracing-appender | 0.1.44 / 0.3.23 / 0.2.5 | logs JSON rotativos | padrão do ecossistema; writer sem descarte (`lossy(false)`) |
| regex | 1.13.2 | redaction de logs | sem backtracking exponencial (autômatos finitos) |
| toml | 1.2.3 | configuração | formato legível; `deny_unknown_fields` |
| serde / serde_json | 1.0.229 / 1.0.154 | IPC e saída JSON da CLI | padrão |
| thiserror | 2.0.21 | erros tipados | padrão |
| time | 0.3.55 | timestamps UTC | sem dependência de fuso local |
| uuid (v4) | 1.29.3 | IDs persistentes | DATABASE.md §3 |
| clap | 4.6.10 | CLI | padrão |
| ts-rs | 12.0.1 | tipos TS gerados do Rust | ADR-009 |
| tauri / tauri-build | 2.13.0 / 2.8.0 | desktop | ADR-005 |
| tempfile | 3.27.0 | testes | pastas temporárias isoladas |
| React / Vite / TypeScript | 19.3.1 / 8.4.1 / 6.0.3 | interface | ADR-010 |
| Vitest / Testing Library / jsdom | 5.1.2 / 16.3.3 / 31.0.1 | testes da interface | — |
| ESLint / typescript-eslint / react-hooks | 10.16.0 / 8.74.0 / 7.1.1 | lint estrito | `strictTypeChecked` |

**Lock entre processos.** Identificado na análise: dois processos criando
o catálogo ao mesmo tempo poderiam sortear *salts* diferentes para o
arquivo vazio, e o segundo passaria a ver o banco como corrompido.
Abertura, criação de chave e migração rodam sob `catalog.lock`
(arquivo aberto sem compartilhamento). Teste: 6 aberturas simultâneas
criam exatamente um catálogo e uma chave. Teste de mutação: removendo o
lock, esse teste falhou em 5 de 5 execuções (corrida já na criação da
chave); com o lock, passou em 5 de 5.

**Encerramento ordenado do desktop.** O laço de eventos do Tauri encerra
o processo sem descartar o estado. Observado no app real: WAL não
consolidado e última linha de log perdida. Corrigido no evento
`RunEvent::Exit`: `Catalog::close()` explícito (checkpoint do WAL) e
esvaziamento da fila de logs.

## ADR-012 --- Repositório local v1: experimental, sem criptografia (Fase 2, aceito)

**Contexto.** A Fase 2 pede formato versionado, commit transacional,
verificação e catálogo, mas compressão/criptografia são da Fase 7 e
chunking/HMAC da Fase 6 (CLAUDE.md, regra 3: não antecipar). O formato
precisa existir agora e continuar legível depois.

**Opções.** (1) Esperar a Fase 7 para gravar qualquer coisa. (2) Formato
provisório sem compromisso de leitura futura. (3) Formato v1 completo e
versionado, sem criptografia, marcado como experimental, com promessa de
leitura futura.

**Escolha.** Opção 3, aprovada pelo usuário em 2026-12-04, com estes
pontos (REPOSITORY_FORMAT.md §10):
- Envelope binário único (magic, versão, codec, criptografia, tamanho,
  BLAKE3) para todos os arquivos; codec e criptografia já têm campo
  (0 = nenhum) para as Fases 6–7.
- Identificador = BLAKE3 do envelope (provisório; HMAC com chave na
  Fase 6/7, em nova versão de formato).
- Segmentação fixa de 8 MiB (sem CDC): limita memória e tamanho de objeto
  e já dá ao manifest a forma de "sequência de pedaços".
- Manifest/commit/journal em JSON com campos desconhecidos recusados.
- Um snapshot existe se e só se `commits\<uuid>` é válido; journal +
  recuperação na abertura; órfãos nunca apagados nesta fase.
- Catálogo é índice: sincronização a partir do repositório na abertura e
  em `catalog sync` (resolve também o risco R3).
- Sincronização rápida não promove `degraded` → `committed`; só a
  verificação completa limpa o estado.
- Comando `snapshot create --file` **experimental** (arquivos soltos, sem
  pastas nem restauração) para teste manual.

**Consequências.** Repositórios v1 não protegem confidencialidade nem
autenticidade e não devem receber dados reais (aviso no cabeçalho e na
CLI). Versões futuras precisam continuar lendo o v1 para verificar e
restaurar. Pontos de falha injetáveis ficam atrás da feature
`fault-injection`, habilitada só por dev-dependencies de teste.

**Testes.** Erro injetado e queda real do processo (processo filho
encerrado sem destrutores) em cada um dos 11 pontos do protocolo; após
reabrir, nenhum snapshot falso aparece como concluído e os anteriores
continuam íntegros. Corrupção (bit, truncamento, remoção de objeto,
manifest alterado/removido, commit alterado) degrada só o snapshot
afetado. Nomes Unicode, longos e com surrogates isolados. Reconstrução do
catálogo a partir do repositório. Uma leitura independente (script Python
seguindo só a especificação) remontou os arquivos de um snapshot de
demonstração byte a byte. Testes de mutação: (a) sincronização sem marcar
`pending` como `failed` e (b) commit publicado antes do manifest — os
dois foram detectados pela suíte.

**Dependências.** Nenhuma nova (blake3, serde_json, uuid, time já
estavam na ADR-011).

## ADR-013 --- Backup de pasta e restauração verificada (Fase 3, aceito)

**Contexto.** A Fase 3 pede backup de pasta, restauração em diretório
alternativo e conferência por hash, com arquivos pequenos, grandes,
vazios, Unicode e nomes longos. O manifest v1 só tinha arquivos e só
conteúdo.

**Escolha** (aprovada pelo usuário em 2026-12-04):
1. Manifest versão 2 (REPOSITORY_FORMAT.md §10.8): pastas, datas,
   atributos básicos, nome da origem e lista de itens não copiados. O
   restante do formato não muda; v1 continua legível (teste com
   repositório gravado pela Fase 2).
2. Metadados preservados: datas de criação/modificação e atributos
   somente leitura/oculto/sistema. ACLs, dono, streams alternativos e
   hard links: Fase 8 (depois adiados para fase própria (adiados na Fase 8, ADR-018)).
3. Restauração de um item (`--path`) incluída: custo baixo, mesma
   segurança da restauração completa.
4. Arquivo que muda durante a leitura é registrado como não copiado
   (nunca vira versão possivelmente corrompida). Na prática, a abertura
   sem compartilhar escrita transforma quase todos esses casos em
   `inUse`; a conferência de tamanho/data é a segunda barreira.
5. Só CLI nesta fase; tela no aplicativo depois da Fase 7.
6. Nomes repetidos só em maiúsculas: o segundo é registrado como não
   copiado.
7. Sem dependências externas novas (crate interna `panda-restore`).

**Decisões de implementação.**
- Restauração numa pasta parcial irmã do destino, renomeada só no fim:
  o destino aparece completo ou não aparece. A parcial nunca é apagada
  automaticamente (regra 10); a CLI avisa dela.
- Releitura de cada arquivo restaurado e comparação com o BLAKE3 do
  manifest (além da conferência de cada objeto lido).
- Após uma falha de backup, o próprio processo roda a recuperação (ainda
  com o lock), em vez de deixar o journal para a próxima abertura.
  Encontrado por teste: sem isso, `repo verify` na mesma sessão acusava
  "operação sem resolução".
- Caminhos longos nas chamadas Win32 diretas (`MoveFileExW`,
  `SetFileAttributesW`): prefixo `\\?\` acima de 240 caracteres, como faz
  a biblioteca padrão.
- Manifest lido em duas etapas (versão primeiro) para distinguir "versão
  futura" de "corrompido".

**Testes.** Ida e volta com arquivos reais (vazio, pequeno, 20 MiB,
Unicode variado, nome de 255 caracteres, surrogate isolado, caminho com
mais de 400 caracteres, pastas vazias, datas e atributos), com os
originais alterados e apagados depois do backup; itens especiais
(junction, arquivo bloqueado, arquivo aberto para escrita, repositório
dentro da origem); pastas de origem inválidas; erro injetado em cada
ponto do commit durante o backup de pasta; erro injetado e queda real do
processo em cada ponto da restauração; objeto corrompido durante a
restauração; destino existente nunca sobrescrito. Mutações detectadas:
restaurar direto no destino; seguir junctions; aplicar datas das pastas
antes dos arquivos; ler compartilhando escrita.

## ADR-014 --- Monitoramento contínuo em primeiro plano (Fase 4, aceito)

**Contexto.** A Fase 4 pede vigia, fila persistente, debounce,
reconciliação, tratamento de perda de eventos, retomada e suporte a
NTFS. ADR-006/009 previam um agente em segundo plano com named pipe.

**Escolha** (aprovada pelo usuário em 2026-12-04):
1. `ReadDirectoryChangesW` + reconciliação por varredura. Leitura do USN
   Journal (exige administrador) adiada para a Fase 8, junto com o VSS e
   o auxiliar privilegiado (depois adiada de novo, com o auxiliar, para
   fase própria: ADR-018).
2. Monitor em primeiro plano pela CLI (`monitor run`, Ctrl+C para em
   ordem). O agente em segundo plano, o início com o Windows (só com
   confirmação do usuário), o named pipe e a bandeja ficam para quando
   houver interface de backup: ADR-006 e ADR-009 ficam **parcialmente
   adiados**, sem mudança de direção.
3. Snapshot incremental automático incluído (reaproveita arquivos sem
   mudança). Versões por arquivo, timeline e tombstones: Fase 5.
4. Padrões: estabilidade 10 s, teto 5 min, conferência a cada 1 h, fila
   de 100 000 avisos.
5. Renomear/mover tratado por caminho; acompanhamento por File ID na
   Fase 5.
6. Sem dependências externas novas (crate interna `panda-monitor`;
   `windows-sys` ganhou as features de Console e IO).

**Decisões de implementação.**
- Lock do repositório só durante cada ciclo; se outro processo o usa
  (`repo.busy`), o ciclo espera 5 s e tenta de novo, sem lacuna.
- Arquivo em uso com versão anterior: a versão anterior entra no
  snapshot novo e o item fica listado como "versão anterior mantida"
  (nunca some do backup só porque estava aberto).
- Identidade da raiz conferida também durante o monitoramento ativo:
  encontrado por teste que uma pasta renomeada continua sendo vigiada no
  lugar novo e que desmapear uma letra (`subst /d`) não derruba o vigia.
- Datas de pastas lidas item a item: a listagem do pai devolve datas
  desatualizadas de pastas no NTFS (encontrado por teste).
- `only_if_changed`: a linha `pending` do catálogo só é criada logo
  antes do commit; ciclo sem mudança não deixa rastro no repositório.
- Um `monitor run` por vez (lock em arquivo na pasta de dados).

**Testes.** Ver TESTING.md §10 (Fase 4): operações reais com
restauração e comparação, perda de eventos forçada, fila cheia,
desligado/queda/reinício, pasta removida e trocada, `subst`, arquivo
travado, repositório dentro da pasta, queda real em cada ponto do ciclo,
CLI em processo real. Mutações detectadas: limpar a fila sem marca
d'água; ignorar o aviso do vigia na comparação rápida; exclusão sozinha
não contar como mudança; não registrar a lacuna ao iniciar; não conferir
a identidade da pasta.

## ADR-015 --- Versões por arquivo e linha do tempo (Fase 5, aceito)

**Contexto.** A Fase 5 pede versões por arquivo, exclusões que não
eliminam versões antigas (tombstones), linha do tempo por arquivo/pasta e
comparação de metadados, com recuperação da versão escolhida sem alterar
o original.

**Escolha** (aprovada pelo usuário em 2026-12-04):
1. Manifest v3 com `fileId` por entrada e `sourceIdentity` por manifest
   (REPOSITORY_FORMAT §10.10). v1/v2 continuam legíveis; aplicativo antigo
   recusa v3 como versão futura (rollback conferido).
2. O caminho é o fio da história; o File ID só serve para reconhecer
   renomeação/movimentação (gravação por temporário + troca muda o ID e
   continua a mesma história).
3. Sem heurística por conteúdo para renomeação (dois arquivos iguais não
   viram "renomeado").
4. Índice no catálogo (migração 0005, cópia prévia, checksum congelado),
   montado logo após o commit e completado ao abrir o repositório;
   derivado dos manifests e refeito idêntico a partir deles.
5. Versões de snapshot degradado aparecem, marcadas como não
   restauráveis.
6. Comparação de conteúdo só igual/diferente.
7. Sem dependências externas novas (hora local pelo Win32
   `SystemTimeToTzSpecificLocalTime`).

**Decisões de implementação.**
- O índice guarda só **mudanças** em relação ao snapshot anterior da
  mesma linha (um backup sem mudança não gera linhas).
- Linha = mesma origem: identidade da pasta → caminho completo → nome da
  pasta. Pasta recriada no mesmo caminho vira outra linha; a CLI avisa
  (encontrado ao revisar: sem o aviso, as versões antigas ficariam
  escondidas em silêncio).
- Hard links (ID repetido no snapshot anterior) e ID que continua no
  caminho antigo nunca contam como renomeação.
- Datas de pasta não geram mudança (mudam sempre que algo dentro muda).
- Arquivo que volta depois de "não copiado" é comparado com a última
  versão do índice (`returned` se igual; encontrado na demonstração, em
  que um arquivo travado reaparecia como "criado"). Excluído enquanto
  "não copiado" vira `deleted` (encontrado pelo teste novo: antes sumia
  sem registro).
- Snapshot mais antigo que o último indexado (sincronização) → índice
  refeito do zero, na ordem certa. Manifest ilegível → `unreadable`.
- Falha ao indexar depois do commit só gera aviso no log: o backup já
  está seguro e a próxima abertura completa o índice.

**Testes.** Ver TESTING.md §10 (Fase 5). Mutações detectadas: 13 de 13
(lista em TESTING.md). Antes da rodada, a revisão dos testes mostrou que
duas regras não estavam cobertas (hard link novo; snapshot antigo que
aparece depois) e os testes foram acrescentados/reescritos.

## ADR-016 --- Pedaços por conteúdo e identificador HMAC (Fase 6, aceito)

**Contexto.** A Fase 6 pede divisão por conteúdo (CDC), identificadores
HMAC, índice de pedaços e medidas de deduplicação, com aceite: alteração
localizada reaproveita os pedaços estáveis; a coleta de lixo não remove
pedaços em uso; teste de colisão/índice.

**Escolha** (aprovada pelo usuário em 2026-12-04):
1. **Formato 2 só para repositórios novos** (REPOSITORY_FORMAT §11):
   FastCDC + `objectId = HMAC-SHA-256(chave, domínio ‖ pedaço)`, 64 hex,
   sem truncamento. O manifest continua na versão 3. Repositórios do
   formato 1 continuam lendo, verificando, restaurando e recebendo
   backups (pedaços fixos, ids BLAKE3); sem migração automática.
2. **Chave do índice**: 256 bits aleatórios por repositório, criada no
   `repo init`, guardada em texto claro em `index.key` até a Fase 7 (sem
   DPAPI, para não impedir restauração noutra máquina). Ausente ou
   corrompida → erro claro; **nunca é recriada**.
3. **Dependências novas**: `fastcdc` 5.0.0 (MIT, versão fixada exata,
   teste golden de fronteiras) e `hmac` 0.13.0 (RustCrypto, MIT/Apache)
   com `sha2` 0.11.3 (já presente no lock). Ver justificativa abaixo.
4. **Coleta de lixo só simulada** (`repo gc --simular`): calcula o que os
   snapshots usam e lista o que sobra, com tamanhos. Nada é apagado; a
   coleta real é da Fase 10.
5. **Reaproveitar exige reler e comparar** o objeto existente; o índice
   do catálogo não decide nada.
6. **Tamanhos** escolhidos pela prova de conceito: 256 KiB / 1 MiB /
   4 MiB, fixos por repositório.
7. **Arquivos pequenos**: um objeto cada, sem packs (risco R39, Fase 9).

**Dependências (ADR-008).**
- `fastcdc` 5.0.0: implementação de referência do FastCDC 2020 em Rust,
  MIT, sem dependências obrigatórias (só `std`). Usamos apenas a função de
  corte (`cut_gear`), a escolha de máscaras e a tabela GEAR com semente;
  a leitura é nossa. Fixada com `=5.0.0` porque qualquer mudança no corte
  muda as fronteiras (repositórios existentes deixariam de reaproveitar);
  o teste golden falha se isso acontecer. Alternativa considerada:
  escrever o corte do zero — mais código próprio num ponto em que a
  referência publicada é verificável.
- `hmac` 0.13.0 + `sha2` 0.11.3 (RustCrypto, MIT/Apache-2.0): HMAC-SHA-256
  exigido pela especificação (REPOSITORY_FORMAT §4). Conferido com o vetor
  da RFC 4231 e com o `hmac` do Python.
- `cargo deny check`: advisories, bans, licenses e sources ok.

**Decisões de implementação.**
- A semente da tabela GEAR vem da chave (HMAC com domínio próprio):
  fronteiras diferentes por repositório (com a criptografia da Fase 7,
  tamanhos de pedaços não identificam conteúdo conhecido).
  *Nota de 2026-12-18:* essa avaliação não se manteve. A semente tem só
  64 bits e os tamanhos dos pedaços ficam visíveis; com texto conhecido a
  semente provavelmente pode ser recuperada (RISKS R43 e R140).
- Comparação byte a byte ao reaproveitar (não só o HMAC): detecta objeto
  trocado mesmo por quem tem a chave em texto claro nesta fase.
- Medidas só reais e no momento do backup (bytes lidos, objetos e bytes
  novos, objetos e bytes reaproveitados, duração); a verificação mostra
  totais medidos (soma lógica dos snapshots, conteúdo em uso, bytes no
  disco). Nenhuma porcentagem de economia.
- O índice de pedaços no catálogo é derivado (refeito dos manifests); é
  usado em relatórios, não para pular gravações (a conferência no
  repositório é obrigatória de qualquer forma; ver o custo medido em
  REPOSITORY_FORMAT §11.8).
- Coleta simulada **não lista nada** se algum snapshot não pôde ser lido
  por inteiro (commit ou manifest) ou se há journal sem resolução: nesse
  caso não se sabe o que ele usa. Objeto ausente num snapshot degradado
  não bloqueia (o manifest diz o que ele usa).

**Testes.** Ver TESTING.md §10 (Fase 6).

## ADR-017 --- Repositório cifrado: formato 3 (Fase 7, aceito)

**Contexto.** A Fase 7 pede criptografia do conteúdo e dos metadados do
repositório, senha com KDF forte, chave de recuperação, envelopamento de
chaves e compressão, com aceite: nada legível sem a senha; adulteração
detectada; troca de senha sem recifrar dados; restauração real.

**Escolha** (plano aprovado pelo usuário em 2026-12-05):
1. **Formato 3 só para repositórios novos** (REPOSITORY_FORMAT §12). Os
   formatos 1 e 2 continuam funcionando; sem migração nem comando de
   cópia nesta fase.
2. **AEAD XChaCha20-Poly1305** com nonce aleatório de 24 bytes por
   gravação (sem contador: nada a sincronizar entre processos nem a
   recuperar depois de uma queda). Auditoria de nonces na verificação
   completa.
3. **Argon2id** calibrado para ~1 s, mínimo 64 MiB / t=3 / p=1,
   parâmetros guardados no slot e limitados ao abrir.
4. **Chave de recuperação obrigatória**, mostrada uma vez e conferida
   (digitada de volta no console).
5. **"Lembrar neste computador" opcional** (DPAPI, fora do repositório),
   necessário para o monitor rodar sem pedir senha.
6. **Zstandard nível 3**, só quando reduz o tamanho.
7. **Rotação**: troca de senha real (só o slot); rotação da chave de
   dados só no formato (id de chave + teste), sem comando; a chave do
   índice nunca muda.
8. **Metadados cifrados** (nomes, caminhos, datas, tamanhos lógicos);
   tamanho de cada objeto e quantidades continuam visíveis (Fase 9).
9. **Dependências novas** (abaixo).
10. **Aviso mantido**: "não usar para dados importantes" até revisão
    profissional independente.
11. **Catálogo**: sem mudança de esquema (o catálogo já guardava
    `format_version`, usado contra rebaixamento).

**Dependências (ADR-008).** Criptografia só RustCrypto (MIT/Apache-2.0); versões
fixadas com `=`; `default-features = false` onde possível.
- `chacha20poly1305` =0.11.0 (`alloc`, `zeroize`): AEAD. Conferido com o
  vetor A.3.1 do draft XChaCha (IETF) e com o libsodium (PyNaCl).
- `argon2` =0.6.0 (`alloc`, `zeroize`): KDF da senha. Conferido com o
  libsodium (`crypto_pwhash`, Argon2id v19) nos mesmos parâmetros.
- `hkdf` =0.13.0 (com `sha2`, já presente): subchaves por finalidade e
  KEK da recuperação. Conferido com o caso 1 da RFC 5869.
- `zstd` =0.14.5 (MIT; `zstd-sys` compila a libzstd em C, licença
  BSD-3-Clause E BSD-2-Clause — a BSD-2 entrou no `deny.toml` como
  exceção nominal só para `zstd-sys`; é mais simples que a BSD-3 já
  aceita): compressão. Alternativas: `lz4_flex` (Rust puro, mas
  comprime bem menos texto) e `ruzstd` (só descompressão estável).
- `getrandom` (já presente): nonces, sais e chaves (`ProcessPrng`).
- `cargo deny check`: advisories, bans, licenses e sources ok.

**Decisões de implementação.**
- Chave mestra aleatória; a senha só abre o slot que a envelopa. Três
  chaves independentes no keyset (índice, metadados, dados[id]); a
  mestra só cifra o keyset, por subchave HKDF com rótulo próprio.
- O keyset autentica o cabeçalho (BLAKE3 do cabeçalho no contexto): o
  cabeçalho continua legível sem senha (para dizer "formato 3, peça a
  senha"), mas não pode ser alterado.
- Contexto AEAD de cada registro: tipo, id do repositório e nome lógico;
  o cabeçalho do envelope (versão, codec, id da chave) também é AAD.
- BLAKE3 externo mantido: separa "arquivo estragado" (sem chave) de
  "arquivo adulterado" (tag AEAD).
- Senha mínima de 10 caracteres (decisão tomada durante a noite com a
  autorização do usuário; ver relatório).
- Senha nunca por argumento nem variável de ambiente; `--senha-stdin`
  para scripts e testes. Prompts vão para a saída de erro.
- Segredos em memória em `Zeroizing`; `Debug` de chaves, keyset e
  credenciais nunca mostra bytes.
- Monitor: a CLI abre cada repositório cifrado uma vez (chave lembrada
  ou senha) e entrega ao monitor só a chave mestra, em memória.

**Revisão interna (agente independente, 2026-12-05).** Sem achado que
permita ler dados cifrados ou alterá-los sem detecção. Corrigidos:
(alta) cabeçalho formato 2 com **outro id** abria e recebia backups sem
cifra → recusa pela própria pasta (`keys\` ou registros cifrados), pelo
local no catálogo e pelo id no monitor; (média) a chave de recuperação
podia se perder se "lembrar" ou o catálogo falhassem depois de criar →
mostrada antes, falhas viram avisos, e novo comando `repo senha
nova-recuperacao`; (baixa) tetos do Argon2 de 4 GiB/t=64/p=16 para
1 GiB/t=16/p=4; `Debug` de `Unlock` mostrava a senha → oculto; leitura da
senha sem realocação. Documentados sem mudança: troca de senha não
revoga cópias antigas (R46); chave de recuperação no `--json`;
vazamentos por tamanho/deduplicação (R43). Não substitui a revisão
profissional (R45).

**Testes.** Ver TESTING.md (Fase 7).

## ADR-018 --- Cópia de sombra (VSS) para arquivos em uso (Fase 8, aceito)

**Contexto.** Arquivos abertos para escrita por outros programas (bancos
de dados, PST do Outlook, logs) ficavam fora do backup (`inUse`, R22) ou
com a versão anterior para sempre (R30). A Fase 8 pede integração VSS
quando suportada, tratamento de privilégios, snapshots consistentes e
fallback seguro.

**Escolha** (plano aprovado pelo usuário em 2026-12-05):
1. **Escopo só VSS e arquivos em uso.** Preservação de ACLs, streams
   alternativos e hard links (R24) e leitura do USN Journal (R31) ficam
   para fases próprias: cada um muda formato ou exige administrador por
   outro motivo.
2. **`IVssBackupComponents` declarada à mão** em
   `panda-fs-windows::vss`, chamando a `vssapi.dll` do Windows
   (`raw-dylib`, sem dependência nova). A interface não está nos
   metadados do Windows (é uma classe C++ abstrata em `vsbackup.h`), por
   isso a crate `windows` 0.62 não a oferece; PowerShell/WMI por fora
   daria menos controle e dependeria de outro programa. A tabela de
   métodos segue a ordem do `vsbackup.h` do Windows SDK 10.0.26100.0; só
   os métodos usados têm tipo. `unsafe` fica isolado nesse módulo.
3. **Privilégio:** o VSS só é usado quando o processo já roda como
   administrador (terminal elevado). Sem administrador nada é tentado.
   Um serviço com privilégio permanente (ADR-006) fica para a fase do
   agente em segundo plano (R47).
4. **`VSS_BT_COPY` com writers:** não mexe no histórico de backup de
   outros programas nem trunca logs; os writers (SQL Server, Exchange,
   registro...) congelam e gravam os dados num ponto consistente. Writer
   com falha não impede a cópia: vira aviso com o nome do programa no
   resultado, no monitor e na auditoria (R48).
5. **Cópia não persistente** (`VSS_CTX_BACKUP`): o Windows a apaga ao
   liberar o objeto, inclusive se o processo morrer; o `Drop` ainda pede
   a exclusão (`AbortBackup` + `DeleteSnapshots`).
6. **Formato do repositório não muda** (nem o esquema do catálogo): o
   "veio de cópia de sombra" fica no resultado e na auditoria do catálogo
   (`snapshot.vss`). Assim as versões anteriores continuam lendo os
   repositórios e o catálogo.
7. **Modos** (`--vss`, opção global da CLI): `auto` (padrão da CLI) usa
   quando possível e, sem VSS, faz o backup normal e diz por quê;
   `sempre` recusa sem gravar nada (`vss.not_elevated`,
   `vss.unsupported_volume`, `vss.busy`, `vss.no_space`, `vss.failed`);
   `nunca` não usa. A API do motor usa `Never` por padrão (quem chama
   escolhe).
8. **Monitor:** no modo `auto`, a cópia de sombra só é criada na nova
   tentativa de uma pasta que ficou com itens em uso ou que mudaram
   durante a leitura. Criar a cópia a cada ciclo congelaria os
   programas com writers a cada poucos segundos. Com `sempre`, todo
   ciclo usa a cópia (sem ela, o ciclo é erro da pasta). A nova tentativa
   só pede a cópia se ela ajudaria (itens em uso ou que mudaram durante a
   leitura; não acesso negado, erro de leitura nem arquivos excluídos das
   cópias pelo Windows).
9. **Monitor elevado com cópia de sombra pede confirmação** das pastas no
   console (adicionado depois da revisão): as pastas vêm do catálogo, que
   um programa sem privilégio do mesmo usuário consegue alterar. Sem
   console, recusa (`monitor.elevated_confirmation`); com `--vss nunca`,
   só mostra a lista e avisa (R51).

**Leitura pela cópia.** A pasta é listada e lida do caminho dela dentro
da cópia (`\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN\...`);
os caminhos gravados são os da pasta original. A pasta da cópia precisa
ter o mesmo ID de arquivo que a pasta conferida (senão:
`engine.source_replaced`, nada gravado). O repositório dentro da origem
é reconhecido também dentro da cópia (comparação do caminho mapeado, sem
maiúsculas). A conferência de identidade antes e depois continua na
pasta original.

**Arquivos que o Windows tira da cópia.** O Windows apaga das cópias de
sombra os arquivos de `FilesNotToSnapshot` (registro; ex.: `.ost`/`.oab`
do Outlook, caches do Office, Windows Update) e os que os writers
excluem. Cada pasta listada na cópia é comparada com a pasta original:
o que só existe na original é lido de lá; se estiver em uso, fica como
`inUse` com o detalhe "fora da cópia de sombra (o Windows exclui este
arquivo das cópias)". Nada some sem registro.

**Cópia apagada no meio.** O Windows apaga cópias de sombra quando falta
espaço para as diferenças. Antes de gravar o snapshot, o motor confere
que a cópia ainda existe; se não, nada é gravado (`vss.lost`).

**Consequências.** Arquivos em uso entram no backup e tudo vem do mesmo
instante (`changedDuringRead` deixa de acontecer). Exige administrador
(R47); usa o espaço de cópias de sombra do volume e congela writers por
alguns segundos (R50). Se o processo morre segurando a cópia, o Windows
só a apaga quando a coleta de clientes mortos do COM percebe (medido no
teste: ver TESTING.md).

**Revisão interna (agente independente, 2026-12-05).** A tabela de
métodos confere com o `vsbackup.h` (40 métodos, assinaturas, `bool` x
`BOOL`, layout de `VSS_SNAPSHOT_PROP`); tempo de vida COM sem liberação
dupla. Corrigidos: (alta) arquivos de `FilesNotToSnapshot` sumiam do
backup sem registro → listagem conferida com a pasta original; (alta)
cópia apagada pelo Windows no meio da leitura gravaria itens como
"sumidos" → conferência antes de gravar (`vss.lost`); (média) monitor
elevado lendo pastas de um catálogo alterável sem privilégio →
confirmação no console; (baixa) acesso negado depois da elevação virava
"rode como administrador" → falha com o código; status de writer ilegível
era descartado → aviso; `Cancel` só em tempo esgotado → em qualquer final
não concluído; `S_OK` final aceito; tempo esgotado de flush/hold →
`vss.busy`; `path_for` atravessava volume montado em pasta → recusa;
identidade da pasta ou caminho do repositório ilegíveis desligavam
conferências → erro; monitor criava cópia para acesso negado → só quando
ajuda; processo auxiliar do teste podia ficar órfão → morto sempre.
Documentados sem mudança: espera de até 10 min por etapa sem atender ao
Ctrl+C; `CoInitializeSecurity` vale para o processo inteiro (relevante
quando o app desktop usar VSS); a troca da pasta entre a conferência e a
cópia (ID diferente) não tem teste (exigiria interromper a criação da
cópia); a conferência da cópia antes de gravar é testada direto, não com
a cópia sumindo no meio de um backup. Visto nos testes de mutação: ao
apagar cópias mais novas, o Windows pode apagar as mais antigas do volume
(R53).

**Testes.** Ver TESTING.md (Fase 8).

## ADR-019 --- Destinos: cópias do repositório em pasta (Fase 9, aceito)

**Contexto.** A Fase 9 pede provedores de armazenamento (local,
removível, SMB/NAS, SFTP, S3) com envio retomável, verificação remota,
falhas de rede e commit por último. Um único backup num disco não protege
contra a perda desse disco.

**Opções.** (a) O backup gravar direto no destino (o repositório "mora"
na rede); (b) o backup grava no repositório local e o repositório é
**copiado** depois para cada destino; (c) formato próprio de envio
(pacotes). (a) deixaria o backup dependente da rede e exigiria rename
atômico e `fsync` confiáveis no SMB, o que não se pode presumir
(STORAGE_PROVIDERS §7); (c) exigiria formato novo e código de abertura
novo.

**Escolha** (plano aprovado pelo usuário em 2026-12-05, 9 decisões):
1. Fase 9 dividida: **9** = pasta (disco local, removível, SMB); **9b** =
   SFTP; **9c** = S3 compatível. Cada uma com aprovação própria.
2. **(b)**: um destino é uma **cópia** byte a byte do repositório, sem
   formato novo (REPOSITORY_FORMAT §13); o backup nunca grava no destino.
3. Repositórios sem criptografia (formatos 1/2) recusados em pasta de
   rede; em disco removível são aceitos com o aviso de sem criptografia.
4. Cadastrar o destino é o consentimento para usar a rede; o envio só
   acontece por comando (`destino enviar`). Envio automático depois do
   backup fica para a fase do agente.
5. SMB usa o login do Windows; nenhuma senha de compartilhamento é
   guardada.
6. Na cópia, só os temporários do próprio envio (`tmp\*.panda-envio.tmp`)
   podem ser apagados. Nada mais é apagado nem sobrescrito (exceto as
   fatias de chave, que são substituídas).
7. Snapshots que só existem na cópia são mantidos; o envio só acrescenta
   e avisa.
8. Nenhuma dependência nova (`windows-sys`, `blake3`, `uuid` já existiam).
9. SMB testado de verdade via `\\localhost\C$` (exige administrador: CI;
   localmente pelo UAC).

**Contrato** (`panda-storage::StorageProvider`): `check`, `create_root`,
`lock`, `list`, `list_root`, `list_dirs`, `ensure_dir`, `head`, `get`
(com limite), `put_new` (nunca sobrescreve: `Created`/`AlreadyIdentical`/
`Conflict`), `put_replace` (só fatias de chave), `clean_temp` (só o
sufixo próprio). **Sem apagar** no contrato (a coleta de lixo é da
Fase 10). Suíte de conformidade comum (`panda_storage::conformance::run`)
que SFTP e S3 terão de passar.

**Consequências.**
- O original e a cópia ocupam o mesmo espaço; a cópia só fica em dia
  quando alguém roda o envio (até o agente).
- O envio não precisa da senha (os arquivos vão como estão, cifrados);
  a conferência completa e a restauração da cópia precisam.
- O catálogo guarda o destino e o resultado do último envio (esquema v7);
  abrir a cópia como repositório é recusado enquanto ela estiver
  cadastrada (o catálogo mudaria o local do repositório).
- Leitura de volta pode vir do cache do cliente SMB, não do disco do
  servidor (R54); a conferência completa relê pela rede, mas o mesmo
  vale para ela.

**Aprovação** (usuário, 2026-12-05), com 5 decisões tomadas na
implementação: (1) flush e releitura de cada arquivo no envio (mais
seguro; ~5× mais lento que uma cópia simples no HDD; otimização em lote
fica para depois); (2) o envio confia no tamanho do que já está na
cópia, quem relê tudo é `destino verificar` (R59); (3) item estranho nas
pastas de dados retém os commits; (4) marca de identidade temporária
(`tmp\<uuid>.panda-identidade`) para reconhecer a mesma pasta por outro
nome; (5) o repositório só pelo caminho registrado no catálogo.

**Testes.** Ver TESTING.md (Fase 9).

## ADR-020 --- Destino SFTP (Fase 9b, aceito)

**Contexto.** A Fase 9b acrescenta servidor SFTP aos destinos de cópia
(ADR-019): mesma cópia byte a byte, mesmo contrato `StorageProvider`,
mesma suíte de conformidade. Diferente da pasta, o SFTP exige
autenticação, conferência da identidade do servidor e operações de rede
que podem cair no meio.

**Opções (biblioteca).** (a) `ssh2` (libssh2 em C, com OpenSSL);
(b) `russh` + `russh-sftp` (Rust puro). Spike contra um `sshd` real
(`spikes/sftp-ssh2`, `spikes/sftp-russh`): o `ssh2` não expõe
`posix-rename@openssh.com` sem FFI `unsafe` própria (o rename dele com
`OVERWRITE` não é a extensão) e compila C por ~10 min; o `russh` passou
em todos os critérios (chave do servidor, chave ed25519 e senha,
`fsync@openssh.com`, criação exclusiva, rename que não sobrescreve,
`posix-rename`, queda da conexão vira erro em segundos).

**Escolha** (plano aprovado pelo usuário em 2026-12-05, 8 decisões):
1. `russh =0.66.1` (sem as features padrão; `ring` para a criptografia,
   sem o `aws-lc`, que exige cmake/nasm; `key-encryption` para chave SSH
   com frase) + `russh-sftp =4.0.0` + `tokio` (uma runtime de 1 thread
   dentro do provider; a API do contrato continua síncrona). Licença ISC
   do `ring`/`untrusted` aceita como exceção nomeada no `deny.toml`.
2. Autenticação por **chave SSH** (ed25519, com ou sem frase) ou
   **senha**. A senha (ou a frase) fica protegida por DPAPI (usuário
   atual) num arquivo fora do catálogo (`keys\destino-<id>.segredo`,
   DATABASE §8.12); nunca em catálogo, logs, mensagens ou argumentos.
   Sem `ssh-agent`.
3. **Chave do servidor**: na primeira conexão a impressão SHA256 é
   mostrada e só "sim" (ou `--impressao` igual) confirma; ela fica no
   catálogo. Chave diferente depois: tudo recusado
   (`destination.host_key_changed`) até `destino confiar`, que mostra a
   anterior e a nova e pede confirmação de novo.
4. Servidor sem `fsync@openssh.com` **e** `posix-rename@openssh.com`
   recusado no cadastro (`destination.server_unsupported`). Além de
   anunciadas, as duas são provadas de verdade no cadastro e no começo de
   cada envio: rename comum **não** sobrescreve e `posix-rename`
   substitui (`check_capabilities`).
5. **Reserva com prazo** em vez do lock por handle: arquivo `repo.lock`
   criado com exclusividade, renovado a cada 30 s, abandonado depois de
   10 min sem renovação **pela hora do servidor** (REPOSITORY_FORMAT
   §13.6). Quem perde a reserva (ficou parado mais que o prazo e outro
   assumiu) não publica mais nada.
6. Testes contra servidores reais: OpenSSH no WSL (Ubuntu) local e
   OpenSSH Server do Windows no CI (obrigatórios lá:
   `PANDA_REQUIRE_SFTP_TESTS=1`); quedas reais por um proxy TCP que corta
   ou "engole" a conexão.
7. Demonstração no servidor de produção do usuário só se ele pedir.
8. Fora desta fase: envio automático, S3, `ssh-agent`, otimização de
   velocidade.

**Gravação de cada arquivo** (`put_new`): `tmp/<uuid>.panda-envio.tmp`
criado com exclusividade → dados → `fsync@openssh.com` → releitura
conferida (BLAKE3) → `SSH_FXP_RENAME` para o nome final (o OpenSSH
**não** sobrescreve: nome já existente = conferir se é idêntico) →
tamanho do nome final conferido. Fatias de chave (`put_replace`):
`posix-rename` sobre a anterior, depois de conferido o temporário.
Links simbólicos no caminho (inclusive a própria raiz, resolvida pelo
`realpath` do servidor) são recusados.

**Conferência completa e restauração de uma cópia SFTP**: a cópia é
**baixada** para uma pasta local (`--baixar-em`) com as mesmas regras do
envio, ao contrário (cada arquivo conferido sem chave antes de ser
gravado; commits por último e só se nada antes deu problema; retomável)
e aberta de lá. Nada é decifrado nem aberto direto no servidor.

**Consequências.**
- A conferência completa e a restauração de uma cópia SFTP ocupam, no
  disco local, o tamanho da cópia, e levam o tempo de baixá-la.
- Quedas: a conexão tem keepalive (15 s, 4 sem resposta) e cada pedido
  tem limite de 60 s; queda = `destination.unavailable`, o envio é
  interrompido e o próximo continua de onde parou (temporários parciais
  apagados).
- A mesma pasta física alcançada por **nomes de servidor diferentes**
  (IP × nome, dois apelidos) ou por link que o servidor não resolve (o
  `realpath` do OpenSSH do Windows não resolve links) é reconhecida pela
  **marca do destino** gravada no servidor no cadastro
  (`tmp/<id>.panda-destino`, REPOSITORY_FORMAT §13.6), além de servidor +
  porta + caminho canônico.
- Revisão independente da fase (2026-12-05) corrigida: conferência
  completa sempre relê o servidor; download nunca substitui chave local
  diferente; snapshots sem arquivo apontados ao abrir a pasta baixada;
  renovação da reserva só muda a data (`SETSTAT`) e é esperada ao
  liberar; identidade do computador = nome + `MachineGuid`; `put_replace`
  relê a reserva antes; leituras também recusam link no caminho.
- A trava "abrir a cópia como repositório" (ADR-019) vale para pastas;
  a cópia SFTP nunca é aberta direto. Uma pasta baixada é um repositório
  completo: aberta como repositório (sem `--copia`), ela passa a ser o
  local do repositório no catálogo, como qualquer repositório movido.
- Chaves SSH do usuário só ed25519: a feature `key-rsa` puxaria a crate
  `rsa`, que tem alerta sem correção (RUSTSEC-2023-0071).

**Aceite.** Fase 9b aprovada pelo usuário em 2026-12-06, com as decisões
do relatório final: exceção ISC (`ring`/`untrusted`); conferência
completa e restauração de SFTP só baixando a cópia; chaves SSH só
ed25519; reserva de processo morto neste computador assumida na hora;
pasta baixada aberta como repositório vira o local dele (R65); marca do
destino no servidor (REPOSITORY_FORMAT §13.6); recusa de servidor sem
capacidades sem teste de mutação (M13); ramo `fase9b-wip` unido ao
`main`.

**Testes.** Ver TESTING.md (Fase 9b).

## ADR-021 --- Destino S3 compatível (Fase 9c, aceito)

**Contexto.** A Fase 9c acrescenta bucket S3 (AWS, Cloudflare R2 e
compatíveis) aos destinos de cópia (ADR-019/020): mesma cópia byte a
byte, mesmo contrato `StorageProvider`, mesma suíte de conformidade. No
S3 não há pasta, rename nem lock: a gravação segura depende de
**gravações condicionais** (`If-None-Match: *` = só cria se não existe;
`If-Match: <etag>` = só substitui a versão lida), que nem todo servidor
compatível respeita.

**Opções (biblioteca).** (a) `aws-sdk-s3`; (b) `object_store`;
(c) `ureq` 3 + assinatura SigV4 própria. Spike contra SeaweedFS 4.56 e
Garage 2.6.0 de verdade (`spikes/s3-*`): as três fazem PUT condicional,
checksum SHA-256, listagem e recusam certificado vencido. `aws-sdk-s3`:
140 crates, assíncrona; `object_store`: 128 crates, assíncrona, puxa
`aws-lc-sys` (C, cmake/nasm); `ureq`: **42 crates**, síncrona (combina
com o contrato), TLS por `rustls` com o mesmo `ring` já usado pelo SSH e
os certificados do Windows (`rustls-platform-verifier`). A SigV4 própria
(~150 linhas) passa nos vetores oficiais da AWS (get-vanilla, GetObject
com Range, ListObjects). O Garage **aceita e ignora** as duas condições
(grava por cima, devolve 200): prova de que a conferência no cadastro é
indispensável.

**Escolha** (plano aprovado pelo usuário em 2026-12-06, 11 decisões):
1. `ureq =3.6.0` (sem features padrão; `rustls-no-provider` +
   `platform-verifier`), `rustls 0.23` com o provedor `ring`, SigV4
   própria (`hmac` + `sha2`, já no projeto). Sem SDK. Licença ISC do
   `rustls-webpki` (validação de certificados) aceita como exceção
   nomeada no `deny.toml`, como a do `ring` (ADR-020).
2. **Gravações condicionais obrigatórias e provadas**: no cadastro e no
   começo de cada envio (`check_capabilities`), num objeto de prova
   (`tmp/s3-prova.panda-envio.tmp`): `If-None-Match: *` sobre objeto
   existente tem de dar 412; `If-Match` com versão errada, 412; com a
   certa, substituir; e a releitura tem de devolver o gravado. Falhou =
   `destination.server_unsupported` (Garage, B2 e GCS ficam de fora).
3. **Nada é apagado no S3**, nunca (nenhum `DELETE` no código): a
   reserva é regravada como "livre" ao liberar; não há temporários; o
   objeto de prova e a marca do destino ficam. Basta uma chave com
   `GetObject`, `PutObject` e `ListBucket`; versionamento do bucket
   recomendado (SECURITY §8.3).
4. Access Key ID no catálogo (não é segredo); o segredo com DPAPI fora
   dele (`keys\destino-<id>.segredo`, como na 9b). O segredo nunca
   trafega: só assina (HMAC) cada pedido.
5. HTTPS obrigatório (HTTP só para `127.0.0.1`/`localhost`, testes),
   certificados do Windows. Endereço `https://servidor[:porta]/bucket[/pasta]`
   + região; bucket no caminho ou no subdomínio (automático: subdomínio
   em `*.amazonaws.com`, caminho nos demais; `--enderecamento` força).
6. Releitura de cada objeto depois do PUT (BLAKE3, como pasta e SFTP) e
   `x-amz-checksum-sha256` em todo PUT (o servidor que o suporta recusa
   corpo corrompido no caminho). Custo: cada objeto é baixado uma vez
   depois de enviado (tráfego de saída e GETs cobrados pelo serviço; R66).
7. Até 3 novas tentativas (0,5 s, 1 s, 2 s) só para 500/502/503/504 e só
   em pedido seguro de repetir (leitura, listagem, PUT `If-None-Match`);
   nunca em `If-Match` (a versão pode já ter mudado).
8. Testes contra servidores reais: SeaweedFS (WSL local; Windows no CI,
   obrigatório), Garage no WSL como o servidor que ignora condições
   (só local), porta HTTPS com certificado autoassinado, proxy TCP para
   quedas e para provar que nenhum `DELETE` sai. Binários oficiais com
   SHA-256 fixado. Sem MinIO.
9. AWS/R2 de verdade só se o usuário pedir.
10. Migração 0009 `destination_s3`; REPOSITORY_FORMAT §13.7.
11. Fora desta fase: multipart (arquivo de até 256 MiB vai num PUT
    só), Object Lock, adaptadores por provedor, envio automático,
    paralelismo.

**Gravação de cada arquivo** (`put_new`): PUT `If-None-Match: *` (com
`x-amz-checksum-sha256`) → 412 = já existe: igual = envio retomado,
diferente = `destination.conflict`, nada sobrescrito → releitura
(BLAKE3). Releitura que não confere: o objeto recém-criado é regravado
vazio (CAS na versão gravada agora) e o envio seguinte o substitui
(nenhum arquivo do repositório tem 0 bytes; vazio nunca é "já enviado"). Fatias de chave (`put_replace`): reserva relida, HEAD (etag),
PUT `If-Match` (412 = outro mexeu = `destination.busy`), releitura. O
PUT do S3 é atômico: não há objeto pela metade com o nome final.

**Reserva** (REPOSITORY_FORMAT §13.7): objeto `repo.lock` criado com
`If-None-Match` (ou tomado com `If-Match` se livre ou abandonado),
renovado a cada 30 s reescrevendo-o com `If-Match` (contador de
renovações, porque o ETag do mesmo conteúdo seria o mesmo), abandonado
depois de 10 min sem renovação pela **hora do servidor** (`Date` menos
`Last-Modified` da mesma resposta) ou, neste computador, quando o
processo dono morreu. Renovação que falha: relê; ainda é sua = segue;
de outro = perdida, nada mais é publicado. Sem confirmação há metade do
prazo (computador suspenso, rede fora): o dono para de publicar.

**Consequências.**
- Como no SFTP, conferência completa e restauração **baixam** a cópia
  (`--baixar-em`); nada é decifrado no servidor.
- Sem multipart, cada arquivo vai num PUT só; os arquivos do repositório
  têm no máximo 256 MiB (pedaços de até 8 MiB, manifests limitados).
  Uma queda no meio perde só aquele arquivo (o próximo envio reenvia).
- Sem pastas no S3: `create_root`, `ensure_dir` e `clean_temp` não fazem
  nada; a conformidade pula as asserções de pasta vazia
  (`has_directories() == false`).
- Objetos que sobram por conta da regra "nunca apagar": `repo.lock`
  livre, `tmp/s3-prova.panda-envio.tmp` e a marca do destino (bytes).
- `rustls` marca o provedor `ring` como obsoleto desde 0.23.48 ("sem
  algoritmos pós-quânticos"); usado com `#[allow(deprecated)]` para não
  trazer `aws-lc-rs` (C, cmake/nasm). Troca prevista quando o `ring`
  sair ou o pós-quântico for exigido (R67).

- Revisão independente (2026-12-06, revisor sem o contexto da
  implementação, lendo o commit): nenhum achado alto; 2 médios corrigidos
  com teste — objeto reprovado na releitura ficava no bucket e o envio
  seguinte o aceitava pelo tamanho (agora isolado vazio e substituído);
  uma falha passageira na renovação derrubava a reserva (agora relê e
  segue) — e baixos corrigidos: prazo local da reserva (suspensão), porta
  padrão escrita quebrava a assinatura, corpo acima do limite sem tamanho
  declarado virava "indisponível", 408/429, marcador de listagem repetido,
  resposta de listagem em outra forma, `Date` ausente, prova das
  condições no cadastro agora com a reserva.

**Testes.** Ver TESTING.md (Fase 9c).

## ADR-022 --- Retenção e coleta de lixo (Fase 10, aceito)

**Contexto.** Até a Fase 9c nada era apagado do repositório: snapshots
só se acumulavam e objetos de backups interrompidos ficavam órfãos para
sempre. A Fase 10 precisa remover snapshots antigos e liberar espaço
**sem nunca** apagar um pedaço que um snapshot restante usa (CLAUDE.md:
a deduplicação não pode permitir que a coleta remova blocos ainda
referenciados), inclusive com backup, monitor ou envio para cópia
rodando, e com queda do processo no meio.

**Opções.** (a) Marca de remoção gravada no repositório (arquivo
`forget\<id>`, formato novo) — sobrevive à perda do catálogo, mas muda o
formato (versão nova, rollback mais difícil, compatibilidade das
cópias); (b) marca só no catálogo, repositório inalterado — o formato
não muda e a versão anterior continua lendo tudo; perder o catálogo só
perde marcas (nada é removido: lado seguro). (c) Remover na hora, sem
prazo — simples, mas um engano não tem volta.

**Escolha** (plano aprovado pelo usuário em 2026-12-06, 7 decisões):
1. Marca **só no catálogo** (`snapshot_removals`, migração 0010); o
   formato do repositório não muda (nenhum arquivo novo, nenhum campo).
2. Período de segurança: padrão 7 dias, configurável, mínimo 1 dia,
   **sem atalho** (nem para testes da CLI: o teste cria a marca "no
   passado" pelo motor). Até o prazo, a marca pode ser desfeita e o
   snapshot continua íntegro e restaurável.
3. As regras nunca marcam o mais recente de cada pasta de origem; a
   marca manual dele exige `--incluir-mais-recente`.
4. Snapshots `degraded` (e com data ilegível) nunca são marcados por
   regra.
5. Cópias (pasta, SFTP, S3) **não são podadas**; o envio e a conferência
   avisam quantos snapshots removidos aqui continuam lá (R70).
6. Só CLI nesta fase (`repo retencao definir/mostrar/previa/aplicar`,
   `repo esquecer [--desfazer]`, `repo gc [--simular]`); automação na
   fase do agente, interface na Fase 12.
7. Nenhuma dependência nova (`time`, já no workspace, passa a ser usada
   pelo motor e pela CLI).

**Regras** (estilo restic): por pasta de origem, do mais novo para o
mais antigo; `últimos N`; `diários/semanais/mensais/anuais N` = o mais
recente de cada um dos N últimos dias/semanas ISO/meses/anos **com
backup**, no fuso atual do Windows; `dentro de N dias` = feitos a partir
de agora − N dias. Fica se qualquer regra mantém.

**Protocolo da coleta** (REPOSITORY_FORMAT §14), sob o lock:
1. Confere tudo antes de apagar qualquer coisa: nomes de commit
   estranhos, operação interrompida sem resolução ou snapshot restante
   ilegível = `repo.gc_blocked`, **nada** apagado.
2. Referências = todos os objetos e manifests dos snapshots que **ficam**
   (lidos e conferidos).
3. Apaga os registros de commit dos que saem (um a um).
4. Relista os commits: têm de ser exatamente os que ficam; senão para.
5. Apaga objetos e manifests fora das referências (só nomes no padrão).
6. Catálogo: `finish_removals` e reconstrução da história e do índice.

Commit primeiro: uma queda depois do passo 3 deixa só dados sem dono
(nunca um commit sem dados); a coleta seguinte termina. Queda entre o
repositório e o catálogo: a sincronização ao abrir vê "commit ausente
com marca" e conclui a remoção (sem a marca, continuaria `degraded`).

**Consequências.**
- Concorrência: backup e coleta são exclusivos pelo lock do repositório;
  o monitor que encontra o repositório ocupado só adia o ciclo; o envio
  para cópia (sem lock) não envia commit que sumiu (não consegue lê-lo).
- Depois de remover, a história de versões e o índice de pedaços do
  repositório são refeitos por inteiro (a história guarda diferenças
  entre snapshots seguidos; R73). Se a reconstrução falhar, a coleta
  continua feita e a abertura seguinte refaz.
- Rollback: o binário da 9c recusa o catálogo v10; o repositório
  continua legível por ele (formato igual); com o catálogo pré-v10, os
  removidos aparecem como sem commit (R71, REPOSITORY_FORMAT §14.6).

- Revisão independente (2026-12-06, revisor sem o contexto da
  implementação, lendo o commit): o núcleo da coleta foi considerado
  correto (nenhum caminho apaga dado de snapshot que fica). Achados
  corrigidos, cada um com teste e mutação (TESTING.md): **alto** —
  desfazer a marca só no catálogo podia dizer "fica" para um snapshot já
  apagado ou correr junto com a coleta (agora abre o repositório, com o
  lock, e recusa se ele sumiu; filtra pelo repositório); **médios** —
  data no futuro roubava a proteção do mais recente (`FutureDate`); a
  última cópia íntegra podia sair quando o mais recente estava
  danificado, inclusive por marca antiga (`NewestIntact`, reavaliado na
  coleta, marcas retidas); a sincronização concluía remoção de marcado
  sumido antes do prazo (agora `degraded`); erro depois de apagar dizia
  "nada foi apagado" e perdia o que saiu (`repo.gc_interrupted`); uma
  cópia aberta por outro caminho podia ser podada (coleta recusada se o
  repositório existe nos dois lugares; resto em R75). **Baixos** —
  auditoria com erro ignorado na CLI; prévia e coleta listando nomes
  estranhos diferente; pasta com nome de objeto travava a coleta; fuso
  sem o horário de verão histórico (agora fuso dinâmico do Windows);
  data de recurso "1970" num prazo (agora erro). Ficaram documentados:
  `now` é parâmetro do motor (a CLI e o futuro agente passam o relógio
  real); linhas unidas pelo rótulo quando faltam identidade e caminho
  (Fase 5); relógio atrasado (R72).

- Aprovado pelo usuário em 2026-12-06, junto com as decisões do
  relatório final: `--desfazer` pede a senha (abre o repositório);
  proteções do último íntegro, de datas no futuro (tolerância de 10
  minutos) e marcas retidas na coleta; `repo gc` sem `--simular` apaga
  (JSON do `--simular` compatível, com campos novos); R75 fica com a
  proteção parcial (opção A: coleta recusada quando o local antigo ainda
  tem o mesmo repositório); horário de verão de cada ano também na
  exibição das datas.

**Testes.** Ver TESTING.md (Fase 10).

## ADR-023 --- Atividade suspeita, pausa, congelamento e alarme do repositório (Fase 11, aceito)

**Contexto.** Um ataque que cifra a pasta monitorada vira, minutos
depois, um backup "novo" cheio de lixo; com retenção ligada, os backups
bons poderiam sair com o tempo, e um ataque que apaga arquivos do
repositório local poderia passar despercebido até a restauração. A Fase
11 pede detecção de anomalias, pausa segura, proteção do repositório e
auditoria/alertas, sem declarar "ransomware detectado" sem evidência e
tratando falsos positivos.

**Opções.** (a) Sinais medidos no próprio backup (amostras do que já é
lido) — sem E/S extra, só na pasta monitorada; (b) leitura extra de
arquivos ou hooks no sistema (minifiltro) — exige driver/serviço, fora
do escopo; (c) só volume de mudanças — muitos falsos positivos (build,
descompactar, renomear fotos). Para o repositório: (a) vigiar a pasta e
conferir o que muda; (b) conferir tudo periodicamente — caro.

**Escolha** (plano aprovado pelo usuário em 2026-12-06, 10 decisões):
1. Divisão: **11** = detecção, pausa, congelamento, alarme do
   repositório, auditoria/alertas; **11b** = imutabilidade remota (S3
   versionamento/Object Lock + credencial sem apagar, em servidor real);
   **fase "Agente"** antes da 12 (serviço Windows com identidade própria
   dona do repositório, início automático, bandeja, agendas, alertas do
   Windows); **USN + R24** antes da 13.
2. O snapshot do ciclo suspeito é **gravado e marcado** (nada se perde;
   ele mostra o estado atacado e o anterior continua lá).
3. Pausa **só a pasta** suspeita (as outras seguem).
4. **Congela** retenção e coleta do **repositório inteiro** enquanto
   houver alerta aberto.
5. O envio para cópias **continua** (as cópias já recebem tudo e não são
   podadas, R70).
6. Limites padrão ≈ 20 arquivos **e** 10% dos lidos; bilhete em 5+
   pastas; qualquer adulteração do repositório. Sensibilidade e exceções
   por pasta.
7. Resolver exige **abrir o repositório** (senha ou chave lembrada).
8. Exportação da auditoria **sem caminhos** por padrão
   (`--com-caminhos` inclui).
9. Alarme do repositório **só com o monitor rodando** (além da
   sincronização em toda abertura).
10. Migração 0011, sem dependências novas, branch `fase11-wip`.

**Implementação.** `panda-engine::activity` (amostragem pelo `Sampler`
durante a captura, sinais, `assess`); `panda-engine::security`
(registrar/resolver alertas, `refuse_if_frozen`, retomar); catálogo
v11 (DATABASE §8.15); monitor: pausa relida a cada 5 s e no início de
cada ciclo, alerta + pausa + fechamento do ciclo numa transação (ponto
de queda `AlertRecorded`), vigia da pasta do repositório; retenção:
`KeepRule::Suspect` (mantido sem contar; nunca "o mais recente"/"último
íntegro"); `Repository::check_object_file`; CLI `seguranca`,
`auditoria`, `monitor pausar|retomar`. Formato do repositório
**inalterado**.

**Desvios do plano (para confirmar).**
- **Pausa não grava lacuna** (nem refaz `monitor_gaps`): os avisos
  continuam na fila durante a pausa, então nada deixa de ser visto; a
  lacuna continua significando "período em que mudanças podem não ter
  sido vistas".
- **Bilhete de resgate só corrobora**: árvores legítimas (ex.:
  `node_modules`, com o mesmo `LICENSE` em centenas de pastas, ou um
  `desktop.ini` igual em cada pasta) abririam alerta sozinhas.
- `serde_json` passou de dependência de teste para dependência normal do
  `panda-engine` (resumo JSON do alerta); já é dependência do workspace,
  nenhum crate novo. `panda-crypto` virou dependência **de teste** do
  motor e do monitor (cifragem real no laboratório).
- Comportamento da Fase 10 muda num caso: um snapshot íntegro que passa
  a ter problema agora **abre alerta e congela a coleta**; o teste da
  Fase 10 que exercitava isso resolve o alerta antes de coletar.

**Consequências.** Nenhum ataque é "detectado com certeza": o texto é
"atividade suspeita" com contagens e exemplos. Um ataque abaixo dos
limites, lento, ou que poupa as partes amostradas passa (RISKS
R76–R78); a defesa para isso é a retenção longa + cópias (e na 11b a
imutabilidade). Malware com os direitos do usuário pode apagar o
repositório local e o catálogo (R79) ou capturar a senha digitada
(R80); a cópia remota imutável (11b) e o agente com identidade própria
tratam isso. Pastas de build e cofres cifrados do próprio usuário
precisam de exceção (R81).

**Revisão independente** (2026-12-06, revisor sem o contexto da
implementação, lendo o diff): 10 achados, todos tratados.
1. `seguranca resolver` podia fechar dano novo achado **na mesma
   abertura** sem o usuário ver → recusado (`security.alert_changed`); a
   abertura mostra o dano novo; o resumo do alerta passa a contar tudo o
   que ele juntou; o limite de evidências vale depois de tirar as já
   conhecidas.
2. Alerta de repositório gravado **depois** da mudança para `degraded`:
   uma queda no meio perdia o alerta para sempre → agora o alerta é
   gravado antes (queda no meio = próxima abertura acha de novo e junta).
3. "Exige senha" não vale para repositório **sem criptografia** nem com
   **chave lembrada**: comportamento da decisão 7 ("senha ou chave
   lembrada"); documentado (RISKS R79) e listado para confirmação.
4. `monitor remove` tirava a pausa do alerta sem senha → recusado
   (`security.alert_pause`); retomar só desfaz a pausa que foi conferida
   (uma pausa por alerta gravada no meio-tempo fica).
5. Erro passageiro de leitura (pasta de rede, arquivo preso) virava
   "objeto ausente" → snapshot rebaixado e alerta permanentes → agora é
   `io.unreadable_now` e a sincronização mantém o estado. E as gravações
   do próprio monitor (avisos "alterado" de arquivos novos e da pasta de
   prefixo) faziam uma abertura extra a cada ciclo → ignoradas por 2 s
   depois do ciclo (sumiço e renomeação nunca são ignorados).
6. Queda entre o commit do snapshot atacado e o alerta deixava esse
   snapshot sem marca → o alerta guarda o commit do snapshot-base, e os
   snapshots da pasta entre o base e o do alerta também são suspeitos.
7. Repositório que deixa de abrir (cabeçalho, `keys\` apagados) não
   avisava → após 3 tentativas seguidas, alerta de repositório; `keys\`,
   o cabeçalho e `index.key` passam a ser vigiados.
8. A exportação da auditoria vazava parte de caminhos com vírgula, `;`
   ou parênteses no nome → o caminho vai até aspas, fim de linha ou
   ` chave=`; `//servidor/...` também.
9. Falsos positivos: arquivo relido com o **mesmo conteúdo** (só a data
   mudou) era medido → não é mais; tipo com assinatura válida
   (`x.log.gz`) contava como extensão nova → não conta; arquivos sumidos
   das exceções contavam → não contam.
10. `seguranca status --json` saía 0 com alerta aberto → sai 2;
    `resolver --ataque` num alerta de repositório falava em pasta pausada
    → mensagem própria.

**Rollback.** Catálogo: cópia `catalog-v10-pre-v11-….db` (DATABASE
§8.15; perder os alertas tira a proteção dos snapshots suspeitos —
resolver antes). Repositório: sem mudança de formato.

**Testes.** Ver TESTING.md (Fase 11).

## ADRs pendentes

-   Limites de concorrência.
-   Política de suporte a NTFS, ReFS e volumes removíveis.

Cada decisão deve conter contexto, opções, escolha, consequências e
testes.

## ADR-024 --- Destino S3 imutável (Fase 11b, aceito)

**Contexto.** Malware com os direitos do usuário pode apagar ou cifrar o
repositório local e o catálogo (R79) e usar a chave S3 guardada (DPAPI)
para estragar a cópia remota (R57, R61). A Fase 11b pede que uma
credencial do computador atacado **não consiga apagar nem sobrescrever**
o que já foi enviado dentro do prazo, e que a restauração a partir do
remoto funcione depois de "perder" o local.

**Opções.** (a) Só recomendar versionamento + chave sem `DeleteObject`
(já feito na 9c): o app não sabe se está protegido; (b) o app configurar
o bucket (versionamento, Object Lock): exigiria uma credencial com poder
de mudar o bucket no computador atacado — o oposto do objetivo; (c) o
dono do bucket configura versionamento + Object Lock com retenção
padrão, e o app **prova** a trava no cadastro e **confere** cada objeto
enviado. Ler a configuração do bucket (`GET ?object-lock`) exige outra
permissão (o SeaweedFS responde 403 à chave do app): a prova é feita
por objeto.

**Escolha** (plano aprovado pelo usuário em 2026-12-07; implementação
aprovada em 2026-12-07 com as 11 decisões do relatório final, seguindo
as recomendações — inclusive a extensão de **todas** as versões, R87):
1. Imutabilidade só **no cadastro** (`destino adicionar --s3 …
   --imutavel-dias N`) e só em pasta **vazia** do bucket
   (`destination.lock_needs_empty`): o que já estivesse lá não tem a trava
   provada.
2. **Prova por objeto**: no cadastro, um objeto de prova novo em `tmp/`
   (`If-None-Match`) precisa voltar com `x-amz-object-lock-mode`
   (COMPLIANCE ou GOVERNANCE) e `x-amz-object-lock-retain-until-date` ≥
   agora + N dias − 1 h; apagar essa versão (`DELETE ?versionId`) precisa
   ser recusado; a versão é relida; a trava dela é estendida em 1 dia e
   conferida. Em cada envio, a releitura de **cada** objeto confere as
   mesmas duas informações (`destination.not_immutable`, fatal: o envio
   para e nenhum snapshot é publicado).
3. **Extensão da trava** (essencial): os blocos são endereçados por
   conteúdo e enviados uma vez só; os snapshots novos continuam usando
   os antigos, cuja trava venceria N dias depois do primeiro envio. A
   chave do app precisa de `s3:PutObjectRetention` (o servidor só deixa
   **aumentar**). O catálogo guarda `renewed_until` (menor retenção
   garantida de toda a cópia); se ela ficar a menos de N/2 dias, o envio
   estende a trava de todas as versões (fora `tmp/` e a reserva) para
   agora + 1,5 × N. Falhar nisso = `destination.lock_not_renewed`
   (envio dado como falho, os arquivos ficam).
4. Chave que consegue criar **marca de exclusão** (DELETE sem versão):
   **aviso** (cadastro, `destino listar`), não recusa. As versões
   travadas continuam; `destino historico` mostra e `--em` lê a cópia de
   antes.
5. **GOVERNANCE** aceito com aviso, **desde que a chave do app não
   consiga contornar** (a prova tenta apagar a versão com
   `x-amz-bypass-governance-retention: true`; se apagar, o cadastro é
   recusado); COMPLIANCE recomendado. Destino provado em COMPLIANCE
   recusa objeto que volte em GOVERNANCE.
6. Leitura num ponto no tempo: `destino baixar … --em DATA` e `restore
   --copia … --em DATA` (só leitura; envio com `--em` é recusado);
   `destino historico` mostra, por minuto, o que apareceu, foi gravado
   por cima ou apagado, e sugere a data de um segundo antes da primeira
   alteração de fora.
7. Validação em serviço real (AWS S3, R2, B2): **pendente** — depende de
   uma conta do usuário. Testado no SeaweedFS (Object Lock real, os dois
   modos), mesmo método da 9c. *Nota de 2026-12-18:* AWS S3 validado em
   2026-12-12 (TESTING §29, RISKS R89); R2 e B2 continuam sem validação.
8. Exceção à regra "nunca apaga nada no S3" (9c): no cadastro imutável,
   o app manda dois `DELETE`, **só no próprio objeto de prova** (um com
   versão, que precisa ser recusado; um sem, que diz se a chave cria
   marca de exclusão). Nada da cópia é apagado.
9. Todo PUT passa a mandar `x-amz-sdk-checksum-algorithm: SHA256` (a AWS
   exige integridade declarada em bucket com Object Lock); a soma
   `x-amz-checksum-sha256` já ia desde a 9c.
10. Catálogo: migração **0012** (`destination_lock`); formato do
    repositório e da cópia **inalterados**; sem dependências novas.
11. Achado durante a fase, no **script de teste** (não no app): o
    `Start-Process` juntava os argumentos sem aspas e um caminho com
    espaço fazia o `weed` ignorar o resto — inclusive `-ip=127.0.0.1`,
    abrindo o servidor de teste em todas as interfaces. Corrigido
    (argumentos entre aspas, `-admin.allowInsecureBind=false`) e o script
    agora **para tudo** se qualquer porta do `weed` estiver fora de
    127.0.0.1/::1.

**Configuração (dono do bucket, AWS).** Criar o bucket com Object Lock
habilitado (`x-amz-bucket-object-lock-enabled: true`; o versionamento
liga junto); regra padrão `COMPLIANCE` com `Days` ≥ N; chave própria do
PANDA BACKUP só com:

```json
{"Version":"2012-10-17","Statement":[
  {"Effect":"Allow","Action":["s3:ListBucket","s3:ListBucketVersions"],
   "Resource":"arn:aws:s3:::meu-bucket"},
  {"Effect":"Allow","Action":["s3:GetObject","s3:GetObjectVersion","s3:PutObject",
     "s3:PutObjectRetention","s3:GetObjectRetention"],
   "Resource":"arn:aws:s3:::meu-bucket/pc/*"},
  {"Effect":"Deny","Action":["s3:DeleteObject","s3:DeleteObjectVersion",
     "s3:BypassGovernanceRetention","s3:PutBucketObjectLockConfiguration",
     "s3:PutBucketVersioning","s3:PutLifecycleConfiguration","s3:PutBucketPolicy"],
   "Resource":["arn:aws:s3:::meu-bucket","arn:aws:s3:::meu-bucket/*"]}
]}
```

Sem `s3:DeleteObject` a chave não cria marca de exclusão (sem o aviso
da decisão 4); a prova do cadastro aceita os dois casos.

**Implementação.** `panda_storage::S3Provider`: `prove_lock`,
`require_lock` (releitura com trava), `ensure_retention`/
`extend_retention`, `lock_floor`, `list_versions` (ListObjectVersions,
paginado por `key-marker`/`version-id-marker`), `view_as_of` (vista só
leitura: para cada nome, a versão mais nova com data ≤ DATA; marca de
exclusão = ausente); `StorageError::NotLocked`. Motor:
`add_s3_destination_with`, `DestAccess::as_of`, `keep_lock` depois do
envio, `copy_history`. Catálogo v12 (DATABASE §8.16). CLI:
`--imutavel-dias`, `destino historico`, `--em` em `destino baixar` e
`restore --copia`; `destino listar` e `destino enviar` mostram a trava.

**Revisão independente** (2026-12-07, revisor sem o contexto da
implementação, lendo o diff): 8 achados, todos tratados.
1. A data garantida (`renewed_until`) podia prometer mais trava do que a
   real: um envio que caía depois de gravar blocos novos (trava de N
   dias) deixava a data da última extensão (1,5 × N), e um objeto
   reprovado (`NotLocked`) ficava sem trava e era pulado nos envios
   seguintes → o envio **rebaixa a data antes de gravar** (para agora +
   N − 1 h) e, no fim, grava a menor entre a de antes e a relida; envio
   que acha objeto sem trava ou não consegue estender **apaga a data**
   (o próximo estende tudo, inclusive o objeto reprovado). Testes
   `a_send_dropped_midway_does_not_leave_a_promise_bigger_than_the_lock`
   e `a_compliance_destination_refuses_objects_locked_in_governance`.
2. Em GOVERNANCE a prova passava com uma chave que pode contornar a
   trava → a prova tenta o contorno e recusa se apagar (teste com a
   chave do administrador: `a_key_that_can_bypass_governance_is_refused`).
3. Fatia de chave trocada por outro programa não aparecia na linha do
   tempo → o envio grava na auditoria (`destination.keys_sent`) logo
   depois de mandar as chaves; troca sem registro (±15/30 min) conta como
   gravação por cima. Sem o catálogo, toda troca parece de fora (sugere
   uma data mais antiga: seguro).
4. A prova aceitava qualquer resposta não-2xx como "apagar recusado" →
   só 403 prova; outra resposta = erro.
5. O modo não era conferido depois do cadastro → COMPLIANCE exige
   COMPLIANCE; a extensão confere também o modo.
6. Ler a cópia numa data gravava a reserva no bucket (versões travadas,
   e uma chave só de leitura não restaurava) → na vista do passado não
   há reserva; a auditoria da conferência diz a data vista.
7. Uma versão que não aceita extensão (ex.: plantada com trava própria)
   abortava a extensão → só arquivos da cópia (cabeçalho, `keys/`,
   `objects/`, `manifests/`, `commits/`, `journal/`) e a extensão
   continua, relatando quantas falharam (`destination.lock_not_renewed`,
   auditoria com a primeira).
8. Versões de antes do cadastro (pasta reaproveitada, vazia na listagem
   comum) apareciam como ataque → a linha do tempo começa na versão de
   prova, pelo **relógio do servidor** (`proven_at` = data dela no
   bucket). Teste `versions_from_before_the_registration_are_not_an_attack`.

**Consequências.** Com COMPLIANCE e a chave sem `DeleteObjectVersion`,
nem o malware no computador nem quem roubar a chave apaga ou troca o
que foi enviado antes do prazo: gravar por cima cria versão nova, apagar
cria marca, e as versões de antes continuam e restauram (teste de
aceite). Custos e brechas restantes em RISKS R83–R90: marcas de
exclusão, versões que se acumulam (reserva e chaves), custo da
extensão, proteção que vence sem envios, troca de senha que não revoga
a fatia antiga dentro do prazo, GOVERNANCE, falta de teste em serviço
real.

## ADR-025 --- Serviço do Windows dono dos repositórios (Fase Agente A, aceito; substitui o ADR-006)

**Contexto.** Até a Fase 11b tudo roda com os direitos do usuário: um
programa malicioso rodando como ele apaga ou cifra o repositório local,
resolve alertas e desliga o monitor (R79). O ADR-006 previa um agente por
usuário e um auxiliar privilegiado mínimo; isso não resolve R79, porque o
repositório continuaria gravável pelo usuário. A fase Agente pede que um
programa com os direitos do usuário **não** apague o repositório nem
resolva alertas, e que o monitor rode sem depender da janela.

**Spike** (`spikes/agent-service`, CI 47950715438, 47951325804,
47951927081, conta virtual de verdade):
- A conta virtual (`NT SERVICE\<nome>`) só lê arquivos do usuário com
  `FILE_FLAG_BACKUP_SEMANTICS` **e** `SeBackupPrivilege` ligado; gravar é
  negado; `read_dir`, metadados e `ReadDirectoryChangesW` funcionam.
- DPAPI no escopo do usuário funciona na conta virtual e sobrevive a
  reinício (perfil em `C:\Windows\ServiceProfiles\<nome>`).
- Personificar o cliente do pipe exige `SeImpersonatePrivilege` na lista
  de privilégios do serviço (sem ele: erro 1346). Um processo filho herda
  o token duplicado e grava **como o cliente** (dono = SID do cliente).
- `GetNamedPipeServerProcessId` permite ao cliente conferir que o pipe é
  do processo do serviço.
- `%ProgramData%` herdado deixa Users criar arquivos: a pasta do serviço
  precisa de DACL protegida.
- `AuthzAccessCheck` a partir do SID do usuário bate com o acesso real,
  respeitando ACEs de negação, se INTERACTIVE/LOCAL/CONSOLE LOGON forem
  acrescentados; exceção: grupos de Administradores (o Authz diz que lê; o
  token não elevado não lê) — aceito, R95.

**Opções.** (1) Agente por usuário + auxiliar (ADR-006): não protege o
repositório. (2) Serviço em LocalSystem: superfície enorme. (3) Serviço em
conta virtual própria, sem ser administrador, com `SeBackupPrivilege`
(ler origens), `SeImpersonatePrivilege` (gravar como o usuário) e
`SeChangeNotifyPrivilege`, dono dos repositórios adotados.

**Escolha** (plano aprovado em 2026-12-07 com as 11 recomendações):
1. Fase dividida: **A** (núcleo: serviço, pipe, adoção, monitor no
   serviço) e **B** (agendas, bandeja, alertas do Windows, VSS no serviço,
   R53).
2. Conta virtual `NT SERVICE\PandaBackup`, SID irrestrito, privilégios
   obrigatórios fechados (os três acima), reinício após falha (5 s/30 s/
   60 s). Nunca LocalSystem.
3. O usuário comum **não** tem acesso direto ao repositório adotado
   (DACL protegida: SYSTEM, Administradores, serviço; dono:
   Administradores). Administradores mantêm acesso para recuperação.
4. Operações que reduzem proteção ou histórico exigem **UAC + senha**
   (a chave lembrada é ignorada): `repo gc`, `repo esquecer` (não
   `--desfazer`), `repo retencao definir/aplicar`, `repo senha
   trocar/redefinir/nova-recuperacao/esquecer`, `seguranca
   resolver/descongelar/config`, `monitor remove/pausar/retomar`,
   `destino remover/confiar/senha`, `catalog sync`. Classificação
   fechada (`match` sem curinga em `apps/panda-cli/src/agent_mode.rs`);
   o padrão de um comando novo é não compilar até ser classificado.
5. Repositório cifrado monitorado precisa de chave lembrada pelo serviço:
   a adoção recusa sem ela; o monitor do serviço nunca pede senha.
6. A CLI continua local para quem não adotou; `--local` força o modo
   local depois da adoção.
7. A adoção **copia** catálogo e segredos; o original fica intacto.
8. Dependência nova: `windows-service =0.8.1` (Mullvad, MIT/Apache;
   depende só de `windows-sys` 0.61, `bitflags` e `widestring`).
9. VSS desligado no serviço nesta fase (`--vss sempre` é recusado).
10. Testes que instalam o serviço rodam na CI (`agente` em ci.yml); aqui
    só com o aceite do UAC.
11. Branch `agente-a-wip`; este ADR substitui o ADR-006.

**Desenho.**
- **Um só executável.** A CLI hospeda o serviço (`agente servico`,
  oculto); a lógica fica no crate `panda-agent`. Na instalação, o
  executável é **copiado** para `%ProgramFiles%\<nome>\` (só
  administradores gravam): um executável numa pasta do usuário deixaria
  qualquer programa dele trocar o código do serviço. Desvio do plano
  (`apps/panda-agent` separado): o mesmo código roda nos dois papéis e
  evita duas cópias da CLI.
- **Dados do serviço:** `%ProgramData%\<nome>` (DACL protegida: SYSTEM,
  Administradores, serviço) com `estado.json` (dono, data, repositórios),
  `agente.log` e `PandaBackup\` (catálogo, chaves, logs; raiz só do
  serviço e SYSTEM).
- **Pipe** `\\.\pipe\<nome>`: DACL `AU: ler + gravar dados` (`0x12008b`,
  sem o direito de criar instância), a conta do serviço, SYSTEM e
  Administradores tudo; `PIPE_REJECT_REMOTE_CLIENTS`; primeira instância
  exclusiva; o serviço mantém sempre uma instância esperando. Quadros: 4 bytes (tamanho) + JSON, máximo 1 MiB, meio-
  duplex. Cliente: `Pedido{versao, args, pasta}`, `Resposta{texto}`.
  Serviço: `Saida`, `Pergunta{texto, segredo}`, `Fim{codigo}`,
  `Recusado{codigo, mensagem}`. `--data-dir` e `--local` não passam.
- **Cliente** confere, antes de mandar qualquer coisa, que o processo
  dono do pipe é o processo do serviço registrado (`agent.untrusted_server`).
- **Quem usa:** o **dono** (quem adotou) e administradores elevados;
  outros usuários recebem `agent.not_owner`. Um dono por serviço — por
  isso a migração 0013 (dono por pasta) não foi necessária (desvio).
- **Cada pedido** vira um processo filho da CLI, com a conta do serviço,
  os dados do serviço e o token do cliente herdado (uma criação por vez,
  sob trava, para o token herdável de um pedido não vazar para outro). O
  filho liga `SeBackupPrivilege`, restringe as leituras de origem ao que o
  cliente pode ler (Authz no **handle aberto**, sem janela entre checar e
  abrir), entra na pasta atual do cliente **como ele**, e grava no lado do
  usuário (restauração, destinos em pasta, exportação da auditoria,
  leitura da chave SSH) **como ele**; se não conseguir agir como ele, a
  operação falha (nunca vira "gravar como o serviço"). Perguntas (senha,
  "sim") viajam por linhas de controle com uma marca aleatória por
  pedido; o cliente responde pelo console (sem eco para senha) ou pela
  entrada padrão com `--senha-stdin`. Cliente que some: o comando segue
  até o fim (nunca é cortado no meio), sem perguntas.
- **Monitor:** processo filho (`monitor run`) com a conta do serviço e as
  leituras restritas ao dono; para quando o serviço fecha a entrada dele
  (parada ordenada, até 60 s); volta após queda com espera crescente (5 s
  a 5 min); é reiniciado depois de comandos que mudam as pastas.
- **Adoção** (`agente adotar`, administrador, com o usuário dono):
  recusa se um `monitor run` local estiver rodando, se algum repositório
  não estiver presente, estiver em rede, ou for cifrado e monitorado sem
  chave lembrada. Gera uma chave de transporte aleatória K; o catálogo é
  copiado (SQLCipher → SQLCipher, chave derivada de K) e as chaves
  lembradas e senhas de destino vão num pacote XChaCha20-Poly1305 (*correção 13d: dizia AES-GCM*; chave derivada
  de K) para uma pasta de transferência dentro dos dados do serviço; K só
  passa pelo pipe. O serviço importa com uma chave DPAPI **dele**,
  verifica o catálogo e registra `agent.adopted`. Depois a CLI troca a
  DACL dos repositórios (desfaz tudo se uma falhar), grava `estado.json` e
  a marca `agente.json` na pasta de dados do usuário (a CLI passa a mandar
  os comandos ao serviço) e reinicia o monitor.
- **Devolução** (`agente devolver`): DACL dos repositórios volta a ser só
  do usuário, SYSTEM e Administradores (dono: usuário); `estado.json` é
  renomeado (não apagado); a marca sai. Os snapshots feitos pelo serviço
  estão no repositório; `catalog sync` os traz ao catálogo local.
- **Desinstalar** recusa se houver adoção e nunca apaga dados.
- **Ajuda de teste:** `PANDA_RESTRINGIR_TOKEN=1` faz a CLI rodar com uma
  cópia restrita do próprio token (Administradores só para negar, sem
  privilégios) — só reduz direitos.

**Não feito nesta fase (desvios e limites).** Criar repositório pelo
serviço (`repo init` recusado: criar com `--local` antes da adoção);
destinos em pasta de rede pelo serviço (token de personificação não
autentica na rede: `agent.network_folder`); VSS no serviço; agendas,
bandeja e alertas do Windows (Agente B); segundo usuário no mesmo
serviço.

**Consequências.** Um programa com os direitos do usuário não grava, não
apaga e não lê o repositório adotado, não resolve alertas, não pausa
pastas, não roda coleta nem retenção (precisa de UAC + senha). O serviço
lê qualquer arquivo da máquina (direito de backup): um serviço
comprometido é grave (R97). Riscos R94–R99.

**Testes.** Unidade: protocolo (ida e volta, tamanho absurdo, lixo,
truncado, `--data-dir`/`--local` recusados), linhas de controle com
marca, pipe impostor recusado pelo cliente, classificação dos comandos,
cópia do catálogo com outra chave (tudo preservado, chave antiga não
abre, nada sobrescrito, chave errada não cria nada), token/pipe/Authz.
Aceitação na CI (`scripts/agente-teste/aceitacao.ps1`, administrador):
instala, adota, e com token sem elevação confere: comandos do dia a dia
pelo serviço; snapshot pula o arquivo que o usuário não lê; restauração
na própria pasta (dono = usuário) e negada em `C:\Windows`; gc,
resolver, pausar, remover destino recusados (`agent.needs_admin`); `repo
init` recusado; gravar, apagar e ler o repositório direto negados; modo
local não abre o repositório; o monitor do serviço grava snapshot sozinho;
quadros inválidos não derrubam o serviço; usuário não cria outra
instância do pipe; desinstalar com adoção recusado; devolução, `catalog
sync`, verificação e desinstalação com dados preservados.

## ADR-026 --- Tarefas automáticas, bandeja e `repo init` pelo serviço (Fase Agente B1, aceito)

**Contexto.** Depois do ADR-025 o serviço é dono dos repositórios e roda
o monitor, mas envio às cópias, conferências, verificação e retenção só
acontecem quando alguém roda um comando; ninguém fica sabendo de uma
falha se não abrir o terminal; e `repo init` depois da adoção era
recusado (R99). A fase Agente B foi dividida: **B1** (este ADR: agendas,
bandeja, avisos, `repo init`) e **B2** (VSS no serviço, R53, pastas de
rede pelo serviço, R98).

**Opções.** (1) Agendador de Tarefas do Windows chamando a CLI: cada
tarefa precisaria das credenciais e do catálogo do serviço fora dele, e
o estado ficaria espalhado. (2) Agendador **dentro do serviço**, com o
estado no catálogo do serviço. (3) Bandeja como parte do app Tauri:
pesado para ficar aberto o dia todo e acoplado à interface que ainda não
existe (Fase 12).

**Escolha** (plano aprovado em 2026-12-08):
1. **Agendador no serviço.** Uma vez por minuto o serviço abre um filho
   `agente tarefas` (oculto; o processo de tarefas só roda isso), um de
   cada vez; a primeira rodada sai 30 s depois do início. O filho roda
   as tarefas vencidas, uma por vez, e para entre uma tarefa e outra
   quando o serviço fecha a entrada dele (parada ordenada).
2. **Tarefas e padrões:**

   | Tarefa | Padrão | Desligar |
   |---|---|---|
   | Envio às cópias | depois de cada snapshot novo (no máximo a cada 15 min) e no mínimo 1×/dia | administrador |
   | Conferência das cópias (sem senha) | semanal | administrador |
   | Conferência completa (só cópias em pasta, decifra tudo, chave lembrada) | mensal | administrador |
   | Verificação do repositório (+ `catalog sync`) | semanal | administrador |
   | Retenção + coleta | diária, **desligada**; só o administrador liga | administrador |

3. **Quando roda:** periódica a partir da última execução bem-sucedida
   (ou de quando a tarefa passou a existir); rodada perdida (computador
   desligado, serviço parado) roda **uma** vez ao voltar, sem fila
   acumulada. Falha: nova tentativa com espera crescente (30 s, dobrando,
   até 1 h). Tarefa que precisa esperar (sem chave lembrada, dono
   ausente, repositório congelado) tenta de novo a cada 15 min sem contar
   como falha. Na bateria, as pesadas (conferência completa e retenção)
   esperam até 24 h pela tomada.
4. **Retenção automática:** desligada por padrão; ligar, mudar e rodar na
   hora exigem administrador (as regras em si já exigem UAC + senha,
   ADR-025). A **primeira** rodada automática depois de ligar é só
   prévia (marca nada; auditoria `repository.gc_simulated`; aviso na
   bandeja). Repositório congelado (manual ou pelo alarme) → a retenção
   espera (`security.frozen`). Sem regras → espera. A coleta continua
   respeitando o período de segurança das marcas.
5. **Quem muda a agenda:** `agenda mostrar` (usuário); `agenda definir`
   (usuário só pode deixar **mais frequente** que o padrão; retenção:
   administrador); `agenda desligar` (administrador); `agenda
   executar-agora` (usuário; retenção: administrador). Auditoria
   `schedule.set`, `schedule.disabled` e `task.<tarefa>` em cada
   execução (sem caminhos).
6. **Gravar como o dono.** Envio e conferência de cópia em pasta (e SFTP
   com chave SSH, que é lida do lado do usuário) precisam agir como o
   dono, nunca como o serviço. Cada pedido do dono pelo pipe (a bandeja
   pede o resumo a cada minuto) deixa no serviço uma cópia do token dele
   (só personificação), válida por **10 min**; o filho de tarefas recebe
   esse token se estiver fresco. Sem ele, essas tarefas esperam
   (`agent.user_absent`). Tarefas no próprio repositório, SFTP com senha
   e S3 não precisam dele.
7. **Bandeja** (`pandabackup-bandeja.exe`, crate `apps/panda-bandeja`):
   executável pequeno, só `windows-sys` (nenhuma dependência nova), sem
   console. Instalado ao lado da CLI em `%ProgramFiles%\<serviço>\` e
   aberto no login de todos os usuários (`HKLM\…\Run`, só administradores
   gravam). Uma por sessão (mutex). A cada 60 s pede `agente resumo` pelo
   pipe com o **mesmo cliente** da CLI (confere o processo do serviço);
   quem não é o dono recebe `agent.not_owner` e a bandeja fecha. Ícone
   em 3 estados (tudo certo / atenção / alerta), menu só com **Status** e
   **Sair** (nenhuma ação que reduz proteção). Avisos por notificação do
   Windows, **sem caminhos**, cada situação uma vez: os ids já mostrados
   ficam em `%LOCALAPPDATA%\PandaBackup\bandeja.json` (até 1000), então
   um aviso que aconteceu com o usuário fora aparece no próximo login e
   não se repete. Serviço parado e pipe de impostor também avisam.
8. **Avisos do resumo:** tarefa com 3 falhas seguidas, conferência que
   achou problema, tarefa esperando a chave, prévia da retenção feita,
   cópia sem envio bem-sucedido há mais de 3 dias, trava de cópia
   imutável vencendo em menos de 7 dias, pasta monitorada indisponível,
   alerta de atividade suspeita aberto.
9. **`repo init` pelo serviço** (resolve R99 em parte): exige
   administrador. A pasta é criada **como o administrador** (vazia ou
   inexistente; pasta de rede recusada) e recebe na hora a DACL protegida
   do serviço; o serviço cria o repositório nela e o acrescenta aos
   repositórios adotados (`estado.json`). Se falhar, a pasta criada é
   removida.
10. **Catálogo:** migração 0013 (`schedules`, `task_state`), ver
    DATABASE.md §8.18.
11. **Instalação:** copia a bandeja (se veio ao lado da CLI; sem ela, o
    serviço funciona e a instalação avisa) e registra o login;
    desinstalar remove as duas coisas e avisa se o executável estava em
    uso.

**Desvios do plano.** Não houve versão 2 do protocolo do pipe: a bandeja
manda um `Pedido` comum (`--json agente resumo`), e o comando de resumo
é só leitura (classificado como de usuário). O token do dono não viaja
por mensagem nova: o serviço guarda o do último pedido do dono.

**Não feito (B2).** VSS no serviço; R53; destinos em pasta de rede pelo
serviço (R98); segundo usuário no mesmo serviço.

**Consequências.** As cópias ficam em dia sem ninguém abrir o terminal,
e o usuário vê na bandeja quando algo para. O serviço guarda o token do
dono por até 10 min (R101). Retenção automática remove histórico sem
alguém olhar cada vez, mas só depois que um administrador liga e de uma
prévia (R102). Sem login recente do dono, envios para pasta esperam
(R103). Riscos R101–R104.

**Testes.** Unidade e integração: agenda (padrões, valores fora da faixa
recusados pelo esquema, falhas contadas, última execução lembrada,
retenção religada recomeça pela prévia, remover destino apaga o estado
dele, snapshots pendentes ou falhos não contam), decisão de quando rodar
(periódica, envio depois de snapshot com intervalo mínimo, espera
crescente, bateria), `executar-agora` envia, confere e acha cópia
corrompida, retenção espera sem regras e congelada, `agente tarefas` só
dentro do serviço, classificação (o processo de tarefas só roda tarefas;
`repo init` exige administrador), bandeja (resumo lido, avisos uma vez
mesmo depois de novo login, limite da lista, erros que fecham a bandeja).
Aceitação na CI: envio automático depois de snapshot do monitor;
conferência e verificação agendadas na auditoria; usuário não desliga,
não deixa menos frequente nem liga/roda a retenção (`agent.needs_admin`);
retenção: primeira rodada prévia, segunda aplica; congelado espera;
rodada perdida roda depois de reiniciar o serviço; resumo sem caminhos;
bandeja instalada, no login, aberta para o dono, uma por sessão;
`repo init` pelo serviço recusado sem elevação e funcionando com ela;
desinstalação remove bandeja e registro.

## ADR-027 --- Cópia de sombra e pasta de rede pelo serviço (Fase Agente B2, aceito)

**Contexto.** Pelo serviço (ADR-025/026), arquivos em uso (PST do
Outlook, bancos de dados) ficavam de fora: o filho do serviço forçava
`--vss nunca`. Cópias em pasta de rede eram recusadas (R98): o token do
dono que o serviço personifica é local e não autentica na rede. O R53
(cópias de sombra apagando pontos de restauração) estava em aberto.

**Spike** (`spikes/agent-b2/`, plano aprovado em 2026-12-08). Serviço de
teste na conta virtual com a mesma configuração do produto (lista fechada
de privilégios, direito de backup). Três rodadas na CI e uma local
(Windows 10 Pro, com UAC aceito pelo usuário), todas limpando o que criaram:

| Conta do serviço | VSS |
|---|---|
| só o direito de backup | recusado (acesso negado) |
| + chave `VssAccessControl` | **recusado**: a chave não basta para pedir cópias |
| + grupo Operadores de Backup | **funciona** (arquivo travado lido certo; 5/5 ciclos) |

Com o grupo, o token do serviço continuou só com `SeBackupPrivilege`,
`SeChangeNotifyPrivilege` e `SeImpersonatePrivilege` (a lista fechada do
serviço tira o resto; **sem** `SeRestorePrivilege`).

R53, na CI (só lá: mexe em cópias persistentes): 30 cópias temporárias com
3 persistentes mais antigas: as 3 sobreviveram, nenhum evento `volsnap`
(duas rodadas). Com limite de 1 GB para diferenças e 1,8 GB regravados
durante a cópia, o Windows apagou as persistentes (evento 33) e a nossa
(36); **sem** cópia nossa, a mesma escrita também apagou as persistentes.
A causa é a falta de espaço para diferenças, não a cópia temporária.

Rede: acesso direto da conta do serviço → acesso negado; personificando
um logon `NEW_CREDENTIALS` → acesso negado (inconclusivo: o teste usa
`\localhost`); `WNetAddConnection2W` com usuário e senha → funciona,
para todas as threads do processo.

**Escolha.**
1. **VSS pelo serviço, desligado por padrão.** `agente vss
   ligar|desligar|estado` (terminal de administrador): ligar põe a conta
   virtual no grupo Operadores de Backup (o mínimo que o VSS aceitou) e
   reinicia o serviço (o grupo só entra no token num novo logon);
   desligar tira e reinicia; desinstalar tira antes de remover o serviço.
   No filho do serviço, `--vss` vale como no terminal (`auto` por
   padrão); a cópia é pedida sem conferir elevação e o VSS decide: sem a
   permissão, `auto` segue sem cópia e diz por quê (`vss.not_allowed`, no
   relatório e na auditoria) e `sempre` recusa sem gravar nada.
2. **R53: espaço conferido antes de cada cópia** (pelo serviço e no
   terminal). Antes de criar, o motor lê a associação de diferenças do
   volume (`IVssDifferentialSoftwareSnapshotMgmt`): sobra = o menor entre
   o que falta no limite configurado e o livre no disco das diferenças
   (sem associação ou sem permissão para consultar: o livre no próprio
   disco). Abaixo de **1 GiB** a cópia não é criada (`vss.low_space`):
   `auto` segue sem ela; `sempre` recusa. A cópia continua temporária
   (`VSS_CTX_BACKUP`) e só existe durante a leitura; se o Windows a apagar
   no meio, a leitura não vale (`vss.lost`, já existente).
3. **Pasta de rede pelo serviço (R98).** `destino adicionar <repo>
   --pasta \servidor\pasta\... --usuario-rede SERVIDOR\usuario`, só
   pelo serviço e só com administrador (UAC). A senha é pedida (nunca por
   argumento), conferida na hora (`WNetAddConnection2W`, sem letra de
   unidade, temporária) e guardada como o segredo de SFTP: DPAPI da conta
   do serviço, entropia ligada ao id do destino, na pasta do serviço.
   Senha errada não cadastra nada (`destination.network_login`; a senha
   não aparece em mensagens). `destino senha` troca a senha (mantém o
   usuário). Letra de unidade mapeada é recusada pelo serviço (é do
   usuário). Sem `--usuario-rede`, pasta de rede pelo serviço continua
   recusada (`agent.network_folder`). Repositório principal em rede
   continua recusado.
4. **Com qual identidade.** Numa pasta compartilhada que o processo do
   serviço conectou com o usuário cadastrado, envio, conferência e
   download agem **como o serviço** (com essa conexão), não como o dono:
   a identidade do dono não chega à rede, e quem autorizou foi o
   administrador. Por isso essas cópias **não** dependem do dono logado
   (o R103 não vale para elas). As outras cópias em pasta continuam como
   o dono. A conexão é desfeita no fim de cada comando.

**Desvios do plano.** A chave `VssAccessControl`, primeira opção do
plano, foi medida e não basta; o caminho é o grupo Operadores de Backup
(previsto como alternativa medida no próprio plano). Não houve auxiliar
privilegiado. A parte do R53 que mexe em cópias persistentes rodou só na
CI; na máquina do usuário só rodaram cópias temporárias, com o espaço
conferido. O teste de aceitação completo não rodou nesta máquina: ele
adota os repositórios do catálogo do usuário, e este computador tem um
catálogo real; roda na CI (bloqueada por cobrança da GitHub no momento
desta fase; ver ROADMAP).

**Consequências.** Arquivos em uso entram no backup pelo serviço quando
um administrador liga. A conta do serviço no grupo Operadores de Backup
amplia o que ela pode pedir ao Windows (R105). Uma credencial de rede
fica guardada no computador, protegida pela conta do serviço (R106).
O R53 deixa de ser um risco aberto da cópia temporária e passa a ser o
limite conhecido: escrita pesada no disco durante o backup com pouco
espaço para diferenças.

**Testes.** Unidade: códigos e textos de `vss.not_allowed` e
`vss.low_space`; sobra para diferenças lida e nunca maior que o livre no
disco; caminho UNC → pasta compartilhada (`\?\UNC\` também; letra de
unidade e caminho local não); servidor inexistente falha com código e
texto; conexão que falhou não muda a identidade. Integração:
`--usuario-rede` recusado fora do serviço sem cadastrar nada nem mostrar
a senha; `agente vss` em serviço inexistente. Local (administrador, UAC):
spike com o código do produto (VSS recusado sem o grupo, funcionando com
ele; conexão de rede grava, lê e apaga) e `agente vss` num serviço de
teste sem adoção (16 conferências: ligar, idempotente, privilégios sem
restaurar, desligar, desinstalar com VSS ligado tira do grupo, nada no
login). Aceitação na CI (`scripts/agente-teste/aceitacao.ps1`): VSS
desligado por padrão (`sempre` recusa, `auto` segue e diz por quê);
usuário sem elevação não liga; ligado, arquivo aberto sem
compartilhamento é lido e restaurado, o que o usuário não lê continua de
fora; desligar tira do grupo; pasta de rede sem usuário recusada, sem
elevação recusada, senha errada recusada sem mostrar a senha; cadastrada,
envio e conferência pelo usuário sem elevação; senha não fica em texto
puro nem no log; desinstalar com VSS ligado tira do grupo.

## ADR-028 --- Interface fala com o motor pela CLI empacotada (Fase 12a, aceito)

**Contexto.** Até a Fase 11 a interface só mostrava diagnóstico e abria o
catálogo direto (panda-catalog). Com o serviço (ADR-025), o catálogo e os
repositórios de um usuário adotado ficam com o serviço; abrir o catálogo
pela janela o deixaria travado para a CLI e não funcionaria depois da
adoção. A CLI já encaminha ao serviço quando é o caso, e cada comando
dela é testado ponta a ponta.

**Decisão.**

1.  A janela roda o `pandabackup-cli.exe` **da própria pasta do app**
    (nunca do PATH), com `--json`, sem shell e sem janela de console.
    O comando Tauri `cli` aceita só uma lista fechada de pedidos
    (`CliRequest`, enum com `op`); cada um vira argumentos fixos no Rust.
    Caminhos precisam ser absolutos, identificadores só hexadecimal e
    hífen, nenhum valor pode começar com `-`; S3 só `https://`; SFTP só
    com impressão digital `SHA256:`.
2.  Senhas e segredos só pela entrada padrão (`--senha-stdin`), em
    `Zeroizing`, zerados depois de escritos. O tipo dos pedidos não tem
    `Debug` automático (os logs registram só o nome da operação).
3.  `--progresso` (CLI, global): linhas JSON
    `{"progress":{stage,done,total,bytes,totalBytes,finished}}` na saída
    de erro, no máximo uma a cada 250 ms por etapa, sempre a final. Só
    contagens, nunca caminhos. Etapas: backup (sem total: a pasta é lida
    uma vez só; a tela mostra contagem, não porcentagem), verificação
    (snapshots + bytes conferidos), envio e conferência de cópia
    (arquivos), restauração (arquivos e bytes). Passa pelo pipe do
    serviço como as demais linhas de erro.
4.  `repo estatisticas` (somente leitura): da verificação rápida, soma
    das versões, conteúdo único (depois da deduplicação), gravado
    (depois da compressão e da criptografia), pasta de objetos,
    economia de deduplicação e de compressão **separadas** (a de
    compressão pode ser negativa: a tela explica). Nada estimado; sem
    medir, a tela diz "não medido".
5.  `snapshot list --catalogo`: listagem só pelo cadastro, sem abrir o
    repositório (sem senha); as telas de resumo usam esta, a medição
    abre o repositório.
6.  A janela deixa de abrir o catálogo: guarda só pastas, configuração
    (tema) e logs. A intensidade das animações fica no armazenamento da
    própria janela (não altera o formato do arquivo de configuração).
7.  Seletor de pastas nativo: `tauri-plugin-dialog` 2.9.0 (aprovado na
    Fase 12a), permissão só `dialog:allow-open`. Traz `rfd` e
    `tauri-plugin-fs` como dependências de compilação; nenhum comando de
    arquivos é registrado nem permitido.
8.  Em compilação de desenvolvimento, `PANDA_DEV_DATA_DIR` troca a pasta
    de dados (app e CLI) para demonstrações sem tocar no catálogo real;
    a compilação final ignora.

**Telas desta etapa.** Painel, Meus backups, Destinos e Aparência (o menu
mostra só o que existe). Linha do tempo, explorador e restauração: 12b.
Segurança, relatórios, configurações (agenda, retenção, serviço, VSS),
revisão de acessibilidade e animações: 12c.

**Medido (R109).** Cada consulta é um processo: ~170 ms em release
(abrir o catálogo), o painel inteiro ~0,6 s com as consultas em
paralelo; 70 leituras paralelas e 30 leituras durante um backup sem
nenhuma falha. O painel atualiza a cada 30 s, só com a janela visível;
as demais telas, ao abrir e depois de cada ação.

**Alternativas.** Interface ligada ao motor por biblioteca (rejeitada:
duas portas de entrada, quebra com o serviço); servidor local HTTP
(rejeitada: porta de rede sem necessidade, CLAUDE.md); pipe próprio da
janela com o serviço (adiado: a CLI já faz isso).

**Consequências.** O instalador (Fase 13) precisa pôr a CLI ao lado do
app; sem ela a tela avisa e não faz nada. Riscos R108 e R109.

## ADR-029 --- Restauração pela interface (Fase 12b, aceito)

**Contexto.** A 12a ligou a janela ao motor pela CLI (ADR-028). Faltava o
que dá sentido ao backup: achar a versão certa e trazer de volta. A CLI
já restaura (pasta nova, conferindo cada arquivo) e já tem o histórico,
mas o histórico abria o repositório (pedia senha só para ler o índice
do catálogo) e não havia como listar **uma pasta** de um snapshot sem
mandar o manifest inteiro (centenas de milhares de itens).

**Decisões.**

1.  `history versions|timeline|deleted|compare --catalogo`: só o índice
    do catálogo, sem abrir o repositório (sem senha, sem sincronizar). O
    repositório precisa estar cadastrado; o comportamento sem a opção não
    muda.
2.  `snapshot explorar <repo> <id> [--pasta P]`: um nível por vez (nome,
    tipo, tamanho, data; nas pastas, arquivos e bytes dentro), pastas
    primeiro, sem diferenciar maiúsculas (NTFS), e os itens não copiados
    daquela pasta com o motivo. Abre o repositório (lê o manifest
    cifrado): pede senha se a chave não está lembrada.
3.  A ponte ganha `historyTimeline`, `historyVersions`, `historyDeleted`,
    `snapshotExplore`, `restore` e `restoreVersion`. Caminho dentro do
    snapshot vai **por partes** (cada parte sem barra, `.`, `..` nem
    controle) e é passado junto da opção (`--pasta=`, `--path=`), então
    um nome começando com `-` não vira opção. Restaurar da cópia aceita
    só o identificador do destino; cópia SFTP exige a pasta de download.
4.  Restaurar sempre cria uma **pasta nova** escolhida pelo usuário
    (pasta-mãe pelo seletor + nome; nome inválido no Windows é recusado
    na tela; pasta existente é recusada pela CLI). Nada é sobrescrito.
5.  A senha digitada na tela Restaurar fica **na memória da janela só
    enquanto a tela está aberta** (explorar pasta por pasta pediria a
    senha a cada clique); é esquecida ao sair da tela. Nunca vai para
    disco, log ou outra tela (R110).
6.  Uma tela "Restaurar" com três abas: Linha do tempo (mudanças por
    backup, da mais nova para a mais antiga, com "Explorar" e "Restaurar
    tudo"), Explorar um backup (navegação por pastas, restaurar item ou
    pasta, versões de um arquivo) e Arquivos excluídos (restaura a
    última versão guardada).
7.  Fora desta etapa: restaurar de bucket S3 numa data (`--em`), comparar
    versões e abrir a pasta restaurada no Explorador (precisaria de
    permissão nova da janela) ficam para depois, se pedidos.

**Alternativas.** Mandar o manifest inteiro para a tela (rejeitada:
memória e tempo com snapshots grandes); ler o índice do catálogo direto
da janela (rejeitada: ADR-028, a janela não abre o catálogo); perguntar a
senha a cada pasta (rejeitada: inutilizável); guardar a senha até fechar
o app (rejeitada: mais tempo exposta do que o necessário).

**Consequências.** Risco R110. O índice do catálogo mostra o que o
catálogo sabe: um snapshot ainda não sincronizado com o repositório
(feito por outro computador) só aparece depois de uma operação que abra
o repositório.

## ADR-030 --- Configurações e ações de administrador pela interface (Fase 12c1, aceito)

**Contexto.** A janela roda sem administrador (ADR-028). Várias ações de
configuração reduzem a proteção ou o histórico e, depois da adoção pelo
serviço, só valem com administrador (`agent.needs_admin`): desligar uma
tarefa, deixá-la menos frequente que o padrão, mexer na retenção, coletar,
trocar ou esquecer a senha, remover pasta ou destino. Instalar, adotar,
devolver, desinstalar e a cópia de sombra exigem administrador sempre. Até
aqui isso só existia num terminal de administrador.

**Decisões.**

1.  A janela roda a **mesma CLI** como administrador com o pedido do
    Windows (`ShellExecuteExW`, verbo `runas`), só para uma **lista
    fechada** de pedidos (`CliRequest::may_elevate`); qualquer outro é
    recusado pelo comando da janela, mesmo que a tela peça.
2.  O processo elevado não herda nada da janela. A janela cria antes três
    pipes nomeados (`<nome>-in`, `-out`, `-err`), com nome aleatório
    (16 bytes), primeira instância exclusiva (ninguém cria o nome antes),
    DACL só do usuário atual com os direitos de cliente, recusa de
    clientes de rede. Quem conecta precisa ser o processo que o Windows
    abriu (PID); senão o pedido inteiro é abandonado.
3.  A CLI lê `--canal=`, `--canal-pid=` e `--canal-usuario=` (opções
    ocultas) **antes de tudo**, conecta com nível **identificação** (a
    janela sem administrador não consegue agir como o processo elevado),
    confere que cada pipe foi criado pelo PID combinado, liga entrada,
    saída e saída de erro aos pipes e confere que o administrador que
    aceitou é **o mesmo usuário do Windows** (`ui.admin_other_user`):
    com outra conta, os dados (catálogo, chaves) seriam os dela.
4.  Nada de segredo na linha de comando: a senha, quando precisa, vai
    pela entrada (pipe), como no caminho comum. A saída (JSON), o
    progresso e os erros voltam pelos pipes e são lidos pela mesma rotina
    do caminho comum.
5.  A tela tenta primeiro **sem** administrador; se a CLI ou o serviço
    responder `agent.needs_admin`, explica e só com o "sim" do usuário
    repete como administrador. Instalar, adotar, devolver, desinstalar e
    ligar/desligar a cópia de sombra já começam como administrador,
    depois de uma explicação. Recusar o UAC vira `ui.admin_cancelled`,
    nada feito.
6.  Tela Configurações com quatro abas: Tarefas automáticas (intervalo,
    ligar/desligar, rodar agora, última execução), Retenção e limpeza
    (regras, prévia com números reais, marcar, **desfazer a marca**,
    limpeza só do que passou do período de segurança, sempre com
    confirmação), Senha (trocar, redefinir com a chave de recuperação,
    lembrar e esquecer neste computador) e Serviço (instalar, entregar os
    backups, devolver, desinstalar, cópia de sombra).
7.  `agenda executar-agora --json` continua uma linha por execução (já
    usado pelos testes e pela aceitação); a ponte lê essas linhas como
    lista.
8.  A senha digitada na aba Retenção fica só na memória, enquanto a aba
    está aberta, para a prévia, o marcar, o desfazer e a limpeza não
    pedirem de novo (mesma regra do R110).
9.  Achados da demonstração, corrigidos: (a) `agenda executar-agora` à
    mão sem a senha (ou com a errada) registrava uma execução "falhou"
    e respondia normalmente, então a tela nunca pedia a senha; agora é
    erro do comando com o código de senha e nada é registrado (as
    execuções automáticas não mudam); (b) a CLI recusando argumentos sai
    com o código 2, o mesmo de "problemas encontrados", e a ponte
    mostrava sucesso: código 2 sem relatório na saída agora é erro
    (`cli.usage`); (c) o período de segurança é de 1 a 3650 dias, como
    a CLI e o motor já exigiam; a tela e a ponte aceitavam 0.

**Alternativas.** Mostrar o comando para o usuário rodar num terminal de
administrador (rejeitada: pouco prática para leigo); resultado num arquivo
temporário (rejeitada: arquivo que um programa do usuário pode trocar,
sem progresso e sem a entrada para a senha); manter a janela inteira como
administrador (rejeitada: menor privilégio); um serviço auxiliar só para
isso (rejeitada: mais superfície do que o canal por pedido).

**Consequências.** Riscos R111 e R112. Cada ação de administrador mostra
o UAC (e de novo se a senha precisar ser pedida depois). Com o UAC
pedindo usuário e senha de outra conta (usuário padrão), as ações de
administrador desta janela são recusadas com a explicação; continua
valendo o terminal de administrador com o próprio usuário. A elevação de
verdade é testada no CI (processo já administrador, sem pergunta); fora
dele, o mesmo canal é testado com a CLI iniciada sem elevação.

## ADR-031 --- Segurança, atividade e revisão de acessibilidade pela interface (Fase 12c2, aceito)

**Contexto.** A detecção de atividade suspeita, o alarme do repositório,
as pausas, o congelamento e a auditoria existem desde a Fase 11
(ADR-023), mas só pela CLI. Quem recebe um alerta precisa entender o que
aconteceu, decidir ("foi eu" ou "é ataque") e voltar ao backup bom sem
terminal. Faltava também revisar acessibilidade e animações das telas.

**Decisões.**

1.  Tela **Segurança**: alertas abertos em linguagem simples (motivos do
    motor, "N de M arquivos lidos pareciam suspeitos", exemplos por
    sinal, último backup bom antes do alerta); "Restaurar a versão de
    antes…" abre a tela Restaurar já explorando esse backup; "Foi eu…"
    com confirmação; "É ataque…" com **confirmação forte** (digitar o
    nome da pasta), porque não tem volta pela tela. Pastas pausadas com
    o motivo e "Retomar…" (desligado enquanto o alerta que pausou estiver
    aberto; depois de um ataque confirmado, avisa para restaurar antes).
    Congelar e descongelar por repositório. Sensibilidade e exceções da
    detecção por pasta, mandando só a diferença. Alertas já decididos
    para consulta.
2.  Pedidos novos na lista fechada da ponte: `securityStatusAll`,
    `securityResolve`, `securityFreeze`, `securityUnfreeze`,
    `securityConfigShow`, `securityConfigSet`, `auditList`,
    `auditExport`. Podem subir a administrador (UAC, ADR-030) só
    decidir, descongelar e mudar a detecção; ler, congelar e exportar
    nunca. Extensões (letras, números, `.`, `-`, `_`; até 32) e subpastas
    (relativas, sem `..`, sem unidade, sem barra no começo, sem
    caracteres proibidos) conferidas na tela e de novo na ponte; no
    máximo 50 exceções por pedido.
3.  `seguranca config <pasta>` **sem opções** (só mostra) passa a rodar
    como usuário pelo serviço; mudar continua exigindo administrador.
4.  Tela **Atividade**: os 500 eventos mais recentes da auditoria com
    nomes legíveis (um tipo novo aparece com o código, nunca some),
    filtros por tipo (backups, tarefas automáticas, restaurações,
    destinos, segurança, configurações) e "só falhas". **Exportar**: a
    janela nativa de salvar só escolhe o nome; quem cria o arquivo é a
    CLI, que nunca sobrescreve (mesmo que o Windows pergunte "substituir"
    e a resposta seja sim). Por padrão sem caminhos nem endereços;
    "incluir caminhos" é desmarcado, mostra um aviso e pede confirmação.
5.  Permissão nova da janela: `dialog:allow-save` (e só ela). Um teste
    confere que a janela tem exatamente `core:default`,
    `dialog:allow-open` e `dialog:allow-save`.
6.  Painel: o aviso do resumo mostra o título (antes aparecia
    "[object Object]") e, para alerta, "Ver e decidir"; o cartão de
    alertas conta alertas abertos e congelamentos **feitos à mão** (o
    congelamento causado por um alerta é o mesmo problema) e leva à tela
    Segurança.
7.  Revisão de acessibilidade: `axe-core` (MPL-2.0, **só nos testes**,
    não vai no instalador) roda em todas as telas do menu e nas janelas
    principais, com um teste que planta um problema para provar que ele
    acusa; teste de foco (preso na janela, volta ao botão de origem);
    teste de **contraste** das cores dos dois temas (AA, 4,5:1) lido do
    próprio CSS. Achado e corrigido: botão vermelho no tema escuro com
    texto branco (2,78:1) passou a usar texto escuro (`--danger-text`).
    Animações: na intensidade "Discreta" o brilho do cartão de alerta
    não pisca sem parar e a barra sem progresso conhecido anda mais
    devagar; "Sem animações" e a preferência do sistema já paravam tudo.

**Alternativas.** Gravar a exportação pela janela com permissão de
arquivo (rejeitada: a janela teria acesso a disco; a CLI já cria como o
usuário e nunca sobrescreve); confirmar o ataque com um botão simples
(rejeitada: não tem volta e o botão fica ao lado de "Foi eu"); usar
`jest-axe`/`vitest-axe` (rejeitada: mais uma camada; o `axe-core` direto
basta).

**Consequências.** Riscos R113 e R114. Contraste de cor não dá para
medir no jsdom (o axe não calcula cores sem layout): fica com o teste
do CSS, que cobre os pares de cor usados, não cada elemento.

## ADR-032 --- Permissões, fluxos alternativos e hard links no manifest v4 (Fase "USN + R24", parte A, aceito)

**Contexto.** Até o manifest v3 o backup guardava conteúdo, datas
(criação/modificação) e atributos básicos (R24). Ficavam de fora as
permissões (ACL), os fluxos alternativos do NTFS (por exemplo
`Zone.Identifier`, a marca "baixado da internet", que o Windows usa no
SmartScreen e no modo protegido do Office) e os hard links (dois nomes
do mesmo arquivo viravam duas cópias na restauração). A parte B (USN
Journal) vem depois, em aprovação separada.

**Decisões.**

1.  **Manifest v4** (`preservation =
    "content-times-attributes-security-streams-hardlinks"`). Cabeçalho,
    envelope, objetos, commit e journal não mudam; snapshots antigos
    continuam na versão em que foram gravados (sem migração no
    repositório; nada no catálogo).
2.  **Permissões**: dono + grupo + DACL em SDDL (texto do próprio
    Windows), **sem a SACL** (auditoria, exige privilégio e não é do
    usuário). Uma tabela por manifest (`securityDescriptors`) sem
    repetição; cada entrada guarda o índice. Aceito só ASCII imprimível
    até 64 KiB (espaço incluído: ACEs condicionais); fora disso, o
    item é registrado como `metadataUnreadable`.
3.  **Fluxos alternativos** de arquivos **e pastas**, guardados como
    objetos (mesma divisão, cifra e reaproveitamento do conteúdo), no
    máximo 256 por item; nome validado como nome de arquivo. Tipos que
    não são `$DATA` (raros) e nomes que o formato não aceita viram
    `metadataUnreadable` com o motivo, nunca somem calados.
4.  **Hard links** reconhecidos pelo File ID quando o arquivo tem mais
    de um nome, **dentro do snapshot**: o primeiro nome encontrado é o
    alvo; os outros guardam `hardLink` (caminho do alvo, que vem antes,
    com o mesmo hash e tamanho — o leitor confere).
5.  **Data de mudança** (`ChangeTime`) entra em `times.changed`: mudar
    permissão ou fluxo não mexe na data de modificação; com ela, o
    incremental percebe sem reler o conteúdo. Se só ela andou, o
    conteúdo é reaproveitado e só permissões e fluxos são relidos. Ler
    conteúdo, fluxos ou permissões **não** muda a data de mudança
    (medido), então o backup não gera snapshots por conta própria. O
    vigia passa a pedir também `FILE_NOTIFY_CHANGE_SECURITY`.
6.  **Motivo novo** `metadataUnreadable` ("permissões ou fluxos
    alternativos não lidos (o conteúdo foi copiado)"): o item **está**
    no backup; a restauração o lista à parte e a linha do tempo não o
    trata como "não copiado". Só existe no v4.
7.  **Restauração**: fluxos e hard links **sempre** voltam (fluxo criado
    sem sobrescrever, gravado, relido e conferido pelo BLAKE3 como o
    conteúdo; antes das datas, porque gravar fluxo muda a data de
    modificação). Hard link só quando o alvo foi restaurado na mesma
    operação; senão (seleção parcial, Windows recusou) vira arquivo
    comum completo, com aviso. Destino que não aceita fluxos (FAT,
    exFAT) gera aviso, não erro.
8.  **Permissões só a pedido** (`restore --permissoes`; caixa
    "Restaurar também as permissões", desmarcada, na tela Restaurar).
    Só as entradas **explícitas** da DACL (as herdadas vêm da pasta de
    destino), com a proteção contra herança do original; das pastas
    mais rasas para as mais fundas, depois das datas e antes de
    publicar; feito **como o usuário** (sob o serviço, personificando).
    Dono: só se o Windows deixar; trocar o dono para o próprio usuário é
    pulado; recusado (sem privilégio) fica o de quem restaurou
    (`permissionsOwnerKept`). DACL nula (todos podem tudo) não é
    aplicada. Falha vira aviso (o conteúdo já foi conferido). A
    restauração de uma versão de arquivo (linha do tempo) não aplica
    permissões.
9.  **Linha do tempo**: "metadados mudaram" compara criação,
    modificação e atributos e, quando os dois snapshots são v4, as
    permissões e os fluxos de fato; a data de mudança sozinha não conta
    (evita marcar tudo na primeira cópia depois da atualização).
10. Sem dependências novas (APIs do Windows pelo `windows-sys` que já
    estava).

**Alternativas.** Descritor binário em vez de SDDL (rejeitada: SDDL é
legível na depuração e o Windows converte nos dois sentidos); guardar a
SACL (rejeitada: exige `SeSecurityPrivilege`, não é do usuário);
aplicar permissões sempre (rejeitada: permissões de outro computador ou
usuário podem trancar quem restaurou fora dos arquivos); aplicar também
as herdadas como explícitas (rejeitada: congela a herança e diverge da
pasta de destino); ler fluxos com `BackupRead` (rejeitada: mistura tudo
num fluxo só; `FileStreamInfo` + abrir `arquivo:fluxo` reaproveita o
caminho do conteúdo); hard link entre snapshots (rejeitada: não há o
que ligar fora da restauração).

**Consequências.** Riscos R115–R117; R24 resolvido. Um binário anterior
mostra snapshots v4 como `DEGRADADO` (`manifest.unsupported_version`),
recusa restaurá-los, não altera nada, a coleta de lixo antiga se recusa
a apagar ("não se sabe o que ele usa") e ele continua gravando
snapshots v3 que o binário novo lê (conferido, REPOSITORY_FORMAT.md
§10.11). Cada arquivo sem mudança custa uma abertura a mais no
incremental (para ler a data de mudança) — medido em §10.11.

## ADR-033 --- Retomada e ciclos pelo USN Journal (Fase "USN + R24", parte B, aceito)

**Contexto.** Até aqui todo ciclo do monitor percorria a pasta inteira:
listava cada subpasta e abria cada arquivo para comparar tamanho e
datas com o snapshot anterior. Com o monitor desligado (computador
desligado, serviço parado) o primeiro ciclo era sempre a pasta inteira,
e uma edição que mantém tamanho e datas iguais só era percebida se o
vigia estivesse rodando (WINDOWS_MONITORING.md §10, limites). O Windows
mantém, por volume NTFS, o USN Journal: um registro de tudo o que muda.
Aceite da fase: mudanças feitas com o monitor parado entram no backup
sem varrer a pasta inteira (medição antes/depois).

**Decisões.**

1.  **Só leitura, sem administrador.** `FSCTL_QUERY_USN_JOURNAL` e
    `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` (Windows 10 1709+) num handle
    da própria pasta monitorada, aberto só para ler atributos. Nesse
    modo os registros (V2/V3) vêm **sem nomes**: ID do item, ID da
    pasta-mãe, motivo e atributos. O PANDA **nunca** cria, altera ou
    apaga o journal; volume sem journal (FAT, exFAT, rede, journal
    desligado) segue como antes.
2.  **IDs → caminhos pelo snapshot anterior.** O manifest guarda o ID de
    cada item desde a versão 3. Registro cuja pasta-mãe é uma pasta do
    snapshot marca essa pasta para relistar; registro de um item do
    snapshot marca o item para reler (todos os nomes, se for hard link).
    Pasta criada ou trazida depois do snapshot é ligada à árvore pelos
    próprios registros (cadeia filho → mãe); o que não leva à árvore é
    de fora da pasta monitorada e é ignorado. Nada fora da pasta é
    aberto (sem `OpenFileById`).
3.  **Posição por pasta monitorada no catálogo** (migração 0014,
    `monitor_journal`): ID do journal, próxima posição e o snapshot-base
    com que ela vale. A posição é lida **antes** de percorrer a pasta e
    gravada na mesma transação que fecha o ciclo; o que mudar durante o
    ciclo fica para o próximo. Posição de outro snapshot-base (coleta,
    alerta, queda entre o commit e o fechamento) = conferência completa.
4.  **Ciclo pelo journal.** Só as pastas marcadas são listadas; os itens
    marcados (e os que levam até eles) são relidos do disco, mesmo com
    tamanho e datas iguais — o que melhora o limite antigo; o resto vem
    do snapshot-base sem tocar na pasta (só a conferência de que os
    objetos existem no repositório). Pastas com itens não copiados no
    snapshot anterior são sempre relistadas (nova tentativa).
5.  **Na dúvida, a pasta inteira.** Sem journal, journal recriado (outro
    ID ou posição à frente), registros já descartados pelo Windows, mais
    de 2 000 000 registros num ciclo, snapshot-base sem IDs de pasta,
    sem posição, leitura pela cópia de sombra, **pasta que voltou**
    depois de indisponível e **primeiro ciclo em disco removível** (pode
    ter sido mexido em outro computador) → conferência completa, com o
    motivo. A **conferência completa periódica** continua
    (`--conferencia`, padrão 1 h) como rede de segurança; nela, os itens
    que o journal viu mudar também são relidos.
6.  **Avisos do vigia** somam-se ao journal: o item é relido e a pasta
    dele relistada (uma pasta avisada como "alterada" não é relistada
    por isso; o que entra ou sai dela tem aviso próprio).
7.  **Primeiro ciclo ao iniciar** usa o journal (antes, sempre a pasta
    inteira); a periódica vem um intervalo depois.
8.  **Visível.** Cada ciclo diz como olhou a pasta (`monitor run`: pelo
    journal com N pastas relistadas, ou inteira com o motivo); `monitor
    status` (e o JSON, campo `journal`) mostra o último ciclo. Sem motivo
    novo de lacuna: lacuna continua sendo período sem observar; o
    journal só encurta a conferência.
9.  **Sem dependências novas** (feature `Win32_System_Ioctl` do
    `windows-sys` que já estava). Formato do repositório não muda.
10. **Conta do serviço** (`NT SERVICE\…`, sem administrador): provada na
    CI pelo teste de aceitação do agente (o ciclo seguinte ao primeiro
    sai pelo journal). Se o disco do runner descartável não tiver
    journal, o roteiro de teste o cria (o produto, nunca).

**Alternativas.** `FSCTL_READ_USN_JOURNAL` no volume (rejeitada: exige
administrador; o serviço não é); resolver IDs com `OpenFileById` +
`FSCTL_ENUM_USN_DATA`/MFT (rejeitada: abre itens fora da pasta e exige
mais privilégio; o snapshot já tem os IDs); confiar só no vigia
(rejeitada: perde tudo com o monitor parado e não vê nomes curtos 8.3);
posição por volume (rejeitada: pastas no mesmo disco teriam falhas
dependentes; reler o journal por pasta custa pouco, medido); criar o
journal quando falta (rejeitada: altera o sistema do usuário).

**Consequências.** Riscos R118–R120. Catálogo v14; um binário anterior
recusa o catálogo novo (como em toda migração) e volta pela cópia
`catalog-v13-pre-v14-…` sem perder nada além da posição (o primeiro
ciclo confere tudo). Repositório e snapshots não mudam. Medido
(WINDOWS_MONITORING.md §12): 50 000 arquivos com 10 mudados, 1 051 → 10
pastas listadas e ciclo de ~8,1 s → ~4,9 s (leitura do journal ~60 ms);
o resto do ciclo continua proporcional ao tamanho da pasta, e mudanças
espalhadas por todas as pastas não ganham nada.

## ADR-034 --- Robustez: fuzzing, quedas sorteadas, estresse e disco cheio (Fase 13a, aceito)

**Contexto.** A Fase 13 (qualidade e lançamento) foi dividida em 13a
(robustez), 13b (instalador, atualização, desinstalação) e 13c
(documentação, ensaio de restauração, versão candidata), com aprovações
separadas (plano aprovado em 2026-12-10). Já havia quedas do processo
em 11 pontos fixos do protocolo, testes de corrupção dirigidos e o
cargo-deny. Faltavam: entradas não confiáveis atacadas de forma
sistemática (fuzzing), quedas em instante qualquer (não só nos pontos
escolhidos), volumes grandes, disco cheio e um roteiro para queda de
energia de verdade.

**Decisões.**

1.  **Fuzzing em duas camadas, os mesmos alvos.** Crate `panda-fuzz`
    (workspace, Rust estável): os alvos e um executor com mutador
    determinístico que roda em **toda** execução da suíte (2 000
    mutações por alvo, mais as sementes e as regressões guardadas em
    `crates/panda-fuzz/regressoes/`). `fuzz/` (fora do workspace):
    os mesmos alvos no cargo-fuzz (libFuzzer guiado por cobertura +
    AddressSanitizer, Rust nightly), só no job de robustez. O nightly
    nunca compila o produto.
2.  **Alvos = o que vem de fora.** Arquivos do repositório (que podem
    vir de um disco alterado ou de um destino remoto): envelope claro e
    cifrado, descompressão, objeto, commit, manifest e cabeçalho;
    o pipe do serviço (um usuário comum fala com um serviço com mais
    privilégio); as linhas de controle do processo filho; as respostas
    do S3 e as reservas lidas do destino; chaves e textos (chave de
    recuperação, endereços SFTP/S3, SID, identificadores); registros
    do USN Journal.
3.  **Propriedades, não só "sem pânico".** Objeto alterado nunca é
    aceito com conteúdo diferente do gravado (nos dois formatos); no
    formato 3, o mesmo para commit e manifest; descompressão nunca
    passa do limite; nome listado do S3 nunca vazio nem com `/`; linha
    de controle só vale com a marca.
4.  **Portas de fuzzing sem feature.** `#[doc(hidden)] pub mod fuzzing`
    nos crates (uma feature seria unificada no workspace e entraria nos
    executáveis). A leitura de commit, manifest e cabeçalho e as
    listagens do S3 viraram funções que recebem bytes/texto, chamadas
    pelo próprio código normal: o fuzzing exercita exatamente o que
    roda.
5.  **Quedas sorteadas pelo executável real.** `tests/quedas.rs` da CLI:
    backup, coleta de lixo (com snapshot esquecido fora da janela) ou
    restauração, encerrados com `TerminateProcess` num instante
    sorteado até 1,3× a duração medida. Depois de cada queda:
    verificação completa, nenhum snapshot pela metade, todo concluído
    restaura exatamente a pasta do momento dele, restauração
    interrompida nunca publica destino incompleto, e o próximo backup
    funciona. Formatos 2 e 3; 6 rodadas por formato na suíte normal, 60
    no job; semente impressa (`PANDA_QUEDAS_SEED` repete).
6.  **Estresse fora da suíte normal.** `tests/estresse.rs` (ignorados;
    release no job): 100 000 arquivos, arquivo de 5 GiB (esparso, com
    marcas em volta de 2³²), 300 snapshots, e monitor + backups +
    coleta + verificação ao mesmo tempo (cada comando termina bem ou
    recusa por repositório ocupado). Imprime tempo e pico de memória
    medidos (`MEDIDA`); o único limite conferido é o teto de 2 GiB de
    memória por processo, contra crescimento sem controle. Sem metas de
    tempo inventadas.
7.  **Disco cheio só na CI.** `scripts/robustez/disco-cheio.ps1` cria um
    disco virtual de 96 MB (diskpart, administrador) e se recusa a
    rodar fora da CI.
8.  **Queda de energia real: roteiro, não teste automático.**
    `scripts/robustez/queda-de-energia-vm.ps1` desliga uma VM Hyper-V
    "na tomada" em instantes sorteados e confere tudo depois de religar.
    Os runners não têm Hyper-V aninhado; até alguém rodar, o resultado
    é **não executado** (R18 continua aberto).
9.  **Job de robustez à parte** (`.github/workflows/robustez.yml`):
    toda noite e sob demanda; não bloqueia o push.
10. **Uma dependência nova, só no fuzzing**: `libfuzzer-sys` 0.4.13
    (rust-fuzz; Apache-2.0/MIT/NCSA), em `fuzz/`, fora do workspace;
    nada dela entra nos executáveis. Ferramentas: cargo-fuzz 0.13.2 e o
    Rust nightly, só no job.

**Alternativas.** `proptest`/`arbitrary` na suíte (rejeitada:
dependências novas sem guia por cobertura; o mutador próprio tem ~150
linhas); só cargo-fuzz (rejeitada: nightly na suíte normal); fuzzing num
runner Linux (rejeitada: os crates dependem do Windows); AFL (sem
suporte a Windows); feature `fuzzing` (rejeitada, decisão 4); quedas só
nos pontos fixos (mantidas, mas não cobrem o instante qualquer).

**Consequências.** Riscos R121–R124. Nenhuma mudança de formato,
catálogo ou comportamento, exceto a correção abaixo.
Defeito achado pelo fuzzing na primeira rodada grande e corrigido:
data HTTP (`Date`, `Last-Modified`) anterior a 1601 vinda de um servidor
S3 derrubava o processo (a conversão do `time` para o relógio do Windows
entra em pânico); agora a data é recusada (`None`) e a entrada ficou em
`crates/panda-fuzz/regressoes/s3_listing/`. A revisão dos alvos também
corrigiu o SECURITY.md §6, que dizia "manifest autenticado" sem dizer
que isso só vale no formato 3. Medições e resultados em TESTING.md §20.

## ADR-035 --- Instalador, atualização e desinstalação (Fase 13b, aceito)

**Contexto.** Até a Fase 13a o PANDA BACKUP só existia como executáveis
soltos e o serviço era instalado à mão (`agente instalar`, ADR-025). O
plano da 13b (aprovado em 2026-12-10) pede instalador por máquina com o
WebView2, atualização por cima que preserva os dados, desinstalação que
nunca apaga backups, assinatura pronta para quando houver certificado e
testes de instalação de verdade.

**Decisões.**

1.  **NSIS do próprio Tauri, configurado à parte.** A configuração normal
    (`tauri.conf.json`) continua sem empacotar; o instalador usa
    `tauri.instalador.conf.json` por cima dela, pelo
    `scripts/instalador/gerar.ps1` (compila a CLI e a bandeja em release,
    copia as duas como executáveis que vão junto e roda `tauri build`).
    Assim `cargo build`, `clippy` e os testes não dependem das cópias.
2.  **Por máquina, em `%ProgramFiles%\PANDA BACKUP`** (app, CLI e
    bandeja). O serviço continua com a cópia própria em
    `%ProgramFiles%\PandaBackup` (ADR-025): remover o serviço pelo app
    não pode apagar a CLI que o app usa, e o código do serviço continua
    numa pasta em que só administradores gravam.
3.  **Serviço na instalação.** Silenciosa (`/S`) e passiva (`/P`):
    instala, menos com `/SEMSERVICO`. Com interface: pergunta (Sim é o
    padrão). Já instalado: sempre atualizado. A "entrega" dos backups ao
    serviço (adoção) continua no app, com o usuário, porque é ela que
    leva o catálogo e as chaves.
4.  **Atualização por cima = rodar o instalador novo.** Depois de copiar
    os arquivos, `agente pos-instalacao` chama `agente atualizar`: para o
    serviço (parada ordenada), troca a CLI e a bandeja da pasta dele
    guardando a versão anterior ao lado (renomear funciona com a bandeja
    aberta), reaplica a configuração e inicia; se o serviço não voltar a
    rodar, devolve os executáveis anteriores e o inicia de novo. Dados
    não mudam; as migrações do catálogo seguem como sempre (cópia antes).
    Bandejas abertas continuam na versão anterior até o próximo login.
5.  **Versão anterior por cima de uma mais nova: recusada** em três
    lugares: o modelo do Tauri (silenciosa/passiva, `allowDowngrades:
    false`), o gancho ao abrir o instalador com interface (o modelo
    deixaria "desinstalar antes de instalar") e o próprio `agente
    atualizar` (compara com `--version` do executável instalado). Motivo:
    o catálogo pode já ter sido migrado para a versão nova.
6.  **Desinstalação.** `agente pre-desinstalacao` remove o serviço antes
    de apagar os arquivos; se ele ainda guarda os backups (adoção), ou a
    remoção falha, a desinstalação é **cancelada sem remover nada** e o
    usuário recebe uma janela dizendo o que fazer (Configurações > Serviço
    > Devolver). Catálogo, chaves, configurações, dados do serviço e
    repositórios **nunca** são apagados; no fim, uma janela diz onde eles
    ficaram. A caixa "apagar dados" do modelo só apaga o cache da janela
    (WebView2) e o texto agora diz isso.
7.  **Atualização com interface.** A página do modelo "desinstalar antes
    de instalar" roda o desinstalador da versão instalada; o instalador
    novo define `PANDA_BACKUP_ATUALIZANDO=1` ao abrir (só quando é
    atualização) e o desinstalador, que herda a variável, não remove o
    serviço nem mostra a mensagem final.
8.  **Sem mexer no PATH** (mudança do plano: o PATH entraria só se o
    usuário marcasse). Editar o PATH pelo NSIS esbarra no limite de
    tamanho de texto dele e pode **truncar o PATH do computador**; o
    ganho (digitar `pandabackup-cli` sem o caminho) não paga o risco. O
    caminho da CLI fica documentado.
9.  **WebView2** pelo instalador pequeno embutido (baixa o WebView2 só se
    faltar; Windows 10/11 atualizados já têm). Sem atualização automática
    pela internet: o app não consulta servidor nenhum.
10. **Assinatura pronta, desligada.** `gerar.ps1 -Assinar` assina app,
    CLI, bandeja, desinstalador e instalador pelo `assinar.ps1`
    (signtool, SHA-256, carimbo de tempo RFC 3161) com o certificado de
    `PANDA_CERT_PFX`; sem certificado, recusa. A CI assina com um
    certificado de teste criado no próprio runner e confere a impressão
    digital em todos os executáveis instalados. Sempre sai o
    `.sha256` do instalador. Comprar o certificado é decisão do usuário.
11. **Uma versão para tudo** (0.13.0 agora; `1.0.0-rc.1` na 13c):
    workspace, `tauri.conf.json` e `package.json`, conferidos por teste.
12. **Ganchos e idioma próprios, presos ao tauri-cli 2.13.0.** Os ganchos
    (`nsis/ganchos.nsh`) usam a ordem do modelo dessa versão (as funções
    ficam no gancho do fim das páginas, depois das definições) e o
    arquivo de idioma substitui o do modelo (mesmas 28 chaves, conferidas
    por teste). Um aviso conhecido do makensis fica (6040,
    `choowHowToInstall`, grafia antiga lida só como reserva).

**Alternativas.** WiX/MSI (rejeitada: o serviço e a adoção precisam de
lógica que no MSI vira ação personalizada; o NSIS do Tauri já tem
WebView2 e ganchos); instalador por usuário (rejeitada: serviço e
executável em pasta do usuário, decisão 2); modelo NSIS inteiro próprio
(rejeitada: manter uma cópia do modelo; os ganchos bastam); atualizador
automático do Tauri (rejeitado: rede e chave de atualização; fica para
depois, se o usuário quiser); PATH pelo NSIS (decisão 8).

**Consequências.** Riscos R125–R130. Nenhuma mudança de formato nem de
catálogo. Testes em TESTING.md §21.

## ADR-036 --- Documentação do usuário, ensaio de restauração e revisão de segurança (Fase 13c, aceito)

**Contexto.** Aceite da Fase 13 (ROADMAP): matriz de testes aprovada,
ensaio de restauração documentado, nenhuma vulnerabilidade crítica
conhecida, procedimento de migração e rollback. Plano da 13c aprovado em
2026-12-10.

**Decisões.**

1.  **Manual do usuário em Markdown** (`docs/usuario/`, 8 capítulos +
    "Perdi o computador"), para leigo, escrito a partir das telas e da
    CLI reais (nada descrito que não exista) e revisado contra o código.
2.  **Ensaio de restauração automático na CI**
    (`scripts/ensaio/ensaio-restauracao.ps1`, job Instalador): perda do
    computador simulada (catálogo, chaves e originais apagados, repositório
    em outro caminho), instalação do zero e recuperação **só com a chave de
    recuperação**, com conferência byte a byte de cada snapshot, senha nova
    pela chave e tempo medido. Só na CI: apaga dados do usuário do Windows.
3.  **Rollback testado de verdade**: o teste do instalador instala a
    versão anterior depois de desinstalar a nova, com os mesmos dados.
    Procedimento completo (com a cópia prévia do catálogo) em
    `docs/MIGRACAO_E_ROLLBACK.md`; o caso com migração de esquema vai ao
    roteiro manual (não há versão publicada anterior).
4.  **Roteiro de teste manual** (`docs/ROTEIRO_TESTE_MANUAL.md`) para o
    que a CI não faz: instalador com interface (R130), rollback com
    migração, queda de energia em VM (R122), S3 imutável na AWS (R89),
    assinatura (R125).
5.  **Revisão de segurança independente do código sensível**, com cada
    achado conferido no código antes de corrigir
    (`docs/REVISAO_SEGURANCA_13C.md`). Dois achados de severidade Alta
    (permissões seguindo junções na entrega/devolução ao serviço; pasta
    de dados do serviço criada antes por usuário comum), um Médio (pipe
    ocupável por qualquer usuário) e cinco Baixos, **todos corrigidos**
    nesta fase, com testes.
6.  **Troca de permissões de árvore própria** (`panda_fs_windows::tree_acl`)
    no lugar de `TreeSetNamedSecurityInfoW`: sem seguir links, recusando
    caminho que passe por um, pastas presas sem compartilhar exclusão,
    listagem e gravação pelo handle; hard links não tocados (avisados,
    R131).
7.  **Pasta de dados do serviço**: dono Administradores; a instalação
    recusa (sem apagar) pasta que seja link ou de outro dono.
8.  **Pipe do serviço**: prazo para o primeiro pedido, vagas por sessão do
    Windows, espera limitada pela leitura do cliente.
9.  **Restauração sempre em caminhos `\\?\`**: nomes reservados do
    Windows viram arquivos comuns.
10. **Correções na janela achadas ao escrever o manual**: conferência
    completa e restauração de cópia SFTP/S3 pedem a pasta onde baixar
    (antes falhavam); texto da aba Serviço corrigido.
11. **Versão `1.0.0-rc.1` adiada** (mudança do plano): a 13c terminou com
    três pontos que mudam o que vai na versão candidata (R45 sem aviso
    nem revisão profissional; R134/R135, recuperação sem a janela; R124,
    desempenho com muitos arquivos pequenos, já marcado para etapa
    própria antes da candidata). A versão continua 0.13.0 até o usuário
    decidir esses pontos.

**Alternativas.** Manual dentro do app (rejeitada pelo usuário no plano:
Markdown no repositório); ensaio só manual (rejeitada: a CI repete a
cada mudança); corrigir só os achados Altos (rejeitada: os Baixos eram
baratos e o Médio derrubava o serviço); manter `TreeSetNamedSecurityInfoW`
conferindo links antes (rejeitada: corrida entre conferir e aplicar);
gerar a versão candidata assim mesmo (rejeitada, decisão 11).

**Consequências.** Riscos R131–R135; R45 corrigido no registro (o aviso
citado na mitigação não existia mais). Nenhuma mudança de formato nem de
catálogo. Testes em TESTING.md §22.

**Correção (13d).** A afirmação acima sobre o R45 estava errada: a
CLI mostra o aviso de criptografia não auditada em toda gravação
(`panda_engine::ENCRYPTED_WARNING`); a busca da 13c usou o texto errado.
Só a **janela** não mostrava aviso nenhum (corrigido na 13d). O mesmo
vale para "R45 sem aviso" na decisão 11.

## ADR-037 --- Aviso do R45, pacote para revisores e recuperação pela janela (Fase 13d, aceito)

**Contexto.** Antes da versão candidata, o usuário pediu (2026-12-10)
o aviso de criptografia não auditada (R45) e o pacote para os revisores
externos, mais R134 (abrir repositório existente pela janela) e R135
(recuperar só de uma cópia SFTP/S3). Plano da 13d aprovado em
2026-12-10, com R135 também na janela e o texto do aviso aprovado.

**Decisões.**

1.  **Aviso na janela** (`apps/desktop/src/notices.ts`): "A criptografia
    do PANDA BACKUP ainda não foi auditada por especialistas
    independentes. Mantenha sempre outra cópia dos seus dados
    importantes." Na tela de boas-vindas, na criação e na abertura de
    repositório, no manual e no README. A CLI já mostrava o equivalente
    em toda gravação (`ENCRYPTED_WARNING`); não foi duplicado. Sai quando
    a auditoria fechar o R45.
2.  **Pacote para revisores** em `docs/revisao-criptografia/` (desenho,
    ameaças, mapa do código, testes e vetores, 25 perguntas). Montado por
    um agente a partir do código; as divergências que ele achou foram
    conferidas e as 7 confirmadas corrigidas nos documentos (nenhuma
    mudança de código ou formato). A mais séria: a tabela GEAR não é
    "embaralhada", recebe XOR com uma semente de 64 bits, e os documentos
    afirmavam que os tamanhos dos pedaços não identificam conteúdo
    conhecido (R43 corrigido; pergunta central para os revisores).
3.  **`repo abrir <pasta> [--lembrar]`**: confere senha ou chave de
    recuperação, registra, conta as versões, não altera o repositório.
    Comando próprio em vez de reaproveitar `catalog sync` (nome claro
    para o guia; conta versões e lembra a chave). Pelo serviço exige
    administrador, como `catalog sync`.
4.  **`destino recuperar`** sem cadastro, reaproveitando o download
    conferido (`fetch_copy`, parte comum de `download_copy`): só cópia
    cifrada (sem repositório esperado, uma cópia em claro abriria sem
    senha com o conteúdo do servidor); SFTP só com a impressão digital
    confirmada; credencial pedida e não guardada (não há destino
    cadastrado onde guardar); a pasta local não pode ser nem conter
    repositório registrado; recusado pelo serviço (computador novo, antes
    da entrega ao serviço). Não abre a cópia sozinho: o passo seguinte é
    `repo abrir`, que confere a senha.
5.  **Janela**: "Abrir repositório existente" em Meus backups, com a
    origem Pasta, Servidor SFTP ou Bucket S3 (com data opcional para
    bucket com versões). Com servidor, baixa e abre em sequência; se a
    senha estiver errada, a nova tentativa não baixa de novo; cópia
    incompleta não é aberta. Pela chave de recuperação, a janela lembra
    de criar senha nova.
6.  **Ensaio de restauração** segue o guia (`repo abrir`) e ganha o
    passo 5, "só com a cópia no servidor SFTP" (servidor de teste no job
    Instalador, obrigatório na CI). S3 fica nos testes da CLI contra o
    servidor S3 de teste (job Windows).

**Alternativas.** `catalog sync` com texto novo no guia (rejeitada: não
conta versões nem lembra a chave, e "sync" não diz nada a um leigo);
cadastrar o destino na recuperação (rejeitada: o cadastro exige o
repositório local, que ainda não existe, e guardaria a credencial antes
de a pessoa decidir); abrir a cópia remota sem baixar (rejeitada: o
motor só abre repositório local; baixar conferindo é o caminho já
testado).

**Consequências.** R134 e R135 resolvidos; R39, R43 e R45 corrigidos no
registro. Nenhuma mudança de formato nem de catálogo (eventos de
auditoria novos: `repository.opened_existing`, `copy.recovered`). Testes
em TESTING.md §23.

## ADR-038 --- Desempenho com muitos arquivos pequenos (Fase 13e, aceito)

**Contexto.** R124: na CI, ~12,7 ms por arquivo pequeno no backup e
~7,6 ms na restauração (100 000 arquivos: 21 e 13 min). Plano da 13e
aprovado em 2026-12-10: medir antes de mexer; parar e propor se a
solução exigir formato novo.

**Decisões.**

1.  **Tempo por etapa dentro do programa** (`panda_fs_windows::perf`),
    sem dependência nova. Desligado por padrão; `PANDA_PERFIL=1` liga e a
    CLI imprime no fim uma linha `{"perfil": [...]}` na saída de erros,
    só com nome da etapa, contagem e tempo (nenhum caminho, nome ou
    conteúdo; conferido por teste). O teste de estresse liga e imprime
    uma linha `MEDIDA` por etapa.
2.  **Causa medida.** Reabrir um arquivo recém-gravado faz o antivírus
    do Windows examiná-lo antes de liberar a leitura. Experimento
    isolado (executável Rust mínimo, mesma sequência temporário → flush
    → rename → reabrir): 3,4 ms com conteúdo binário de aparência
    aleatória (como os objetos) contra 0,24 ms com texto. Os objetos eram
    reabertos para a conferência logo depois de publicados, e a fila do
    antivírus atrasava até a abertura dos arquivos de origem (4,9 ms por
    arquivo; 0,05 ms depois da correção). Na restauração, a releitura do
    arquivo restaurado custava 4,4–5,3 ms.
3.  **Releitura pelo mesmo handle, depois do flush.** Objeto: o
    temporário é aberto para leitura e escrita, gravado, recebe flush e
    é relido do começo pelo mesmo handle; só se o conteúdo confere vem o
    rename sem substituir. Antes, a releitura vinha depois do rename: um
    objeto que não conferisse já estava publicado (o snapshot falhava, mas
    o arquivo ficava). Agora ele nunca é publicado (o temporário é
    apagado). Restauração: o arquivo (e cada fluxo) é criado para leitura
    e escrita e relido pelo mesmo handle. A garantia é a mesma de antes:
    as duas releituras podem vir do cache do Windows (R23). O que deixa de
    existir é a conferência depois do rename; o rename sem substituir com
    sucesso garante que o nome definitivo é o temporário conferido.
4.  **Sem gravação em paralelo, por enquanto.** O plano previa até 4
    gravações ao mesmo tempo. Medido nesta máquina (SSD NVMe): o flush de
    arquivos pequenos cai de 1,78 para 1,33 ms com 4 em paralelo (~25%);
    o próprio NTFS enfileira os flushes. O ganho não paga o risco de
    mudar a ordem das gravações, que é o que os testes de queda conferem.
5.  **Sem agrupar arquivos (packs).** O que sobra por arquivo é o flush e
    o rename com write-through de cada objeto (~2,6 ms no backup) e o
    flush de cada arquivo restaurado (~1,5 ms). Só agrupar vários
    arquivos pequenos num objeto diminui isso, e isso é formato novo do
    repositório: fica como proposta separada, se o usuário quiser.
6.  **Nada contorna o antivírus.** O programa não pede exclusões nem
    desliga proteção; só deixa de reabrir o que acabou de gravar.
7.  **Versão candidata `1.0.0-rc.1`** em workspace, `tauri.conf.json` e
    `package.json` (o teste de versão única confere), com
    `NOTAS_DA_VERSAO.md` (avisos de R45, R125, R122 e R130 no topo). O
    instalador é gerado só nesta máquina, com o SHA-256; nada é
    instalado aqui, nenhuma tag nem release no GitHub (publicar é decisão
    do usuário). O teste de atualização da CI gera a "versão acima" como
    `1.0.1`, maior que `1.0.0-rc.1` pela ordem do SemVer.

**Alternativas.** Pedir ao usuário uma exclusão do antivírus para o
repositório (rejeitada: diminui a proteção da máquina); reler pelo nome
num segundo momento, em lote (rejeitada: o exame acontece na reabertura
de qualquer forma); profiler externo (rejeitado: contadores próprios
servem na CI sem instalar nada).

**Consequências.** R124 reduzido (números em TESTING.md §24); R39
atualizado. Nova ação de falha só para testes (`CorruptReadBack`).
Nenhuma mudança de formato nem de catálogo.

## ADR-039 --- Pacotes para pedaços pequenos: prova de conceito e proposta do formato 4 (Fase 14a: medição aceita; formato 4 feito na 14b, ADR-040)

**Contexto.** Depois da 13e (ADR-038), o custo que sobra por arquivo
pequeno no backup é o flush e o rename de cada objeto (R39). Agrupar
pedaços exige formato novo; o usuário aprovou em 2026-12-10 só a medição
(14a), fora do produto.

**Resultado da 14a** (TESTING.md §25, `tools/pack-poc`):

1.  Pacotes de 4–16 MiB baixam a gravação de cada pedaço pequeno de
    2,5 ms para 0,009 ms nesta máquina e de 10,1 ms para 0,012 ms no
    disco C: do runner da CI (o mesmo disco do estresse do produto).
    Ler de volta: 0,1 → 0,004 ms.
2.  O custo do formato atual depende muito do disco (0,6–0,9 ms no D: do
    runner, 10 ms no C:); com pacotes, fica perto de zero em todos.
3.  Gravar em paralelo piora em 11 de 14 comparações: descartado de vez.
4.  A restauração **não** melhora com pacotes: o custo é o flush de cada
    arquivo do usuário restaurado (4,9–5,9 ms), que é o que garante que o
    arquivo está no disco antes de a pasta ser publicada.
5.  Estimativa (não medida no produto): com pacotes, o backup completo de
    100 000 arquivos pequenos no disco lento da CI passaria de ~14 min
    para o custo de ler, calcular o hash e registrar cada arquivo
    (~0,3–0,5 ms por arquivo medidos na 13e), ou seja, poucos minutos.

**Proposta para a 14b (só com aprovação):**

1.  **Formato 4, só para repositórios novos.** Formatos 1–3 continuam
    como estão, sem conversão automática; binários antigos recusam o
    formato 4 pela versão do cabeçalho (teste de rollback).
2.  **Todos os pedaços em pacotes** de ~16 MiB (um caminho só para
    gravar, ler, verificar e coletar), em `packs\xx\<id>`.
3.  **Cifra por pedaço igual à de hoje**: cada pedaço continua num
    envelope XChaCha20-Poly1305 próprio, autenticado com o id dele; o
    pacote acrescenta um índice cifrado no fim (id, posição, tamanho,
    chave) com a chave de metadados. Quem olha o repositório passa a ver
    só o tamanho dos pacotes, não o de cada pedaço (melhora o R43).
4.  **Manifests continuam citando só o id do pedaço.** A localização vem
    dos índices dos pacotes; o catálogo guarda uma cópia derivada, que
    pode ser refeita lendo os índices.
5.  **Mesma ordem de gravação**: o pacote fica na memória até ~16 MiB,
    é publicado com flush e conferido antes do rename (ADR-038); manifest
    e commit só depois de todos os pacotes do snapshot. Queda antes do
    commit: o snapshot não existe e os pacotes soltos são coletados
    depois.
6.  **Coleta com reempacotamento** depois do período de segurança:
    pacote sem nenhum pedaço vivo é apagado; pacote com boa parte morta
    tem os pedaços vivos copiados para um pacote novo, publicado antes de
    o antigo ser apagado (um pedaço em dois pacotes por um tempo é
    permitido). É a parte de maior risco; testes de queda em cada passo.
7.  **Cópias (pasta, SFTP, S3)** enviam pacotes em vez de objetos (muito
    menos arquivos); no S3 a trava de retenção vale por pacote.
8.  **Sub-fases**: 14b gravação, leitura, verificação e restauração;
    14c coleta com reempacotamento, cópias e S3; cada uma com aprovação.
    Pacote dos revisores atualizado (o formato cifrado muda).

**Alternativas.** Só os pedaços pequenos em pacotes, os grandes como
objetos (rejeitada na proposta: dois caminhos em tudo); gravar em
paralelo (rejeitada pela medição); aceitar o custo atual (possível: o
backup incremental do monitor só relê o que mudou; o custo pesa no
primeiro backup e em pastas com muitos arquivos novos).

**Situação.** A medição (14a) foi aprovada pelo usuário em 2026-12-11. Em 2026-12-11 o usuário aprovou fazer a 14b antes da auditoria (R45) e o plano dela; o desenho final está no ADR-040, que corrige três pontos desta proposta: (a) o tamanho de cada pedaço continua legível por quem tem o conteúdo do pacote (o prefixo do envelope traz o tamanho em claro), então o ganho no R43 é parcial; (b) o mapa pedaço → pacote fica no repositório (`index\`), não no catálogo, porque as cópias precisam dele; (c) a 1.0.0-rc.1 recusa o formato 4 com a mensagem genérica de cabeçalho inválido.

**Consequências.** Nada do aplicativo mudou na 14a. Job sob demanda
`pacotes` no workflow de robustez. A decisão de fazer a 14b, e se antes
da auditoria (R45), é do usuário.

## ADR-040 --- Formato 4: pedaços em pacotes (Fase 14b, aceito)

**Contexto.** ADR-039 (medição aprovada) e aprovação do usuário em
2026-12-11 para fazer a 14b antes da auditoria (R45). Formato completo em
REPOSITORY_FORMAT.md §15.

**Decisões.**

1.  **Envelope de cada pedaço igual ao do formato 3** (mesma chave,
    mesmo contexto autenticado com o id do pedaço). O tamanho de cada
    pedaço continua legível por quem tem o conteúdo do pacote; esconder
    exigiria mudar o envelope e ampliar a auditoria. Ganho no R43
    parcial: a listagem de arquivos só mostra pacotes de ~16 MiB.
2.  **Mapa pedaço → pacote no repositório** (`index\`, envelope cifrado
    com a chave de metadados), não no catálogo: as cópias e um computador
    novo precisam dele. Pode ser refeito a partir do índice que cada
    pacote leva no fim (`repo indice --refazer`).
3.  **Nome do pacote = BLAKE3 do arquivo inteiro**: confere sem a senha
    (cópias, inventário), como os manifests.
4.  **Pacotes de 16 MiB**, valor fixo no cabeçalho (outro é recusado);
    todos os pedaços em pacotes, inclusive os grandes (um caminho só).
5.  **Mesma ordem segura de gravação** (temporário → flush → releitura
    pelo mesmo handle e comparação → rename sem substituir), arquivo de
    índice a cada 64 pacotes (~1 GiB) e antes do manifest: um backup
    grande que cai no meio não perde o que já gravou.
6.  **Coleta simples**: apaga só pacotes sem nenhum pedaço em uso, e
    pacote fora do índice só depois de ler o índice dele e confirmar que
    cada pedaço em uso também está num pacote indexado. Índice com
    arquivo ilegível bloqueia a coleta. Reempacotar fica para a 14c.
7.  **Só pela opção escondida** `repo init --formato 4` e **sem cópias
    para destinos** até a 14c (recusado ao cadastrar e ao enviar, código
    `destination.format_not_supported`). O aplicativo continua criando o
    formato 3.
8.  **Monitor**: vigia `packs\` e `index\`; pacote tocado é conferido com
    a chave (`check_pack_file`), e pacote que não confere vira alerta.

**Alternativas.** Índice só no catálogo (rejeitada: cópias sem índice);
pacote nomeado por número aleatório (rejeitada: sem conferência sem
chave); esconder o tamanho dos pedaços cifrando o prefixo (adiada:
mudaria o envelope auditado); um arquivo de índice só, regravado a cada
backup (rejeitada: regravar tudo a cada backup e mais estrago numa queda).

**Riscos.** R136 (estrago maior: um setor ruim afeta vários arquivos);
índice inteiro na memória (estimativa ~100 bytes por pedaço; o estresse
da CI mede); a rc.1 recusa com mensagem genérica (NOTAS).

**Situação.** Implementado na 14b e aprovado pelo usuário em 2026-12-11 (CI 48805380828 e Robustez 48789916242 verdes; medição em TESTING §26). Reempacotamento, cópias com pacotes e formato 4 como padrão ficam para a 14c, com aprovação própria.

## ADR-041 --- Formato 4 completo e padrão (Fase 14c, aceito)

**Contexto.** ADR-040 (núcleo do formato 4, aceito em 2026-12-11). Plano da
14c aprovado pelo usuário em 2026-12-11. Formato em REPOSITORY_FORMAT.md
§15.5 e §15.8.

**Decisões.**

1.  **Reempacotamento na coleta**, nunca durante o backup: pacote com
    pelo menos 1/4 sem uso, ou pacotes pequenos (menos de 4 MiB) que
    juntos passam de 4 MiB. Pedaços em uso conferidos com a chave e
    copiados **byte a byte** (o mesmo envelope; sem decifrar e recifrar).
    Pacote que não confere fica intocado e listado.
2.  **Auditoria de nonces**: o mesmo envelope em dois pacotes (mesmo id
    de pedaço, mesmo nonce) é contado à parte (`sameEnvelope`), não como
    reuso; nonce repetido com id diferente continua sendo problema.
3.  **Cópias com pacotes** em pasta, SFTP e S3, com a regra de sempre: o
    envio só acrescenta. Ordem: pacotes → índices → manifests → commits.
    Os pacotes substituídos por um reempacotamento ficam na cópia (R137).
4.  **Índice compacto**: lista ordenada de (8 bytes do id, pacote,
    entrada) e um mapa só para os pacotes do backup em andamento; o id
    inteiro fica só na entrada do pacote. Medido: 176 → 65 bytes por
    pedaço (TESTING §27).
5.  **Formato 4 padrão** para repositórios novos (`repo init` sem opção,
    e portanto o aplicativo e o serviço). `--formato 3` (escondido) ainda
    cria o formato 3. **Sem conversão** dos repositórios existentes.
6.  **Aplicativo**: quando a limpeza é bloqueada por índice danificado,
    oferece "Refazer o índice" (pede administrador quando o serviço
    cuida do repositório, como a coleta). O espaço liberado mostrado
    desconta os pacotes novos.
7.  **Compatibilidade**: repositório de exemplo do formato 4
    (`repo-v4-fase14c`) nos testes, para versões futuras terem de abri-lo.
8.  **Versão 1.0.0-rc.2**, instalador gerado só localmente e release em
    rascunho; publicar é decisão do usuário.

**Alternativas.** Recifrar ao reempacotar (rejeitada por ora: mais CPU e
mais código no caminho auditado; pergunta P26 aos revisores); apagar
pacotes antigos nas cópias (rejeitada: quebraria a regra "a cópia só
acrescenta", que protege contra quem controla o computador); converter
repositórios do formato 3 (adiada: pedido do usuário, se quiser);
reempacotar durante o backup (rejeitada: backup mais lento e mais pontos
de falha no caminho mais usado).

**Riscos.** R136 (estrago maior por pacote), R137 (cópia cresce), R138
(índice na memória). R39 resolvido para repositórios novos.

**Situação.** **Aceito** em 2026-12-11 (aprovado pelo usuário; CI e robustez verdes).

## ADR-042 --- Correções da revisão interna da criptografia (aceito)

**Contexto.** O usuário pediu, em 2026-12-11, que o R45 fosse adiantado.
Uma revisão interna por três agentes sem o contexto do autor
(`docs/revisao-criptografia/06-revisao-interna-2026-12-11.md`) achou 12
pontos na 1.0.0-rc.2. **Não substitui** a revisão independente. Junção
no `main` aprovada pelo usuário em 2026-12-11.

**Decisões.**

1.  Corrigir já o que é defeito de código e barato: pacote plantado que
    derrubava o processo (A1), coleta que confiava numa cópia não
    conferida (A2), fuzzing que não chegava à estrutura do pacote (A3),
    auditoria de nonces (A4), adoção sem conferir a pasta (A5), recusa de
    rebaixamento sem olhar objetos e pacotes (A6). Cada um com teste que
    falha sem a correção.
2.  Documentar como risco o que exige formato novo ou decisão do usuário:
    DPAPI do serviço sem BitLocker (R139), semente de 64 bits da divisão
    (R140), leitura sem plano B (R141), prova do Object Lock (R89), volta
    de versão do keyset (pré-requisito da rotação, R46).
3.  Kit de orçamento (`07-pedido-de-orcamento.md`); o envio é do usuário.

**Situação.** **Aceito** em 2026-12-11 (aprovado pelo usuário; juntado no `main` em f7ad268).

## ADR-043 --- Versão 1.0.0 sem certificado de assinatura (aceito)

**Contexto.** O instalador tem o pipeline de assinatura pronto (13b),
mas nunca houve certificado (R125). O serviço da Microsoft (Azure
Artifact Signing) não atende o Brasil; as alternativas são certificados
OV/IV pagos todo ano. Em 2026-12-16 o usuário decidiu não comprar e
liberou a versão final.

**Decisões.**

1.  Sem certificado de assinatura: o instalador continua sem assinatura;
    o Windows mostra o aviso do SmartScreen ("editor desconhecido"). A
    conferência de que o instalador é o original é o SHA-256 publicado na
    página da release. R125 fica aceito, não resolvido.
2.  O pipeline de assinatura continua no código e testado na CI com
    certificado de teste, para quando (se) houver certificado.
3.  Testes do S3 imutável passam a usar o SeaweedFS em Docker local
    (`scripts/s3-teste/docker/`), o mesmo servidor da CI; a conta de teste
    na AWS deixa de ser usada (TESTING §31).
4.  Versão `1.0.0`: as mesmas correções e formatos da rc.3, mais os
    textos do instalador (R130). O aviso de criptografia ainda sem revisão
    independente (R45) continua na janela e na CLI.

**Situação.** **Aceito** em 2026-12-16 (pedido do usuário).

## ADR-044 --- Formato 5: tabela da chave e preenchimento Padmé (R140, proposto)

**Contexto.** A revisão interna de 2026-12-11 (A8, R140) mostrou que a
divisão por conteúdo usa a tabela pública do `fastcdc` com um XOR de uma
semente de 64 bits e que os tamanhos dos pedaços ficam visíveis (no
formato 4, no prefixo de cada envelope dentro dos pacotes). Com texto
conhecido, a semente provavelmente pode ser recuperada e, com ela, quem
tem o repositório reconhece arquivos conhecidos. A auditoria externa
(R45) ainda não começou; o usuário aprovou em 2026-12-18 corrigir antes,
para os revisores verem o formato final.

**Decisões.**

1.  Formato 5 = formato 4 + tabela GEAR inteira derivada da chave de
    índice (HMAC-SHA-256 por entrada, domínio `cdc-gear/v2`) + objetos
    preenchidos até o tamanho Padmé dentro da cifra (codecs 2 e 3 no
    prefixo, que está na AAD). REPOSITORY_FORMAT §16.
2.  Padmé (e não blocos fixos ou potências de 2): esconde a maior parte
    dos bits do tamanho com acréscimo pequeno (estimativa ~1% nos pedaços
    padrão, no máximo ~3%), em vez de até 100%.
3.  Preenchimento só nos objetos: são eles que formam a sequência de
    tamanhos que reconhece arquivos. Manifests, commits e índices ficam
    como no formato 4 (tamanhos ligados à quantidade de arquivos, não ao
    conteúdo).
4.  O prefixo do envelope continua em claro (o tamanho arredondado
    continua legível). Cifrá-lo mudaria o envelope de todos os tipos e
    ampliaria a auditoria; fica para depois, se os revisores pedirem.
5.  Repositórios antigos **não** são convertidos: continuam lidos e
    gravados no formato deles. Repositórios novos nascem no 5. A
    conversão por comando prevista no plano ficou fora desta etapa: o
    caminho seguro (repositório novo e backups nele, o antigo continua
    restaurável) já existe e não arrisca dados; um comando de conversão
    será proposto à parte se for pedido.
6.  Testes: golden da tabela (entradas conferidas com o `hmac` do Python)
    e das fronteiras; Padmé conferido com implementação independente;
    forma única do preenchimento; codec do outro formato recusado mesmo
    autêntico; toda a suíte de pacotes rodando nos formatos 4 e 5; quedas
    em cada ponto (motor) e sorteadas (CLI) no formato 5; fuzzing com
    repositório formato 5; estresse de 100 000 arquivos nos formatos 3, 4
    e 5 na CI.

**Consequências.** R140 resolvido para repositórios novos (os do formato
4 continuam com o risco até o usuário criar um novo); R43 melhora (sem
semente a recuperar; tamanhos arredondados). Pacote dos revisores: P1 e
P29 passam a perguntar sobre o formato 5.

**Situação.** **Proposto** (aguardando aprovação do usuário).
