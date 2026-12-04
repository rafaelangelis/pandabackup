# TESTING --- Plano de testes

## 1. Pirâmide

-   Unitários para chunking, crypto wrappers, codecs, regras de retenção
    e parsers.
-   Integração para catálogo, repository, fila e providers.
-   End-to-end para backup/restore.
-   Stress e fault injection.
-   Fuzzing para manifests, headers e entradas não confiáveis.

## 2. Testes de conteúdo

Arquivos vazios, pequenos, grandes, esparsos, binários, texto, Unicode,
nomes longos, alternate streams conforme escopo, arquivos alterados
durante leitura e arquivos bloqueados.

## 3. Testes de eventos

Criação, modificação, rename, move, delete, bursts, buffer overflow,
journal recriado, volume removido, reinicialização e fila cheia. Validar
reconciliação e sinalização de lacunas.

## 4. Testes de integridade

-   Alterar bit de objeto.
-   Truncar objeto.
-   Remover objeto.
-   Alterar manifest.
-   Corrupção do catálogo.
-   Colisão simulada no índice.
-   Referência circular/inválida.
-   Falha durante commit.
-   Falha durante GC.

## 5. Testes criptográficos

-   Senha errada.
-   Recovery key errada.
-   Ciphertext alterado.
-   Nonce duplicado detectado pelo desenho/teste.
-   Re-envelopamento de chave.
-   Rotação e compatibilidade.
-   Segredos ausentes dos logs. Usar vetores de teste das bibliotecas e
    nunca criar algoritmos próprios.

## 6. Testes de restauração

Para cada snapshot de teste: 1. gerar conjunto original; 2. fazer
backup; 3. alterar/excluir arquivos; 4. restaurar em pasta limpa; 5.
comparar hashes e metadados suportados; 6. verificar arquivos não
restaurados e erros.

## 7. Fault injection

Interromper processo em cada etapa: gravação de chunk, flush, manifest
temporário, commit, update do catálogo, upload e GC. Reiniciar e
verificar recuperação.

## 8. Desempenho

Medir CPU, RAM, IOPS, latência de captura, throughput, tamanho do
índice, tempo de restore e economia real em corpora variados. Não
otimizar sem baseline.

## 9. Critérios de release

-   Testes críticos aprovados.
-   Restore drill aprovado.
-   Nenhum bug conhecido de perda/corrupção de dados.
-   Dependências auditadas.
-   Logs sem segredos.
-   Formato e migrações documentados.
-   Instalador/atualizador verificados.

## 10. Cobertura atual (Fases 1–3)

Executar: `cargo test --workspace` e `pnpm test` em `apps/desktop`
(ou `scripts/ci-local.ps1` para tudo).

