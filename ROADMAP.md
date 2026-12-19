# ROADMAP --- Plano de desenvolvimento

## Método

Desenvolvimento incremental com aprovação humana entre fases. As
estimativas são indicativas e não representam garantia de prazo. Não
avançar automaticamente.

## Fase 0 --- Descoberta e decisões

**Entregas:** inventário do ambiente, versão do Windows, arquitetura
x64, toolchain, prova de build Tauri/Rust, decisão de serviço Windows,
ADRs de dependências e riscos. **Aceite:** build reproduzível e decisões
documentadas. **Não fazer:** implementar backup real.

## Fase 1 --- Fundação

**Entregas:** workspace Cargo, frontend Tauri/React/TypeScript, logging
com redaction, configuração, migrações SQLite, CI e testes. **Aceite:**
aplicação abre; banco cria/migra; testes passam; nenhuma operação
destrutiva.

## Fase 2 --- Repositório local mínimo

**Entregas:** formato versionado, criação de repositório, escrita de
objeto temporário, manifest mínimo, commit transacional, verificação e
catálogo. **Aceite:** falhas injetadas não deixam snapshot falso como
concluído; ferramenta consegue verificar e listar snapshot.
**Observação:** ainda sem deduplicação global e sem nuvem.

## Fase 3 --- Backup inicial e restauração vertical

**Entregas:** selecionar pasta, enumerar arquivos, capturar conteúdo,
registrar snapshot, restaurar em diretório alternativo, verificar hash.
**Aceite:** teste round-trip em arquivos pequenos, grandes, vazios,
Unicode e nomes longos; conteúdo restaurado idêntico.

## Fase 4 --- Monitoramento contínuo Windows

**Entregas:** watcher, fila persistente, debounce configurável,
reconciliação, tratamento de overflow, retomada após reinício, suporte
inicial a NTFS. **Aceite:** criar/alterar/renomear/mover/excluir;
desconectar e reconectar; demonstrar que eventos perdidos são
reconciliados ou sinalizados. **Limite:** não prometer cada estado
intermediário de gravações rápidas.

## Fase 5 --- Versionamento e timeline

**Entregas:** versões por arquivo, snapshots, exclusões tombstone,
timeline por arquivo/pasta, comparação de metadados. **Aceite:**
recuperar versão selecionada sem alterar original; exclusões não
eliminam versões antigas.

## Fase 6 --- Chunking e deduplicação

**Entregas:** CDC, identificadores HMAC, índice de chunks, manifests com
referências, métricas de deduplicação. **Aceite:** arquivo com alteração
localizada reutiliza chunks estáveis; GC não remove chunks
referenciados; teste de colisão/índice. **Prova de conceito:** comparar
parâmetros de chunking e desempenho em arquivos de tipos diferentes.

## Fase 7 --- Compressão e criptografia

**Entregas:** Zstandard, envelope de chaves, Argon2id, AEAD, proteção de
metadados, chave de recuperação e rotação planejada. **Aceite:** senha
incorreta falha; alteração de ciphertext falha; nonce nunca reutilizado
na mesma chave; restauração íntegra. **Bloqueio:** revisão de segurança
antes de armazenar dados reais importantes.

## Fase 8 --- VSS e arquivos em uso

**Entregas:** integração VSS quando suportada, tratamento de
privilégios, snapshots consistentes e documentação de limites.
**Aceite:** cenários de arquivo aberto documentados e testados; fallback
seguro quando VSS indisponível. **Escopo aprovado (ADR-018):** só VSS e
arquivos em uso; ACLs/streams/hard links (R24) e USN Journal (R31) em
fases próprias; VSS só com o processo elevado até existir o auxiliar.

## Fase 9 --- Provedores de armazenamento

**Entregas em ordem:** disco local/removível, SMB/NAS, SFTP, S3
compatível; adaptadores de provedores comerciais depois. **Aceite:**
upload/download retomável, verificação remota, falhas de rede,
autenticação segura e commit de manifest. **Regra:** cada provedor passa
pela mesma suíte de conformidade. **Divisão aprovada (ADR-019):**
**9** = pasta (disco local, removível, SMB/NAS): o destino é uma cópia
do repositório, enviada depois do backup; **9b** = SFTP; **9c** = S3
compatível. Cada parte com aprovação própria. Envio automático depois do
backup fica para a fase do agente. **9 aprovada** (2026-12-05).
**9b (SFTP) aprovada** (2026-12-06, ADR-020): cadastro com
confirmação da chave do servidor, senha ou chave SSH (segredo com DPAPI),
envio retomável, conferência e restauração baixando a cópia.
**9c (S3) aprovada** (2026-12-06, ADR-021): bucket S3
compatível com gravações condicionais provadas, segredo com DPAPI, nada
apagado no servidor, conferência e restauração baixando a cópia.

