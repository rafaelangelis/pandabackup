# CLAUDE.md --- Instruções permanentes para Claude Code

## 1. Papel

Atue como arquiteto de software, engenheiro Rust/Windows, especialista
em armazenamento, segurança e testes. Desenvolva o PANDA BACKUP como
produto real. Não simule funcionalidades que ainda não existem.

## 2. Regras inegociáveis

1.  Leia `README.md`, `ROADMAP.md`, `ARCHITECTURE.md`, `SECURITY.md` e
    os documentos relacionados à tarefa antes de implementar.
2.  Trabalhe uma fase por vez. Ao concluir uma fase, apresente resumo,
    arquivos alterados, comandos executados, resultados dos testes,
    limitações e riscos. Aguarde aprovação explícita antes de iniciar a
    próxima fase.
3.  Não implemente funcionalidades futuras antecipadamente, exceto
    interfaces/contratos mínimos necessários e documentados.
4.  Não declare backup, replicação, verificação ou restauração como
    concluídos sem confirmação real.
5.  Nunca descarte silenciosamente eventos, arquivos, erros, versões ou
    dados.
6.  Nunca remova objetos do repositório sem cálculo seguro de
    referências, janela de segurança e teste de recuperação.
7.  Não armazene senhas, chaves ou tokens em texto puro, logs,
    telemetria ou mensagens de erro.
8.  Não invente métricas, economia de espaço ou porcentagens de
    compressão.
9.  Não faça chamadas de rede ou upload sem configuração e consentimento
    explícitos do usuário.
10. Não execute comandos destrutivos, formatação, exclusão de diretórios
    ou limpeza de repositório sem autorização explícita.
11. Não desative testes para fazer a compilação passar. Corrija a causa.
12. Prefira dependências mantidas, auditáveis e com licenças
    compatíveis. Registre versões e justificativas.
13. Toda alteração no formato persistente exige atualização de
    `REPOSITORY_FORMAT.md`, migração, testes de compatibilidade e
    estratégia de rollback.
14. Toda alteração no esquema do catálogo exige migração versionada e
    testes.
15. O aplicativo deve continuar funcional sem internet para backups
    locais.

## 3. Produto e escopo

-   Plataforma inicial: Windows 10/11 x64. Validar versões exatas e APIs
    suportadas; não presumir suporte idêntico em todas as edições.
-   Distribuição: aplicativo independente instalado no computador.
-   Interface: premium, moderna, tema claro e escuro.
-   Destinos planejados: discos locais/removíveis, SMB/NAS, SFTP, S3 e
    provedores de nuvem via adaptadores.
-   Monitoramento: contínuo, com fila persistente e reconciliação.
-   Motor: Rust.
-   Desktop: Tauri 2, React e TypeScript.
-   Banco de catálogo: SQLite com criptografia em repouso via SQLCipher
    ou solução equivalente tecnicamente validada.
-   Compressão: Zstandard.
-   Hash de conteúdo: BLAKE3.
-   Criptografia: biblioteca criptográfica reconhecida; avaliar
    XChaCha20-Poly1305 ou AES-256-GCM. Não criar criptografia própria.
-   KDF: Argon2id, com parâmetros calibrados e versionados.
-   Identificadores de blocos: HMAC com chave secreta do repositório,
    não hash público simples.

## 4. Ordem de prioridade

1.  Integridade e recuperabilidade.
2.  Segurança e confidencialidade.
3.  Consistência após falhas e desligamentos.
4.  Correção do monitoramento.
5.  Economia de armazenamento.
6.  Desempenho.
7.  Interface e conveniência.

## 5. Requisitos de engenharia

-   Rust estável; fixar toolchain em `rust-toolchain.toml`.
-   Workspace Cargo com crates pequenos e responsabilidades claras.
-   `cargo fmt --check`,
    `cargo clippy --all-targets --all-features -- -D warnings` e testes
    no CI.
-   TypeScript com verificação estrita.
-   Comunicação Tauri com comandos/eventos tipados e validação de
    entrada.
-   Privilégio mínimo. Não executar toda a aplicação como administrador.
-   Serviço Windows separado quando necessário, com identidade e ACLs
    mínimas.
-   Operações de arquivo seguras contra traversal, links simbólicos
    maliciosos e race conditions.
-   Logs estruturados com redaction de dados sensíveis.
-   Cancelamento cooperativo e retomada segura de tarefas.
-   Limites de memória, concorrência, tamanho de arquivo e fila
    configuráveis.
-   Não bloquear a thread de UI com operações de backup.

## 6. Arquitetura de crates sugerida