| Área | O que é testado |
|---|---|
| Catálogo | migração v1 → v2 com cópia prévia e dados preservados; repositórios e snapshots ida e volta; `committed` não volta a `pending`/`failed` (gatilho) e exige manifest; lote atômico; chave estrangeira; checksums das migrações publicadas congelados; criação; reabertura sem efeito; arquivos sem texto em claro; chave errada; chave ausente nunca regenerada; SQLite em claro recusado; catálogo de versão futura recusado sem alteração; histórico de migração adulterado; migração com cópia prévia restaurável; migração que falha no meio desfeita por completo (inclusive a primeira); lista de migrações inválida; página corrompida detectada; 6 aberturas concorrentes criam um único catálogo; inspeção não cria nada |
| Chave | formato bruto do SQLCipher; `Debug` sem valor; ida e volta DPAPI; arquivo sem a chave em claro; nunca sobrescreve; arquivos truncados/adulterados/versão futura recusados; DPAPI exige a entropia do app |
| Sistema de arquivos | escrita atômica (substituir e criar-sem-sobrescrever) sem temporários restantes; nomes Unicode longos; limite de leitura; DACL restrita a usuário+SYSTEM herdada pelos filhos; junction detectada e recusada; lock entre processos |
| Configuração | ida e volta; padrões; BOM UTF-8; arquivos inválidos geram erro e **não** são modificados; versão futura; limite de tamanho; validação antes de gravar |
| Logs | campos com nome de segredo, hex/base64 longos e caminho do perfil removidos; `Sensitive<T>`; eventos reais passando pelo writer |
| CLI (ponta a ponta) | `status` não cria nada; `init`/`status`/`verify`; erro claro sem catálogo; chave errada com código e **sem** log do SQLCipher no stderr (verificado por teste de mutação); logs JSON sem chave nem nome do usuário |
| Interface | consulta repetida enquanto o catálogo abre e para depois; erro do catálogo com código; falha do IPC; verificação real e lista de problemas; troca de tema chama o comando e aplica no documento; tema bloqueado com configuração inválida |
| Repositório: formato | envelope: ida e volta, **todo** bit invertido detectado, todo truncamento detectado, tipo/versão/codec/criptografia desconhecidos recusados; ids só na forma canônica; nomes Unicode, longos e com surrogates isolados sem perdas; nomes perigosos (`..`, separadores, `:`) recusados; regras de pedaços; campos JSON desconhecidos recusados |
| Repositório: criação/abertura | estrutura + DACL restrita; recusa pasta com conteúdo (sem tocar nada), pai inexistente e repositório existente; retoma criação interrompida; formato futuro recusado sem alteração; cabeçalho adulterado; pasta faltando; junction como raiz; lock exclusivo entre processos |
| Repositório: escrita | arquivos vazio, pequeno, exatamente 8 MiB e com vários pedaços; conteúdo idêntico reaproveita objeto conferido; caminho repetido (sem diferenciar maiúsculas); id de snapshot repetido; objeto existente corrompido nunca sobrescrito |
| Repositório: falhas | erro injetado em cada um dos 11 pontos do protocolo: nenhum snapshot falso concluído, snapshots anteriores íntegros, sem temporários nem journal depois da recuperação; snapshot descartado sem commit resolvido antes do próximo |
| Repositório: corrupção | bit em objeto, objeto truncado/removido, manifest alterado/removido, commit alterado: só o snapshot afetado vira `degraded`, reabrir não esconde o problema; limite documentado da verificação rápida; arquivos inesperados listados |
| Engine (repositório + catálogo) | snapshot concluído nos dois lados; catálogo reconstruído do zero a partir do repositório; erro em cada ponto deixa o catálogo coerente (`failed` antes do commit, `committed` depois) e o processo segue funcionando; arquivos de origem inválidos recusados antes de gravar; nome com surrogate isolado no disco; commit removido → `degraded`; objeto removido → `degraded`; `degraded` achado pela verificação completa não é desfeito pela rápida |
| Quedas reais | processo filho encerrado sem destrutores em cada um dos 11 pontos; o pai reabre catálogo e repositório: snapshot interrompido `failed` (ou `committed` se a queda foi após o commit), verificação completa OK, novo snapshot funciona |
| CLI (repositório) | `repo init` + `snapshot create/list/show` + `repo verify --full` ponta a ponta com aviso de formato experimental; corrupção → código de saída 2 e snapshot `degraded`; pasta com conteúdo recusada; pasta como arquivo de origem recusada; `catalog sync` reconstrói catálogo em outra pasta de dados |
| Manifest v2 | pastas antes do conteúdo, arquivo e pasta com o mesmo nome, campos v2 recusados em v1, JSON da Fase 2 lido, versão futura = "não suportada" (não "corrompido"), itens não copiados com detalhe limitado, captura descartada vira órfão, erro de leitura da origem separado de erro do repositório |
| Compatibilidade | repositório gravado pelo binário da Fase 2 (fixture imutável): listar, verificar completo e restaurar byte a byte |
| Backup de pasta (disco real) | vazio, pequeno, 20 MiB, Unicode (acentos, emoji, CJK, combinados, grego/cirílico), nome de 255 caracteres, surrogate isolado, caminho > 400 caracteres, pastas vazias, datas e atributos; originais alterados/apagados depois do backup; restauração idêntica em conteúdo, nomes, datas e atributos |
| Itens especiais | junction (não seguida), arquivo bloqueado e arquivo aberto para escrita (`inUse`), repositório dentro da origem; listados no snapshot, na restauração e no catálogo reconstruído; pasta de origem que é junction, arquivo, inexistente ou dentro do repositório é recusada sem registrar nada |
| Restauração | seleção de pasta/arquivo, destino existente nunca sobrescrito, destino dentro do repositório, snapshot degradado recusado antes de criar algo, objeto corrompido no meio (destino não aparece, parcial fica), erro injetado e queda real do processo em cada ponto (destino só existe se concluído) |
| CLI (Fase 3) | `snapshot create --dir`, `snapshot show` com pastas, `restore` completo e com `--path`, destino existente recusado, seleção inválida, objeto corrompido (código 1, destino não criado, aviso da parcial na tentativa seguinte) |

Testes de mutação feitos na Fase 2 (código restaurado depois): sincronização
sem marcar `pending` como `failed` → detectado pelo teste de quedas; commit
publicado antes do manifest → detectado pelos testes de erro injetado e de
quedas.

Testes de mutação da Fase 3 (código restaurado depois): restaurar direto
no destino → detectado pelo teste de quedas da restauração; seguir
junctions → teste de itens especiais; datas das pastas antes dos arquivos
→ teste de ida e volta; ler compartilhando escrita → teste de itens
especiais.

Demonstração manual da Fase 3 (build release, NTFS local no disco D:): pasta com
2016 arquivos e 4 pastas (1 074 611 167 bytes, incluindo 1 GiB
aleatório), uma junction e um arquivo bloqueado. Backup 12,6 s;
verificação completa 1,4 s (dados no cache do Windows); restauração com
releitura 11,8 s. Comparação independente (script Python com SHA-256,
sem o código do PANDA): 2020 itens, 0 diferenças de conteúdo, data de
modificação e atributos.