## Fase 10 --- Retenção e coleta de lixo

**Entregas:** regras configuráveis, prévia de exclusão, marcação,
período de segurança, GC transacional e relatórios. **Aceite:** nenhum
chunk referenciado é removido em testes de concorrência e falha.
**Plano aprovado** (2026-12-06, ADR-022, 7 decisões): marca só no
catálogo (formato do repositório não muda), período de segurança de 7
dias (mínimo 1, sem atalho), o mais recente de cada pasta e os
danificados nunca marcados por regra, cópias não podadas, só CLI
(automação na fase do agente), sem dependências novas, migração 0010.
**Aprovada** (2026-12-06), com as decisões do relatório final: desfazer
pede a senha; o último íntegro e datas no futuro protegidos; `repo gc`
real; R75 fica com a proteção parcial (opção A); horário de verão
histórico também na exibição.

## Fase 11 --- Segurança e resiliência

**Entregas:** detecção de anomalias, pausa segura, proteção do
repositório, cópia externa/imutabilidade remota quando disponível,
auditoria e alertas. **Aceite:** falsos positivos tratados; ransomware
não é declarado detectado sem evidências; repositório remoto com
retenção validada.
**Plano aprovado** (2026-12-06, ADR-023, 10 decisões), dividido em:
**11** (esta) = detecção de atividade suspeita no backup do monitor,
pausa da pasta, congelamento das exclusões do repositório enquanto
houver alerta, alarme do repositório, auditoria exportável e alertas no
console; snapshot suspeito gravado e marcado; resolver com o
repositório aberto; migração 0011, sem dependências novas.
**Aprovada** (2026-12-07), com as 8 decisões do relatório final: pausa
sem lacuna (fila até retomar); bilhete só corrobora; `serde_json`
dependência normal do motor e `panda-crypto` só nos testes; dano novo
congela a coleta e resolver exige reabrir depois do dano; sem senha em
repositório sem criptografia ou com chave lembrada (R79); `monitor
remove` recusado com pausa de alerta; janela de 2 s das gravações do
próprio monitor (R81); erro passageiro de leitura não é dano (R82).

## Fase 11b --- Imutabilidade remota

**Entregas:** destino S3 com versionamento/Object Lock e credencial sem
permissão de apagar, validado num servidor real (não só no MinIO de
teste); retenção remota conferida. **Aceite:** uma credencial do
computador atacado não consegue apagar nem sobrescrever o que já foi
enviado dentro do prazo; restauração a partir do remoto depois de
"perder" o local.
**Plano aprovado** (2026-12-07, ADR-024): o dono do bucket configura
versionamento + Object Lock; o app prova a trava no cadastro (pasta
vazia), confere cada objeto enviado, estende a trava dos blocos antigos
(`s3:PutObjectRetention`), lê a cópia numa data (`--em`) e mostra a
linha do tempo (`destino historico`); migração 0012, sem dependências
novas. **Aprovada** (2026-12-07), com as 11 decisões do relatório final
(recomendações seguidas): GOVERNANCE só se a chave do app não contornar;
exceção dos dois `DELETE` no objeto de prova; extensão de todas as
versões (a fatia de chave antiga fica travada, R87). **Validada na AWS
S3** em 2026-12-12 (TESTING §29): cadastro, envio, trava estendida,
recuperação num computador novo, administrador da conta sem conseguir
apagar nem encurtar a trava, ataque detectado e cópia de antes dele
restaurada. Outros provedores (B2, R2, Wasabi) não testados (R89).

## Fase "Agente" --- Serviço Windows

Dividida em A e B (plano aprovado em 2026-12-07, ADR-025).

**Agente A (aprovada em 2026-12-08):** serviço em conta
virtual própria (`NT SERVICE\PandaBackup`, sem ser administrador),
início automático, monitor dentro do serviço, pipe local para a CLI
(cliente confere o processo do serviço), adoção dos repositórios (o
usuário comum só usa pelo serviço; UAC + senha para o que reduz
proteção), devolução, gravações no lado do usuário feitas como ele.
**Aceite:** teste de aceitação na CI (`scripts/agente-teste`): sem
elevação, o usuário não grava, não apaga nem lê o repositório adotado e
não resolve alertas, não pausa, não roda coleta; restauração na própria
pasta funciona; o monitor do serviço grava sozinho.

**Agente B:** dividida em B1 e B2 (plano aprovado em 2026-12-08,
ADR-026).