Ajustar após prova de conceito, evitando abstrações prematuras: -
`backup-domain`: tipos e regras de domínio. - `backup-engine`:
orquestração de jobs. - `filesystem-windows`: enumeração, watcher e
integração Windows. - `event-journal`: fila durável e reconciliação. -
`snapshot-manager`: captura consistente e integração VSS. - `chunker`:
CDC e limites de blocos. - `content-index`: índice e deduplicação. -
`compression`: Zstandard e políticas. - `crypto`: envelope de chaves,
AEAD e KDF. - `repository`: objetos, manifests, journal e formato. -
`catalog`: SQLite, migrações e transações. - `restore`: reconstrução e
validação. - `retention`: políticas e coleta de lixo. - `storage-api`:
contrato de provedores. - `storage-local`, `storage-smb`,
`storage-sftp`, `storage-s3`. - `windows-service`: serviço/worker do
Windows. - `desktop`: integração Tauri, sem lógica crítica de backup.

## 7. Regras para monitoramento

-   Não confiar apenas em `ReadDirectoryChangesW` nem apenas no USN
    Journal.
-   Implementar watcher para baixa latência e reconciliação por
    enumeração/USN quando disponível.
-   Persistir eventos antes de marcá-los como processados.
-   Tratar overflow, perda de journal, volume removido, mudança de
    volume e reinicialização.
-   Coalescer eventos somente quando for seguro; preservar estados que
    efetivamente foram capturados.
-   Debounce não pode ser apresentado como captura de cada salvamento.
-   Usar VSS quando necessário e tecnicamente possível para arquivos em
    uso; documentar limitações e privilégios.
-   Não prometer captura de cada estado intermediário de aplicativos que
    sobrescrevem rapidamente arquivos. Para consistência transacional,
    exigir integração específica da aplicação.

## 8. Regras para dados e repositório

-   Escrever objetos temporários, fazer flush apropriado, validar e
    então promover atomicamente quando o destino permitir.
-   Para destinos remotos, usar protocolo de commit por manifest e
    confirmação do provedor.
-   Manifestos devem ser versionados, autenticados e suficientes para
    reconstruir versões.
-   Catálogo é índice reconstruível; não é a única fonte de verdade.
-   Cada snapshot deve ter estado explícito: `pending`, `committed`,
    `failed`, `degraded`.
-   Nunca publicar snapshot `committed` antes de todos os objetos e
    manifestos necessários estarem duráveis e validados.
-   A deduplicação não pode permitir que a coleta de lixo remova blocos
    ainda referenciados.
-   Testar colisões, corrupção, truncamento e falhas durante commit.

## 9. Regras criptográficas

-   Usar bibliotecas reconhecidas; nunca implementar primitives
    manualmente.
-   AEAD com nonce único por chave. Definir e testar estratégia contra
    reutilização de nonce.
-   Separar chaves por finalidade via derivação com contexto/labels.
-   Envelopar chaves de dados com uma chave mestra.
-   A senha não é a chave de criptografia; usar Argon2id para derivar
    uma KEK.
-   Oferecer chave de recuperação independente e explicar que sua perda
    pode tornar dados irrecuperáveis.
-   Não guardar a chave mestra desprotegida no mesmo repositório.
-   Metadados, nomes e caminhos também são sensíveis; proteger catálogo
    e manifests.
-   Planejar rotação de chaves e versionamento criptográfico desde o
    primeiro formato.
-   Fazer threat modeling e revisão especializada antes de lançamento
    comercial.

## 10. Interface

-   Interface em português do Brasil inicialmente.
-   Menu lateral, dashboard, perfis, destinos, timeline, explorador,
    restauração, segurança, relatórios e configurações.
-   Tema claro e escuro; respeitar `prefers-reduced-motion`.
-   Animações não podem mascarar estado real ou bloquear controles.
-   Estados claros: monitorando, aguardando estabilidade, capturando,
    comprimindo, criptografando, enviando, verificando, concluído,
    degradado e erro.
-   Exibir economia calculada com métricas transparentes: bytes lógicos,
    bytes físicos, deduplicação e compressão separados.

## 11. Testes obrigatórios

Consultar `TESTING.md`. Testar restauração de cada snapshot, falhas de
energia simuladas, desconexão de destino, corrupção, fila lotada,
journal perdido, paths complexos, arquivos bloqueados e coleta de lixo.

## 12. Processo de trabalho por fase

Para cada fase: 1. Inspecionar o estado atual do repositório. 2.
Apresentar plano curto e arquivos a criar/alterar. 3. Implementar apenas
o escopo aprovado. 4. Executar formatadores, lint e testes relevantes.
5. Revisar riscos de segurança e compatibilidade. 6. Atualizar
documentação. 7. Apresentar evidências e aguardar aprovação.

## 13. Primeira solicitação ao iniciar um projeto vazio

Não comece implementando todo o produto. Execute apenas: - inventário do
ambiente e versões instaladas; - proposta de workspace e dependências; -
prova de conceito mínima para Tauri 2 + Rust + React no Windows; -
estrutura inicial de documentação e CI; - plano de testes de build.
Aguarde aprovação antes de criar o motor funcional.