**Agente B1 (aprovada em 2026-12-08):** agendador dentro do
serviço (envio às cópias depois de cada snapshot e no mínimo diário,
conferências, verificação, retenção + coleta só com administrador e
prévia antes), comandos `agenda`, ícone na bandeja com avisos do
Windows sem caminhos, `repo init` pelo serviço (administrador).
**Aceite:** teste de aceitação na CI: envio automático depois do
snapshot do monitor, conferência e verificação agendadas, usuário sem
elevação não desliga tarefas nem mexe na retenção, retenção começa por
prévia e respeita o congelamento, rodada perdida roda depois de
reiniciar, bandeja instalada e só para o dono, `repo init` pelo serviço.

**Agente B2 (aprovada em 2026-12-08; ADR-027):** cópia de
sombra pelo serviço, desligada por padrão (`agente vss ligar`, conta no
grupo Operadores de Backup, medido no spike como o mínimo que funciona);
R53 mitigado (sobra para diferenças conferida antes de cada cópia,
mínimo 1 GiB); destinos em pasta de rede pelo serviço com usuário
cadastrado pelo administrador (R98). **Aceite:** teste de aceitação na
CI estendido (VSS desligado por padrão, ligado lê arquivo em uso,
desligar e desinstalar tiram do grupo; pasta de rede cadastrada, envio
e conferência pelo usuário sem elevação, senha fora de logs).
**CI:** a aceitação estendida roda no job "Agente
(serviço do Windows, aceitação)" da CI, verde.

## Fase 12 --- Interface premium completa

**Entregas:** dashboard, perfis, destinos, timeline, explorador,
restauração, segurança, relatórios, temas, acessibilidade e animações.
**Aceite:** toda ação visual chama funcionalidade real; estados refletem
o motor; movimento reduzido respeitado.

Dividida em três partes (plano aprovado em 2026-12-08):

-   **12a (aprovada em 2026-12-09, ADR-028 aceito):** a janela fala
    com o motor pela CLI empacotada; `--progresso`; `repo estatisticas`;
    `snapshot list --catalogo`; menu lateral só com telas reais; temas e
    intensidade de animação; Painel com dados reais; Meus backups
    (criar repositório com chave de recuperação, pastas monitoradas,
    backup agora com progresso); Destinos (cadastrar pasta/SFTP/S3,
    enviar, conferir, remover); Aparência. Validada localmente.
-   **12b (aprovada em 2026-12-09, ADR-029 aceito; CI verde):** tela
    Restaurar com Linha do tempo (mudanças por backup), Explorar um
    backup (pasta por pasta, restaurar item/pasta/tudo, versões de um
    arquivo) e Arquivos excluídos; restaurar sempre em pasta nova, do
    repositório ou de uma cópia, com progresso real; `history ...
    --catalogo` e `snapshot explorar` na CLI.
-   **12c1 (aprovada em 2026-12-09, ADR-030 aceito; CI verde):** tela
    Configurações (tarefas automáticas, retenção e limpeza com prévia e
    desfazer marca, senha, serviço e cópia de sombra) e ações de
    administrador pela janela com o UAC, por um canal de pipes conferido.
-   **12c2 (aprovada em 2026-12-09, ADR-031 aceito; CI verde):** tela
    Segurança (alertas com motivos e exemplos, "foi eu" / "é ataque" com
    confirmação forte, restaurar a versão de antes, pausas, congelar,
    sensibilidade e exceções), tela Atividade (auditoria com filtros,
    execuções das tarefas, exportar sem caminhos) e revisão de
    acessibilidade (axe-core nos testes, contraste dos temas, foco) e
    animações.

**Fase 12 concluída** (12a, 12b, 12c1 e 12c2 aprovadas em 2026-12-09).

## Fase "USN + R24" --- Journal e metadados NTFS

**Entregas:** leitura do USN Journal pelo agente (retomada sem
enumeração completa depois de desligado) e preservação de ACLs, streams
alternativos e hard links (R24; muda o formato do manifest: migração,
compatibilidade e rollback). **Aceite:** mudanças feitas com o monitor
parado entram no backup sem varrer a pasta inteira (medição
antes/depois); restauração devolve ACLs/streams/hard links conferidos.

Dividida em duas partes com aprovações separadas (plano aprovado em
2026-12-09): **parte A — R24** (manifest v4, ADR-032) aprovada em
2026-12-09; **parte B — USN** (leitura sem administrador por
`FSCTL_READ_UNPRIVILEGED_USN_JOURNAL`, posição no catálogo, ciclo que
relista só as pastas que mudaram; ADR-033) aprovada em 2026-12-10
(CI verde; medido: 50 000 arquivos com 10 mudados, 1 051 → 10 pastas
listadas, ciclo ~8,1 s → ~4,9 s). **Fase "USN + R24" concluída.**

## Fase 13 --- Qualidade e lançamento

**Entregas:** testes de estresse, fuzzing de parser, teste de falha de
energia, assinatura de código, instalador, atualização, desinstalação
segura, documentação de usuário e recuperação. **Aceite:** matriz de
testes aprovada; restore drill documentado; sem vulnerabilidades
críticas conhecidas; procedimento de migração e rollback.

Dividida em três partes com aprovações separadas (plano aprovado em
2026-12-10): **13a — robustez** (fuzzing, quedas sorteadas, estresse,
disco cheio, roteiro de queda de energia em VM; ADR-034) **concluída**
(aprovada em 2026-12-10; CI e job de robustez verdes); **13b — instalador, atualização e desinstalação**
(ADR-035) **concluída** (aprovada em 2026-12-10; CI verde, job Instalador)
(NSIS por máquina com WebView2, atualização por cima preservando dados,
desinstalação que nunca apaga backups, assinatura pronta para quando
houver certificado); **13c — documentação do usuário, ensaio de
restauração e versão candidata** (ADR-036) **concluída** (aprovada em 2026-12-10; CI verde: manual, ensaio na CI, migração/rollback, revisão de segurança com 8 achados corrigidos; versão candidata adiada até as decisões de R45, R124, R134 e R135); **13d — aviso do R45, pacote para revisores e recuperação pela janela** (ADR-037) **concluída** (aprovada em 2026-12-10; CI verde, com recuperação real de SFTP/S3 e ensaio só com a cópia no servidor: aviso de criptografia não auditada na janela, `docs/revisao-criptografia/`, `repo abrir` e "Abrir repositório existente" (R134), `destino recuperar` de SFTP/S3 sem cadastro (R135), documentação corrigida onde divergia do código); **13e — desempenho de muitos arquivos pequenos (R124) e versão candidata** (ADR-038) **concluída** (aprovada em 2026-12-10; CI e robustez verdes, 100 000 arquivos na CI: backup 1 270 → 855 s, restauração 759 → 499 s: tempo por etapa (`PANDA_PERFIL=1`), causa medida (reabrir arquivo recém-gravado faz o antivírus examiná-lo), releitura pelo mesmo handle com o objeto conferido antes de publicar; backup 12,0 → 2,8–3,9 ms e restauração 7,6 → 2,4 ms por arquivo nesta máquina; versão `1.0.0-rc.1` com `NOTAS_DA_VERSAO.md`, instalador gerado só localmente; sem paralelismo e sem packs, ver ADR-038). **14a — prova de conceito dos pacotes** (ADR-039; concluída e aprovada em 2026-12-11: `tools/pack-poc` e job sob demanda; pacotes baixam a gravação de cada pedaço pequeno em 250–850 vezes; paralelismo piora; a restauração não muda); **14b — formato 4 com pacotes, núcleo** (ADR-040, REPOSITORY_FORMAT §15; **concluída**, aprovada em 2026-12-11; TESTING §26: pacotes de 16 MiB com índice cifrado no fim, mapa pedaço → pacote em `index\`, leitura, restauração, verificação, coleta simples, `repo indice --refazer`, monitor; só pela opção escondida `repo init --formato 4`, sem cópias); **14c — reempacotamento, cópias com pacotes, índice compacto e formato 4 como padrão** (ADR-041; **concluída**, aprovada em 2026-12-11; TESTING §27; versão 1.0.0-rc.2, publicada como prerelease). **Depois da 14c** (aprovado em 2026-12-11): revisão interna da criptografia (ADR-042, `docs/revisao-criptografia/06`), queda de energia de verdade numa VM Hyper-V (R122), que achou o runtime do Visual C++ faltando num Windows limpo (R142, corrigido); versão 1.0.0-rc.3. Depois da rc.3: S3 imutável na AWS de verdade (Fase 11b, TESTING §29) e instalador com interface numa VM limpa (R130, TESTING §30: 10 cenários OK com a rc.3 publicada). **Versão 1.0.0** (2026-12-16, ADR-043): textos do instalador (R130), sem certificado de assinatura (R125 aceito), S3 de teste local em Docker no lugar da AWS (TESTING §31). **Depois da 1.0.0**: aviso de BitLocker na adoção (R139) e pacote dos revisores atualizado; **formato 5** (R140, ADR-044, REPOSITORY_FORMAT §16, TESTING §32: tabela GEAR da chave e preenchimento Padmé, padrão dos repositórios novos; aprovado em 2026-12-18).

## Ordem recomendada

Fases 0 → 1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10 → 11 → 11b → Agente →
12 → USN + R24 → 13 (divisão aprovada em 2026-12-06, ADR-023). Algumas
atividades de UI podem ocorrer em paralelo como protótipo, mas não devem
ser apresentadas como recursos concluídos.

## Critério de saída de cada fase

-   Código revisado.
-   Testes automatizados aprovados.
-   Teste manual demonstrável.
-   Documentação atualizada.
-   Riscos e limitações registrados.
-   Aprovação explícita do usuário.
