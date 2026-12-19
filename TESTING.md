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

## 10. Cobertura atual (Fases 1–11b)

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
| Vigia (Fase 4) | criar/alterar/renomear/mover/excluir com os avisos certos; perda forçada (buffer de 64 bytes + consumidor lento) vira `Overflow`; parada imediata; pasta raiz apagada vira `Failed`; buffer malformado recusado; identidade (volume + File ID) sobrevive a renomear e muda com pasta nova no mesmo caminho |
| Catálogo v4 | migração v3 → v4 (e v1/v2 → v4) com cópia prévia; pasta única sem diferenciar maiúsculas; fila agrupada por caminho e limpa só até a marca d'água; fila cheia rejeita sem perder o que já estava; ciclo, lacunas abertas/fechadas e remoção sem tocar snapshots |
| Backup incremental | sem mudança reaproveita e não grava nada; mesma data e tamanho só com aviso do vigia; arquivo em uso mantém a versão anterior e depois grava a nova; pasta que não pode ser listada mantém a subárvore; exclusão sozinha gera snapshot; pasta trocada ou parada pedida não publicam nada; objeto ausente nunca é reaproveitado |
| Monitor (ponta a ponta, disco real) | todas as operações num ciclo, restauração idêntica à pasta, fila vazia, nenhum snapshot sem mudança; alterações com o monitor desligado + lacuna `stopped`; 1500 arquivos com perda de eventos → lacuna e snapshot com todos; fila de 5 → lacuna e nada perdido; pasta renomeada (indisponível, nada gravado), pasta impostora (recusada), volta com alterações; `subst` desconectado/trocado/reconectado; arquivo travado → versão anterior + nova tentativa → versão nova; repositório dentro da pasta não se realimenta; cadastro recusa pasta inexistente, arquivo, junction, pasta do repositório e pasta de dados do app |
| Quedas do monitor | processo filho encerrado sem destrutores com aviso na fila, depois do commit do snapshot e depois de fechar o ciclo; ao reiniciar: repositório íntegro (verificação completa), nenhum snapshot `pending`, lacuna `interrupted`, fila vazia e último snapshot igual à pasta |
| CLI (Fase 4) | `monitor add` (tempo inválido, pasta de dados recusada, duplicada), `run` em processo real com aviso de formato experimental, segundo `run` recusado, queda (estado continua `active`), reinício com lacuna, `status`, `remove` sem apagar snapshots, `run` sem pastas |
| Manifest v3 | `fileId` e `sourceIdentity` validados (hex minúsculo, tamanhos) e recusados em v1/v2; versão 4 = "não suportada"; nomes dos motivos de "não copiado" iguais aos do manifest |
| Compatibilidade (Fase 5) | repositório gravado pelo binário da Fase 3 (fixture imutável `repo-v2-fase3`, 2 snapshots): listar, verificar completo, restaurar os dois byte a byte, junction listada como não copiada; v1 e v2 indexados na linha do tempo (os dois snapshots v2 ligados pelo nome da pasta) |
| Catálogo v5 | migração v4 → v5 com cópia prévia e índice vazio; gravar/consultar por caminho e por prefixo de pasta (sem pegar `pastas\` ao pedir `pasta`); `CHECK`s do esquema recusam linhas inválidas; apagar o índice |
| Comparação entre snapshots | primeiro snapshot; nada muda (inclusive data de pasta); ID que saiu do caminho = renomeação mesmo com o caminho antigo recriado; cópia e hard link novo não são renomeação; hard links antigos ambíguos; sem ID = excluído + criado; arquivo trocado por pasta; "não copiado" ≠ "excluído"; versão anterior mantida não é mudança; linhas por identidade → caminho → nome |
| Versões por arquivo (disco real) | 4 versões (conteúdo, só atributo, atributo + conteúdo): restaurar 1ª, do meio e última numa pasta nova, só o arquivo, com o atributo daquela época; original intacto (conteúdo, data, atributos e File ID); busca sem diferenciar maiúsculas; exclusão mantém versões restauráveis e aparece em "excluídos" (também numa subpasta que não existe mais); recriar continua a mesma história; renomear, mover e renomear a pasta seguem o arquivo e a versão antiga volta com o nome antigo; salvar por temporário + troca = mesmo arquivo; arquivo travado = "não copiado", não "excluído"; versão de snapshot degradado não restaurável (recusada sem criar o destino); pasta recriada no mesmo caminho = outra linha, avisada |
| Índice | refeito do zero idêntico (mesmo catálogo e catálogo novo; pasta achada pela identidade sem o caminho); snapshot mais antigo que aparece depois → índice refeito na ordem certa; segunda indexação não faz nada; queda real entre o commit e o índice em todos os pontos do protocolo → índice completado ao abrir |
| CLI (Fase 5) | `history versions/timeline/deleted/compare` (texto e JSON), `--desde`/`--ate` (data inválida recusada), `restore --file --versao` (inclusive de arquivo excluído), original intacto, versão inexistente, falta de `--versao`, caminho fora das origens, a própria pasta de origem; monitor + linha do tempo (versões do monitor e lacuna da parada sem aviso) |
| Formato 2: divisão | pedaços cobrem a entrada dentro dos limites (vazio, menor que o mínimo, zeros = pedaços máximos); mesmas fronteiras lendo de 777 em 777 bytes ou 1000 em 1000; alteração local só move fronteiras vizinhas; semente muda as fronteiras; erro da origem separado do erro do repositório; parâmetros fora dos limites recusados (sem criar a pasta); **golden** de fronteiras, semente, conferência e 1º id (semente e conferência também calculadas com o `hmac` do Python); HMAC confere com a RFC 4231 |
| Formato 2: chave | `repo init` cria formato 2 + `index.key` (magic `PBIK`, cabeçalho sem a chave); chave ausente, com 1 bit trocado, truncada ou de outro repositório: recusada com código, **nada alterado e nada recriado**; a original volta a funcionar; verificação acusa chave alterada depois de abrir; criação interrompida reaproveita a chave já gravada; chave ilegível em criação interrompida e chave sobrando num `init` formato 1 recusadas sem apagar |
| Formato 2: cabeçalho e manifest | algoritmos adulterados recusados (médio fora do limite, id de outro formato, sem chave, tamanho máximo diferente, versão 1/3 com algoritmos do 2, conferência em maiúsculas); regra de pedaços CDC (intermediário abaixo do mínimo, acima do máximo, zero, soma errada; manifest CDC não passa como formato 1) |
| Formato 2: reaproveitamento | inserção de 100 B no meio de 2 MB: no máximo 2 objetos novos, restante reaproveitado, restauração byte a byte; acréscimo no fim e 1 byte trocado no início idem; verificação completa recalcula o HMAC e o BLAKE3 de cada arquivo (soma lógica, bytes conferidos e conteúdo em uso batem com as medidas); mesmo conteúdo = mesmo id no repositório, outro repositório = outros ids e outras fronteiras; id ≠ BLAKE3 do pedaço e do envelope; **objeto com o nome certo e outro conteúdo (envelope válido)**: verificação acusa, leitura recusa, backup novo recusa e não sobrescreve |
| Formato 1 (compatibilidade) | repositório formato 1 novo: pedaço fixo, id BLAKE3, sem chave, medidas; fixture da Fase 3: backup novo com 8 MiB + 1 MiB, restauração dos 2 snapshots antigos e do novo, cabeçalho intacto, nenhuma `index.key`; fixtures das Fases 2 e 3 continuam passando |
| Coleta simulada | snapshot interrompido: só os objetos dele listados, com o tamanho no disco; nenhum objeto em uso listado; nada apagado (listagem com hash igual antes e depois); igual à contagem da verificação; objeto ausente (degradado) não bloqueia; manifest ilegível e journal sem resolução **bloqueiam** (nada listado) |
| Catálogo v6 | migração v5 → v6 com cópia prévia, índice de versões mantido, índice de pedaços vazio e pendente, medidas ausentes; v1/v2/v3/v4 → v6; pedaços ida e volta ("primeiro snapshot" não muda), id e tamanho inválidos recusados com transação desfeita, ilegível, apagar; medidas uma vez por snapshot, snapshot precisa existir |
| Índice de pedaços e medidas (motor) | medidas do catálogo = as do commit; cópia idêntica noutra pasta não grava nada; índice = objetos em uso da verificação; apagado e refeito igual, catálogo novo igual (sem medidas inventadas); snapshot mais antigo que aparece depois → refeito na ordem certa; **índice desatualizado** (objeto apagado do disco, catálogo ainda o lista): backup grava o objeto de novo, primeiro snapshot volta a ficar completo |
| Quedas reais (Fase 6) | os 11 pontos agora num repositório formato 2; depois de cada queda: índice de pedaços completado, coleta simulada sem bloqueio, nenhum objeto em uso listado, objetos do snapshot interrompido listados (pontos com objeto gravado) |
| CLI (Fase 6) | `repo init` mostra formato 2 e o aviso da chave; `repo list` com formato 2; medidas no `snapshot create` (texto e JSON) e no `snapshot show`; inserção de 1000 B no meio de 12 MiB: novos ≤ 2 pedaços, novos + reaproveitados = tamanho; `repo verify --full` com formato; `repo gc --simular` (texto e JSON), sem `--simular` recusado, nada apagado; restauração byte a byte; sem `index.key`: `repo.key_missing` e nada recriado; monitor ponta a ponta já roda em repositório formato 2 |
| Criptografia (primitivas) | XChaCha20-Poly1305: vetor A.3.1 do draft IETF e conferência com o libsodium (PyNaCl); HKDF-SHA-256: RFC 5869 caso 1; Argon2id v19: igual ao `crypto_pwhash` do libsodium nos mesmos parâmetros; subchaves diferentes por finalidade; **todo** bit invertido (nonce, texto, tag) e AAD diferente recusados; 20 000 cifragens sem nonce repetido; parâmetros Argon2 fora dos limites recusados antes de rodar; chave de recuperação: ida e volta, maiúsculas/minúsculas/espaços, erro de digitação percebido pela conferência; slots senha/recuperação; keyset (rotação, ids, versão) |
| Formato 3 (repositório) | `init` cifrado: nada em claro (conteúdo marcado, nome do arquivo, senha, chave de recuperação) em nenhum arquivo do repositório; senha curta recusada sem criar nada; abrir exige a senha certa (sem senha `repo.locked`, errada `repo.wrong_password`, recuperação errada `repo.wrong_recovery_key`); conteúdo e nomes cifrados com restauração byte a byte; reaproveitamento igual ao formato 2; texto cifrado adulterado com BLAKE3 recalculado → `repo.auth_failed`; arquivos trocados de nome, de tipo ou de repositório recusados; manifest/commit adulterados; cabeçalho alterado → `repo.keys_invalid`; rebaixamento para formato 2 → `repo.key_missing`; formato 2 forjado com `index.key` e **outro id** recusado (`repo.downgraded`, com e sem a pasta `keys\`), nada alterado; nova chave de recuperação (a antiga deixa de abrir, só `keys\recovery` muda, a senha continua); arquivos de `keys\` ausentes, alterados ou de outro repositório; troca de senha regrava só `keys\password`; criação interrompida; rotação da chave de dados (antigos continuam lendo); objeto com id de chave errado; bomba de descompressão; auditoria de nonces (repetição forjada acusada); recuperação de queda |
| Motor e monitor (Fase 7) | backup de pasta, incremental, índice de versões e de pedaços refeitos num catálogo novo a partir do repositório cifrado; repositório que o catálogo conhece como formato 3 e aparece como formato 2 → `engine.repository_downgraded`, nada alterado; cabeçalho de outro id no mesmo local → recusado pelo catálogo (local) e, num catálogo novo, pela pasta; repositório trocado debaixo do monitor → `monitor.repository_replaced`, nada gravado; monitor sem credencial: erro, nenhum snapshot; com a chave mestra em memória: snapshot cifrado verificado e restaurado igual à pasta |
| Quedas reais (Fase 7) | os 11 pontos do protocolo de commit em formato 2 **e** formato 3; depois de cada queda no formato 3: verificação completa OK e nenhum nonce repetido |
| CLI (Fase 7) | ponta a ponta com `--senha-stdin`: senhas diferentes ou curtas não criam nada; chave de recuperação mostrada uma vez (69 caracteres); sem console e sem `--senha-stdin` → `cli.no_console`; senha errada; backup, `verify --full` (nonces conferidos, bytes no disco < conteúdo por causa da compressão), restauração byte a byte; nada em claro no repositório; senha e chave de recuperação ausentes de catálogo, logs e configuração; `repo senha trocar` (antiga deixa de abrir), `--chave-recuperacao` (minúsculas aceitas), `repo senha redefinir` (chave errada recusada), `lembrar` (abre sem pedir), `esquecer` (volta a pedir); `--json` no `init` devolve a chave de recuperação e `--lembrar` funciona |
| VSS (Fase 8) | `panda-fs-windows::vss`: códigos do Windows → motivos; sem administrador nada é tentado (`vss.not_elevated`); volume de pasta local encontrado. Com administrador: arquivo travado (sem compartilhamento) lido pela cópia com o conteúdo do instante da cópia (escrita posterior não aparece); pasta listada pela cópia; cópia some ao concluir, ao descartar sem concluir e quando o processo que a segurava é morto; cópia apagada "pelo Windows" (`DeleteSnapshots` no meio) é percebida; tempo esgotado de flush/hold → `vss.busy`; acesso negado depois da elevação não vira "rode como administrador" |
| Motor com VSS (Fase 8) | `Never` é o padrão do motor e não registra nada; `auto`: com administrador, arquivo travado copiado; sem administrador, backup normal com `inUse` e motivo `vss.not_elevated`, registrado na auditoria; `Always` sem administrador → erro, nenhum snapshot no catálogo nem no repositório. Com administrador: repositório dentro da origem reconhecido dentro da cópia; restauração igual ao instante da cópia; verificação completa OK; incremental pela cópia aproveita os arquivos iguais e "nada mudou" não grava; junção da listagem da cópia com a da pasta original (item fora da cópia entra marcado; mesmo nome sem maiúsculas não duplica); com administrador, pasta de teste em `%windir%\SoftwareDistribution` (regra WUA de `FilesNotToSnapshot`): arquivo solto lido do original, arquivo travado registrado como `inUse` "fora da cópia de sombra" e restaurado o que foi lido; `sempre` em `\\localhost\C$` → `vss.unsupported_volume`, nada gravado, e `auto` segue sem cópia |
| Monitor com VSS (Fase 8) | modo `auto`: o primeiro ciclo não cria cópia; a nova tentativa de item em uso pede a cópia; com administrador, o snapshot seguinte tem o arquivo travado (restaurado igual); sem administrador, aviso com o motivo |
| CLI com VSS (Fase 8) | `--vss` global, padrão `auto`; sem administrador: `--vss sempre` falha com `vss.not_elevated` (JSON no stderr) e nada é gravado; `auto` explica que o VSS copiaria o item em uso; `--json` traz `vss.used`/`notUsedCode`; `nunca` não fala de VSS. Com administrador: `sempre` copia o arquivo travado e a restauração confere. Os demais testes da CLI usam `--vss nunca` (no CI, que roda como administrador, o modo automático mudaria o que eles conferem); com administrador, `monitor run` com cópia de sombra e sem console → `monitor.elevated_confirmation`, lista de pastas mostrada, nada gravado |
| Destinos: contrato (Fase 9) | suíte de conformidade (`panda_storage::conformance::run`) em disco local e em pasta de rede real (`\\localhost\C$`, com administrador): chaves inválidas (`..`, absolutas, profundidade), gravar/conferir/listar, **nunca sobrescreve** (mesmo tamanho com conteúdo diferente = conflito), substituição só de fatia de chave, limite de leitura, limpeza só dos temporários próprios, reserva exclusiva; queda no meio deixa só temporário (limpo depois); conteúdo que volta diferente nunca recebe o nome final (nem na substituição); arquivo truncado depois de publicado é acusado; pasta sumida × unidade ausente; junção plantada nas pastas, na raiz e no lugar de `tmp` recusada (a limpeza não sai da cópia) |
| Destinos: motor (Fase 9) | envio completo e restauração da cópia igual à do original, sem mudar o local no catálogo; reenvio sem nada novo; conferência sem senha (relê o BLAKE3 de cada arquivo, compara chaves) e completa; queda da conexão no meio (parcial, retomada limpa o temporário e manda só o que falta, nenhum commit antes dos dados); **processo morto depois de cada gravação** (todo commit presente na cópia tem tudo de que precisa; retomada completa); conteúdo que volta diferente retém os commits; arquivo local corrompido, item estranho e manifest renomeado não vão e retêm os commits; arquivo alterado na cópia nunca sobrescrito (conflito); troca de senha chega à cópia (a antiga deixa de abrir); falha ao substituir a fatia de chave interrompe e a anterior fica íntegra; cabeçalho que falha interrompe antes de tudo; outro repositório no mesmo caminho e pasta sumida não alteram nada; snapshots só da cópia mantidos; reserva ocupada por outro envio; backup publicando um commit **entre** as duas fases da listagem; destino sobreposto ao repositório, pasta com arquivos (também em `tmp`), repositório desconhecido, repositório sem criptografia em rede; repositório informado por outro caminho (cópia no lugar dele); barra final; abrir a cópia como repositório recusado. Com administrador: tudo por `\\localhost\C$` (cópia, conferência, restauração), a mesma pasta pelo disco local = destino já cadastrado, abrir por esse outro nome recusado, o repositório e uma pasta dentro dele pela rede recusados como destino, destino cadastrado direto no catálogo apontando para o repositório pela rede recusado no envio e na conferência, link simbólico acima da pasta apontando para a rede = rede |
| CLI destinos (Fase 9) | `destino adicionar/listar/enviar/verificar/remover` e `restore --copia` ponta a ponta (texto e JSON; envio sem senha, pelo começo do identificador e pela pasta; cópia aberta como repositório → `engine.repository_is_a_copy`; restauração da cópia com o original sumido; remover não apaga a cópia); destino desconectado (`destination.root_missing` no stderr e em `listar`) e envio seguinte completo; destino desconhecido; BOM do PowerShell na senha por `--senha-stdin` ignorado |
| Catálogo v7 (Fase 9) | migração v6 → v7 com dados preservados e sem destinos; destinos ida e volta; um local serve um único destino; resultado do envio só atualiza "último sucesso" quando completo |
| Destinos SFTP: armazenamento (Fase 9b) | contra OpenSSH de verdade (WSL Ubuntu localmente; OpenSSH Server do Windows no CI, obrigatório com `PANDA_REQUIRE_SFTP_TESTS=1`): a mesma suíte de conformidade da pasta; senha certa, errada e usuário desconhecido; chave do servidor diferente recusada **antes** de autenticar; servidor desligado = indisponível em segundos; conexão cortada no meio (proxy TCP) e envio seguinte completo; rede que para de responder vira erro (sem travar); conteúdo que volta diferente, nome final truncado e **arquivo que aparece com o nome final logo antes da publicação** (nada sobrescrito; também na pasta); links simbólicos nas pastas e na própria raiz recusados, para gravar e para ler (`get`/`head`/`list`); reserva abandonada vence pelo prazo e o dono antigo percebe e não publica; renovação mantém a reserva inteira (nunca vazia) e com data nova (outro não assume); reserva perdida impede na hora a substituição de fatia de chave (sem esperar a renovação); identidade do computador (`MachineGuid`) lida do registro; marca de identidade achada na raiz e acima; chave SSH com frase reconhecida e aberta só com ela |
| Destinos SFTP: motor (Fase 9b) | cadastro com confirmação da chave do servidor (recusada = nada cadastrado nem criado), envio, reenvio sem nada novo, conferência sem senha, completa só baixando (sem pasta = `destination.download_required`), download retomado, restauração da cópia baixada = do original; backup novo e só ele enviado; queda no meio sem snapshot falso e retomada; **processo morto no meio do envio** (depois do cabeçalho, no meio dos dados, depois do 1º commit): nenhum commit sem o que precisa e o próximo envio assume a reserva na hora; repositório sem cifra recusado; chave do servidor trocada para tudo até `confiar` (recusa, confirma, sem troca nada pergunta); destino com senha: sem segredo, senha errada (não aparece no erro) e certa; objeto alterado no servidor acusado pela conferência, não baixado, commits não gravados na pasta local, cópia não aberta; original perdido e restauração pela cópia baixada; pasta do download com arquivos, dentro do repositório ou acima dele recusada; mesma pasta do servidor por link e pelo outro nome da máquina (`localhost` × `127.0.0.1`) = já cadastrada (marca do destino); **conferência completa com pasta baixada reaproveitada relê o servidor** (objeto estragado depois do download é acusado); objeto apagado no servidor: conferência aponta, download traz o resto e os snapshots afetados são apontados ao abrir; chave da pasta local diferente da cópia nunca substituída (`destination.download_keys_differ`); caminho do servidor que é o repositório (ou dentro dele) recusado (WSL: `/mnt/<letra>`) |
| CLI destinos SFTP (Fase 9b) | `--senha-stdin` sem `--impressao` recusado; impressão errada (a verdadeira aparece) e senha errada não cadastram nada; cadastro com senha, `listar` (texto e JSON com dados do servidor, sem segredo), enviar e verificar sem digitar nada, verificação completa com `--baixar-em`; **a senha do servidor não aparece em nenhum arquivo do aplicativo**; `destino senha` errada recusada e a guardada continua valendo; restauração com o original sumido baixando a cópia; `remover` apaga o segredo; chave SSH: a impressão é mostrada e só "sim" confirma ("nao" e entrada vazia recusam); `senha` em destino de chave sem frase recusada; `confiar` sem troca; destino pela localização; `--baixar-em` em destino de pasta recusado |
| Catálogo v8 (Fase 9b) | migração v7 → v8 com destinos preservados; dados de conexão SFTP ida e volta sem nenhum segredo no banco; apagar o destino apaga os dados SFTP; segredo do destino (DPAPI) ida e volta, ligado ao id do destino |
| Destinos S3: assinatura e XML (Fase 9c) | SigV4 contra os vetores oficiais da AWS (get-vanilla, GetObject com Range, ListObjects) e codificação de URI/consulta; leitura das respostas XML (entidades, numéricas, CDATA e malformada viram erro, nunca pânico); endereços aceitos e recusados (HTTP só em loopback, subdomínio automático na AWS, bucket/pasta inválidos); datas HTTP; segredo fora do `Debug` |
| Destinos S3: armazenamento (Fase 9c) | contra servidores S3 de verdade (SeaweedFS 4.56 no WSL localmente e no Windows no CI, obrigatório com `PANDA_REQUIRE_S3_TESTS=1`): a mesma suíte de conformidade; **gravações condicionais provadas** (SeaweedFS aceito; Garage, que as ignora, recusado); segredo errado e chave desconhecida = `auth_failed` sem o segredo na mensagem; bucket inexistente; servidor desligado = indisponível em segundos; **certificado autoassinado recusado** (porta HTTPS do mesmo servidor); conteúdo que volta diferente, objeto que "encolhe" depois de aceito, objeto plantado com o nome logo antes (nada sobrescrito, o plantado fica intacto), queda simulada; conexão cortada no meio de um PUT de 2 MB (proxy TCP): nada com o nome final e o envio seguinte funciona; **nenhum `DELETE` sai** (proxy confere todos os pedidos de conformidade, reserva e substituição) e a reserva liberada fica "livre"; reserva abandonada vence pela hora do servidor e o dono antigo percebe e não publica; renovação mantém o dono e muda a versão; reserva perdida impede na hora a substituição de chave; **queda de rede de ~2,5 s durante as renovações não perde a reserva**; **sem confirmar a reserva há metade do prazo, nada mais é publicado**; objeto existente de mesmo tamanho e outro conteúdo = conflito (nunca "já estava lá"); **fatia de chave trocada por outro entre a leitura da versão e a gravação nunca é sobrescrita** (`If-Match`); **objeto reprovado na releitura fica vazio e o envio seguinte o substitui**; listagem com 1005 objetos (paginação); marca achada na raiz e acima; porta padrão escrita = mesmo endereço |
| Destinos S3: motor (Fase 9c) | cadastro (dados no catálogo, segredo fora dele), envio, reenvio sem nada novo, conferência sem senha, completa só baixando, download retomado, restauração da cópia baixada = do original, backup novo e só ele enviado, reserva livre no fim; queda no meio sem snapshot falso e retomada (sem temporários a limpar); **processo morto no meio do envio** (depois do cabeçalho, no meio dos dados, depois do 1º commit): nenhum commit sem o que precisa, reserva ocupada e assumida na hora no envio seguinte; repositório sem cifra recusado sem gravar nada no bucket; sem segredo, segredo errado (não aparece) e certo; objeto alterado no bucket acusado, não baixado, cópia não aberta, envio seguinte não "conserta"; **objeto reprovado na releitura não passa como enviado no envio seguinte** (substituído; conferência completa OK); mesma pasta de novo e pelo outro nome do servidor (`localhost` × `127.0.0.1`, marca do destino) = já cadastrada; pasta com outros arquivos e bucket inexistente recusados; servidor sem condições recusado no cadastro (Garage); original perdido e restauração pela cópia baixada |
| CLI destinos S3 (Fase 9c) | argumentos faltando e endereçamento desconhecido recusados; segredo errado não cadastra nada nem aparece; cadastro, `listar` (texto e JSON com dados do bucket, sem segredo), mesma pasta de novo recusada, enviar e verificar sem digitar nada (pelo id e pela URL), completa só com `--baixar-em`; **o segredo não aparece em nenhum arquivo do aplicativo**; `destino senha` errado recusado e o guardado continua valendo; restauração com o original sumido baixando a cópia; `remover` apaga o segredo; repositório sem cifra recusado |
| Catálogo v9 (Fase 9c) | migração v8 → v9 com destinos SFTP preservados e v7 → v9 direto; dados S3 ida e volta sem segredo; CHECKs (URL, pasta, bucket, endereçamento, chave vazia) sem deixar nada pela metade; apagar o destino apaga os dados S3; checksum da 0009 congelado |
| Coleta de lixo: repositório (Fase 10) | nos 3 formatos: esquecer um snapshot apaga só o que nenhum outro usa (objetos e manifest), os que ficam relidos byte a byte; esquecer todos esvazia os dados e mantém o repositório; sobras de backup interrompido são coletadas; a prévia (`gc_simulate_forgetting`) prevê exatamente os arquivos e bytes apagados; **nada** é apagado se um snapshot que fica não pode ser lido, se há operação interrompida sem resolução ou commit com nome estranho; arquivos fora do padrão nunca apagados; nome de snapshot inválido recusado antes de tudo; falha injetada em cada exclusão (commit, objeto, manifest; 1ª e seguintes) nos 3 formatos: reabrir, verificação completa OK e a coleta seguinte termina |
| Retenção: regras (Fase 10) | últimos/diários/semanais/mensais/anuais/dentro de N dias por pasta de origem; o mais recente de cada pasta sempre fica; com o mais recente danificado, o último íntegro também; data no futuro (relógio errado) fica e não toma o lugar do mais recente; danificado e data ilegível nunca marcados; dias pelo fuso do Windows (limites do dia local; horário de verão de 2018 no fuso de Brasília conferido) |
| Retenção: motor (Fase 10) | regras → prévia (bytes previstos = bytes apagados) → marca com prazo → coleta antes do prazo não remove nada (marcado continua restaurável) → depois do prazo remove, verificação completa sem órfãos, restauração idêntica dos que ficam, história de versões refeita, reabrir não "descobre" nem rebaixa nada; desfazer a marca; mais recente só com pedido explícito; coleta interrompida entre o repositório e o catálogo concluída na abertura seguinte (removido, não `degraded`); **queda do processo** em cada ponto de exclusão (processo filho, sai com código 86) com tudo o que fica verificado e restaurado; backups e coletas disputando o repositório em paralelo (10 backups, coleta em laço): nenhum pedaço de snapshot que fica perdido; envio para cópia com uma coleta no meio da listagem: a cópia nunca recebe commit sem os dados e o envio seguinte é limpo; a cópia mantém o que a retenção removeu aqui (e restaura), com aviso próprio; desfazer recusado quando o snapshot já saiu; marcado que some **antes** do prazo vira `degraded` (não "removido"); marca vencida do último íntegro retida na coleta (e esquecer à mão recusado); cópia aberta por outro caminho não é coletada; coleta interrompida no meio diz o que saiu e o catálogo registra na hora; commit publicado no meio da coleta e pastas/nomes estranhos não apagados (prévia e coleta listam os mesmos) |
| Monitor × coleta (Fase 10) | com uma coleta segurando o repositório, o monitor só adia o ciclo (sem erro, sem gravar), e copia a alteração assim que ele é liberado |
| CLI retenção (Fase 10) | `repo retencao definir/mostrar/previa/aplicar`, `repo esquecer [--desfazer]`, `repo gc [--simular]` ponta a ponta: sem regras recusado, limites dos argumentos, prévia não marca, mais recente recusado, desfazer sem senha, coleta dentro do prazo não remove, depois do prazo remove 1 e diz que as cópias não mudaram, `verify --full`, lista e restauração dos que ficam |
| Catálogo v10 (Fase 10) | migração v9 → v10 com destinos S3 e snapshots preservados (e v7/v8 direto); regras ida e volta com os limites; marca guarda o primeiro prazo e pode ser desfeita até a remoção; marca de snapshot desconhecido/de outro repositório não marca nada; concluir a remoção tira o snapshot, métricas e índices do catálogo e solta a pasta monitorada |
| Detecção: sinais (Fase 11) | entropia; assinaturas; amostragem pelo `Sampler` igual ao lido; exceções; volume exige número **e** percentual; bilhete sozinho não alerta (só corrobora); extensão nunca vista só conta com arquivos sumidos (≥ metade) |
| Laboratório de ataque (Fase 11) | pasta de usuário (6 pastas × 10 arquivos: txt, csv, md, docx, xlsx, pptx, jpg, png, pdf) cifrada com **XChaCha20 real** (`panda-crypto`) de 4 formas — no lugar, extensão acrescentada + original apagado, nome aleatório com extensão nova + bilhete em cada pasta, só os primeiros 16 KiB (tamanho igual): todas alertam nas 3 sensibilidades, com as contagens exatas (60 arquivos; 36 de tipo + 24 de texto quando no lugar); ataque pequeno (10 arquivos) só alerta na sensibilidade alta |
| Falsos positivos (Fase 11) | sem alerta na sensibilidade **alta**: descompactar 150 arquivos; `cargo clean` + build (160 binários somem e voltam com outro nome); primeiro build com tipos binários novos; `git checkout` + `git gc`; renomear 120 fotos; baixar 120 compactados/downloads incompletos; editar 60 planilhas com arquivos de trava `~$`; compactar uma pasta e apagá-la; o mesmo `LICENSE` em 80 pastas novas. Cofre cifrado do próprio usuário **alerta** (esperado) e deixa de alertar com exceção por extensão ou subpasta |
| Monitor × ataque (Fase 11) | cada ataque do laboratório com o monitor rodando: alerta de atividade com evidências (caminhos relativos), snapshot do ciclo gravado e marcado, pasta pausada (mudança nova vai para a fila, sem backup), exclusões congeladas (`security.frozen`), **restauração do snapshot de antes igual ao original byte a byte**; falso positivo retoma e a fila vira backup sem novo alerta; ataque confirmado mantém o snapshot suspeito e a retomada exige o repositório aberto. **Queda do processo** logo depois do alerta (ponto `AlertRecorded`, processo filho): alerta, pausa e ciclo fechados juntos; reiniciado continua pausado sem novo backup nem novo alerta |
| Alarme do repositório (Fase 11) | o próprio backup não dispara alarme; um byte alterado num objeto → alerta de repositório (evidência `repository_file`); commit apagado → snapshot com problema entra no **mesmo** alerta (`repository_damage`); coleta legítima com o monitor rodando (commit, manifest e objetos apagados) → nenhum alarme; `check_object_file` nos 3 formatos: íntegro, sumido, byte alterado e **objeto trocado por outro válido** |
| Decisões (Fase 11) | resolver só com o repositório do alerta aberto (`security.wrong_repository`), uma vez só (`security.alert_not_open`), alerta desconhecido; congelamento manual soma com alertas (descongelar não libera com alerta aberto); retenção: snapshot suspeito mantido, fora da contagem e nunca "o mais recente"; dano novo congela a coleta (teste da Fase 10 atualizado) |
| CLI segurança (Fase 11) | repositório cifrado, ponta a ponta: `seguranca config` (por caminho, normaliza `.HC` e `Cofre\`), alerta e pausa no console do `monitor run`, `seguranca status` (código de saída 2 com alerta aberto, evidências, último backup antes do alerta + comando de restauração), `monitor status` com a pausa, `repo gc` recusado e `--simular` avisando, `monitor retomar` recusado com alerta aberto, `resolver` com senha errada recusado, `--ataque` com a senha, retomar com senha, pausa manual sem senha, `congelar`/`descongelar` (senha errada recusada), `auditoria listar` com os 7 tipos novos, `auditoria exportar` (cabeçalho, contagem, sem a pasta de dados, recusa sobrescrever); redação de caminhos/endereços (teste de unidade) |
| S3 imutável: armazenamento (Fase 11b) | servidor S3 real com Object Lock (SeaweedFS; buckets COMPLIANCE e GOVERNANCE de 1 dia criados pelo script): suíte de conformidade inteira no bucket travado; prova da trava + ataque com a chave do app (gravar por cima, marca de exclusão, apagar versão recusado, nada perdido); bucket sem trava e retenção menor que a pedida recusados; GOVERNANCE informado; trava estendida e nunca encurtada; chave sem `PutObjectRetention` recusada no cadastro; chave que contorna GOVERNANCE (a do administrador) recusada, e em COMPLIANCE nem ela apaga; vista de antes do ataque (só leitura) e vista de agora (a marca de exclusão esconde o arquivo) |
| S3 imutável: motor e CLI (Fase 11b) | **aceite**: envio para destino imutável → ataque com a chave do app (lixo por cima de tudo, commits "apagados", apagar versões recusado) → linha do tempo mostra e sugere a data → conferência acusa → repositório local perdido → cópia lida na data de antes baixa inteira e os 2 snapshots restauram iguais; envio com `--em` recusado; bucket sem trava e pasta já usada recusados; trava antiga estendida quando chega a N/2; bucket que deixou de travar para o envio sem publicar snapshot; chave que perdeu `PutObjectRetention` falha com `destination.lock_not_renewed`; `--em` em destino pasta recusado; arquivos novos baixam a data garantida (`lock_floor`); troca de senha aparece como troca de chave, não como ataque; prazo fora de 1–36500 recusado antes de qualquer pedido; envio que cai no meio depois de gravar não deixa o catálogo prometendo a trava antiga; destino COMPLIANCE recusa objeto em GOVERNANCE (e apaga a data garantida); versões de antes do cadastro não são ataque; envio sem nada novo mantém a data; fatias trocadas pelo atacante contam como gravação por cima; ler o passado não grava reserva. CLI ponta a ponta: cadastro recusado em bucket comum e com prazo maior que o do bucket, `--imutavel-dias`, `listar` (texto e JSON com `lock`), envio com a trava, `historico` limpo, `--em` inválido, antes do envio (falha) e depois (baixa e restaura) |
| Catálogo v12 (Fase 11b) | migração v11 → v12 (destinos continuam comuns, trava ida e volta, `renewed_until`, apagar o destino apaga a trava) |
| Catálogo v11 (Fase 11) | migração v10 → v11 sem alertas; alerta de atividade pausa, congela e marca na mesma transação; confirmado mantém pausa e marca; alerta de repositório junta evidências novas no aberto; congelamento manual, pausa e ajustes ida e volta |
| Revisão da Fase 11 | decidir com a abertura que acabou de achar dano novo é recusado e o resumo conta tudo o que o alerta juntou (`new_damage_found_while_opening_blocks_the_decision`); objeto preso durante a verificação completa não rebaixa nem alerta (`a_file_locked_by_another_program_is_not_damage`); queda entre o commit atacado e o alerta: os dois snapshots ficam suspeitos e o de antes restaura igual (`a_crash_between_the_commit_and_the_alert_marks_both_snapshots`, processo filho); cabeçalho do repositório apagado com o monitor rodando → alerta "não abre mais"; só a data mudou (planilhas que são HTML) → nada medido; `x.log` → `x.log.gz` sem alerta; sumidos de subpasta excluída não contam; retomar só desfaz a pausa conferida; `monitor remove` de pasta pausada por alerta recusado; `status --json` sai 2; retenção real (prévia) depois de ataque confirmado: o suspeito fica sem contar e o de antes do ataque é o mais recente; congelado recusa `retencao aplicar` e `esquecer` pela CLI; redação de caminhos com espaço, vírgula, `;`, parênteses e `//servidor` |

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

Testes de mutação da Fase 4 (código restaurado depois): limpar a fila
sem marca d'água → teste da fila; ignorar o aviso do vigia na
comparação rápida → teste "mesma data e tamanho"; exclusão sozinha não
contar como mudança → teste novo de exclusão (a mutação passou na
primeira rodada, o que revelou a falta desse teste); não registrar a
lacuna ao iniciar → teste de quedas; não conferir a identidade da pasta
→ teste de pasta removida/trocada.

Demonstração manual da Fase 4 (build release, pasta numa letra `subst`
no disco D:, estabilidade 2 s): 256 MiB + 502 arquivos. Primeiro backup
2,7 s depois de iniciar; alteração → backup em 2,2 s; criar + renomear
pasta + mover + excluir → um backup em 2,5 s; arquivo travado → backup
com a versão anterior em 2,2 s e versão nova na nova tentativa (30 s);
letra desmapeada → indisponível, nada gravado; reconectada →
conferência grava o arquivo criado enquanto estava fora; processo
encerrado à força + alteração + reinício → lacuna "interrompido" e backup
em 0,8 s. Restauração do último snapshot: 504 arquivos, 0 diferenças
de SHA-256 contra a pasta; `repo verify --full` OK.

Testes de mutação da Fase 5 (script que aplica cada mutação, roda os
testes de `panda-engine` e `panda-cli` e restaura o arquivo; todas
detectadas por **teste que falhou**, nenhuma por erro de compilação):
renomeação ignorada → teste do caminho antigo recriado; ID que continua
no caminho antigo virar renomeação → teste de hard link novo (acrescentado
antes da rodada, porque a revisão mostrou que nenhum teste cobria o caso); exclusões não registradas → teste
da CLI; "não copiado" virar "excluído" → teste de comparação; mudança só
de datas/atributos ignorada → teste das versões; versão de snapshot
degradado restaurável → teste de snapshot degradado; restaurar versão
trazer o snapshot inteiro → teste da CLI; sem reconstrução quando aparece
snapshot mais antigo → teste de ordem (reescrito antes da rodada: a
primeira versão apagava o índice inteiro e não exercitava a regra);
backup de pasta sem indexar → 10 testes de histórico; abrir o
repositório sem completar o índice → teste de quedas; arquivo que volta
depois de "não copiado" virar "criado", volta sem mudança não
registrada → teste do arquivo travado e teste de reconstrução; excluído
enquanto "não copiado" sumir sem registro → teste de comparação.

Demonstração manual da Fase 5 (build release, disco D:, pasta com 2002
arquivos em 20 pastas, 171 273 225 bytes incluindo 100 MiB aleatório):
20 backups com `snapshot create --dir` (primeiro 8,8 s; seguintes
2,6–6,0 s, média 4,2 s), com 10 alterações por backup, 5 renomeações,
uma pasta movida, 21 exclusões e um arquivo travado num backup. Linha do
tempo da pasta inteira: 2469 linhas; `history deleted`: 21 excluídos;
arquivo travado: "não copiado" e depois "copiado de novo, sem mudança";
renomeado: v2 "renomeado/movido (antes: pasta1\arq0.bin)". Cada
comando `history` leva 4,1–4,6 s, quase tudo da abertura do repositório
(`snapshot list` sozinho: 3,8–4,4 s, conferência rápida dos 20
snapshots, existente desde a Fase 2); índice dos 20 snapshots do zero
num catálogo novo: +0,3–0,6 s. Restaurações de versão (v1, v10, arquivo
excluído, 100 MiB): 4,9–5,1 s cada. Conferência independente com
SHA-256 (PowerShell, sem o código do PANDA) contra cópias feitas antes
das alterações: 4 de 4 iguais; original intacto (hash e data). Linha do
tempo idêntica no catálogo novo; `repo verify --full` OK (14,8 s).
Catálogo: 1,2 MB.

Testes de mutação da Fase 6 (script que aplica cada mutação, roda os
testes de `panda-repository`, `panda-catalog`, `panda-engine` e
`panda-cli` e restaura o arquivo): **15 de 15 detectadas, todas por
teste que falhou** (nenhuma por erro de compilação). Objeto existente
reaproveitado sem comparar o conteúdo, verificação completa sem recalcular
o HMAC, leitura de objeto sem recalcular o HMAC → teste do objeto com o
nome certo e outro conteúdo; id do formato 2 = BLAKE3 público → teste
de ids por repositório; chave de outro repositório aceita → teste da
chave; pedaço intermediário abaixo do mínimo → regra CDC do manifest;
semente = tabela pública → golden; divisor que perde o resto do buffer →
teste ponta a ponta da CLI; coleta que lista com snapshot ilegível ou
com manifest ilegível, coleta que ignora referências → testes da coleta;
reaproveitado contado como novo → medidas da CLI; abrir sem completar o
índice de pedaços, "primeiro snapshot" sobrescrito, sem refazer o índice
com snapshot mais antigo → testes do índice (o último acrescentado antes
da rodada, porque nenhum teste cobria a regra).

Testes de mutação da Fase 7 (script que aplica cada mutação, roda os
testes de `panda-crypto`, `panda-repository`, `panda-engine`,
`panda-monitor` e `panda-cli` e restaura o arquivo): **21 de 21
detectadas por teste que falhou**. Nonce fixo, cabeçalho do envelope
fora do AAD, senha curta aceita → testes ponta a ponta da CLI; nome
lógico fora do contexto → teste de arquivos trocados de lugar; subchave
HKDF que ignora a finalidade, slot sem o id do repositório, parâmetros
do Argon2 sem validação, conferência da chave de recuperação ignorada,
rotação que não troca a chave atual → testes do `panda-crypto`; keyset
sem o hash do cabeçalho → teste de cabeçalho adulterado; comprimir
mesmo quando aumenta → teste de quedas; auditoria de nonces que não
acusa repetição → teste da auditoria; rebaixamento aceito (pelo id, pelo
local, pela pasta, só pela pasta `keys`) → testes de cabeçalho forjado
do motor e do repositório; monitor gravando em repositório trocado →
teste do monitor; nova chave de recuperação não gravada → teste da CLI.
Três mutações **sobreviveram na primeira rodada** e mostraram testes que
faltavam: id do repositório fora do contexto (só pego porque cada
repositório tem chaves próprias) → teste do contexto com a mesma chave;
objeto aceito com a chave de metadados (o teste antigo mudava o id da
chave sem recifrar, e a tag já recusava) → objeto forjado corretamente
cifrado com a chave de metadados, recusado pela regra da chave; limite
de descompressão afrouxado → era mutação equivalente (há uma segunda
conferência depois de descomprimir); refeita sem as duas conferências e
com teste "logo acima do limite".

Testes de mutação da Fase 8 (mesmo script; as do grupo "admin" rodam
num processo elevado com `PANDA_REQUIRE_ADMIN_TESTS=1`): **19 de 19
detectadas por teste que falhou** (10 sem administrador, 9 com). `sempre`
sem cópia caindo no backup normal, VSS automático como padrão do motor,
uso do VSS fora da auditoria, acesso negado depois da elevação virando
"rode como administrador", CLI sem explicar que a cópia leria os itens em
uso, CLI com `nunca` por padrão, monitor criando cópia em todo ciclo ou
nunca, arquivo excluído das cópias contado como "a cópia ajudaria",
junção da listagem sem ignorar maiúsculas → testes sem administrador;
ordem da tabela de métodos COM trocada, caminho na cópia sem a parte
relativa, cópia persistente sem exclusão no fim, repositório dentro da
origem não reconhecido na cópia, leitura da pasta original em vez da
cópia, cópia apagada pelo Windows não percebida (camada VSS e motor),
monitor elevado sem confirmação, itens fora da cópia não buscados na
pasta original → testes com administrador. **Na primeira rodada**: três
sobreviveram (arquivo excluído contado como "ajudaria" e junção sem
maiúsculas → testes de unidade novos; motor sem conferir a cópia → teste
da conferência com a cópia apagada de verdade), três não rodaram porque
os trechos tinham mudado com as correções da revisão (refeitas), e a do
monitor elevado travou o teste em vez de falhar (agora o teste encerra o
monitor depois de 2 minutos). A mutação "cópia persistente" deixou 12
cópias persistentes no C: (o script não as apagava; agora apaga só as
que ela criou). **Ao apagá-las, o Windows apagou também cópias mais
antigas** (evento `volsnap` 95: "a cópia de sombra mais antiga do volume
foi excluída para permitir que cópias criadas posteriormente e marcadas
para exclusão sejam excluídas"); havia só cópias de teste (0 antes da
rodada), mas o efeito está em R53. Lacuna conhecida: a conferência da
cópia antes de gravar é testada direto (cópia apagada de verdade), não
com a cópia sumindo no meio de um backup (exigiria um gancho no motor).

Medições da Fase 8 (esta máquina, Windows 10, NVMe):

| Medição | Resultado |
|---|---|
| 1 GiB, primeiro backup sem VSS | 10,2 s |
| 1 GiB, releitura sem VSS (nada mudou) | 4,0 s |
| 1 GiB, releitura com VSS (duas vezes) | 8,5 s e 8,4 s (≈ 4,4 s para criar e apagar a cópia) |
| Cópia de sombra de processo morto apagada pelo Windows | 361 s depois de o processo morrer (coleta de clientes COM mortos) |
| Suíte inteira com administrador | 316 testes, 0 falhas, 516 s |
| Cópias de sombra no sistema antes e depois da suíte | 0 e 0 |

Repositório gravado por um processo elevado (com VSS) aberto depois sem
administrador: listagem, `verify --full`, restauração igual byte a byte
(`diff -r`) e novo snapshot funcionaram.

Revisão independente (agente, sem participar da implementação): ver
DECISIONS.md, ADR-017 (Fase 7) e ADR-018 (Fase 8). Dois testes que dependiam do tamanho aleatório dos
pedaços (cada repositório divide em pontos diferentes) falhavam às vezes
e foram corrigidos para medir no próprio arquivo.

Testes de mutação da Fase 9 (script que aplica cada mutação, roda os
testes de destino e restaura o arquivo; o grupo "admin" roda num
processo elevado com `PANDA_REQUIRE_ADMIN_TESTS=1`): **40 de 40
detectadas** (36 sem administrador, 4 com). Contrato: conteúdo diferente
contado como igual, sobrescrever, sem releitura, limpeza de qualquer
arquivo, junção aceita, reserva não exclusiva, nome final sem conferir o
tamanho, limpeza seguindo junção, raiz sem os links, UNC não é rede.
Inventário: manifest renomeado aceito, commits listados depois dos
dados. Motor: arquivo local não conferido, commits com problemas, commits
antes dos dados, tamanho diferente como "já estava lá", sem criptografia
na rede, pasta com arquivos aceita, outro repositório no envio, pasta
sumida recriada, trava de cópia desligada, fatia de chave não
substituída, problemas como "completo", queda como problema de arquivo,
temporários não limpos, envio sem reserva, marca de identidade nunca
encontrada, repositório por outro caminho, cabeçalho que falha seguindo,
item estranho só avisado, falha da fatia de chave seguindo, conferência
sem reler, conferência sem comparar chaves, `tmp` com arquivos do usuário
aceito; catálogo: falha contada como sucesso; CLI: `restore --copia`
lendo o original. Com administrador: trava sem a conferência física,
rede sem resolver links, envio para o próprio repositório por outro
nome, destino dentro do repositório pela rede. **Na primeira rodada**
(antes das correções da revisão): 2 sobreviveram — nome final sem
conferir o tamanho (teste novo com o servidor "truncando" depois de
publicar) e manifest renomeado aceito (teste novo).

Medições da Fase 9 (esta máquina, Windows 10; repositório no NVMe do
sistema; origem de 1,02 GiB aleatória: 8 × 128 MiB + 2000 × 10 KiB;
binário release):

| Medição | Resultado |
|---|---|
| Backup inicial (referência) | 27,6 s |
| 1º envio para outro disco (F:, HDD SATA), 2845 arquivos, 1044 MiB | 108,2 s (9,6 MiB/s) |
| Mesma pasta copiada pelo `robocopy` para o mesmo HDD (referência, sem flush por arquivo) | 25,0 s (≈ 47 MiB/s) |
| Envio sem nada novo | 0,33 s |
| Conferência sem senha / completa (logo depois do envio: lida do cache do Windows, não do disco) | 1,2 s / 5,0 s |
| Backup incremental (128 MiB trocados + 100 arquivos novos) e envio dele (196 arquivos, 129 MiB) | 8,0 s e 8,4 s |
| Restauração da cópia no HDD para o NVMe (1,04 GiB) | 22,5 s; SHA-256 dos 2108 arquivos igual à origem |
| 1º envio pela rede (`\\localhost\F$`, SMB com gravação direta), 3041 arquivos, 1173 MiB | 169,6 s (6,9 MiB/s) |
| Envio sem nada novo pela rede | 1,9 s |
| Conferência pela rede: sem senha / completa | 32,9 s / 179,5 s (a completa ainda relia tudo sem senha antes; corrigido, não medido de novo) |

O envio grava, faz flush e relê **cada arquivo** antes de dar o nome
final: no HDD, isso custa ~5× a cópia simples. Otimizar (flush em lote)
fica para depois e está na lista de decisões da fase.

Revisão independente (agente que não participou da implementação, só
leitura do commit): 1 problema alto (mesma pasta por outro nome: `\\localhost\C$\x`
× `C:\x`; repositório podia virar destino dele mesmo e a cópia podia ser
aberta como repositório por outro nome), 4 médios (arquivo da cópia
confiado só pelo tamanho, cabeçalho que falha sem interromper, fatia de
chave substituída sem interromper em caso de falha, trava acessando a
rede a cada abertura), 5 baixos (rede atrás de link, itens estranhos,
limpeza seguindo junção em `tmp`, conferência sem comparar chaves,
`tmp` com arquivos aceito, barra final) e lacunas de teste. Todos
corrigidos com teste, exceto: o envio continua confiando no tamanho do
que já está na cópia (R59, decisão da fase; a conferência sem senha
relê); a reserva com acesso negado ainda aparece como "ocupado" (baixo).
Durante as medições apareceu um defeito anterior (Fase 7): o PowerShell
5.1 põe um BOM UTF-8 antes do texto do pipe, e `--senha-stdin` o lia como
parte da senha (`repo init` nunca conferia as duas senhas; abrir dava
senha errada). Corrigido com teste.

CI remoto do commit da aprovação da Fase 8 (1f2f2d3, só documentação)
falhou em `lost_events_are_flagged_and_reconciled` (Fase 4): o snapshot
com os 1500 arquivos chegou, mas o teste esperava `files + unchanged ==
1500`, e `files` já é o total do snapshot (os reaproveitados estão
nele). Só aparece quando um ciclo cai no meio da gravação (runner
lento). Erro do teste, introduzido em 6897cc9; corrigido aqui e no teste
da fila cheia, que tinha a mesma condição.

Testes de mutação da Fase 9b (mesmo método da Fase 9: cada mutação
quebra uma proteção, roda os testes que deveriam pegá-la, e o arquivo é
restaurado):

| Mutação | Resultado |
|---|---|
| Chave do servidor não conferida | morta (`a_different_server_key_is_refused_before_authenticating`) |
| Releitura do temporário ignorada | morta (`faults_on_the_server_are_detected`) |
| Publicar com `posix-rename` (sobrescreve) | **sobreviveu** na 1ª rodada (o `put_new` confere antes; a proteção só vale numa corrida); criada a falha `PlantBeforePublish` e os testes de corrida: morta |
| Pasta: publicar substituindo | morta (`a_file_that_appears_just_before_publishing_is_never_overwritten`) |
| Link no caminho aceito | morta (`symlinks_on_the_server_are_refused`) |
| Reserva perdida ignorada | morta (`an_abandoned_reservation_expires_and_its_owner_notices`) |
| Dono da reserva sempre dado como morto | morta (idem) |
| Repositório sem cifra aceito no SFTP | morta (`an_unencrypted_repository_never_goes_to_a_server`) |
| Download grava commits mesmo com problema | morta (`a_corrupted_file_on_the_server_is_caught_and_never_downloaded_as_good`) |
| Download sem conferir o arquivo | morta (idem) |
| Servidor que é o repositório aceito | morta (`a_server_path_that_is_the_repository_is_refused`) |
| Download dentro do repositório aceito | morta (`bad_download_folders_are_refused`) |
| Qualquer resposta confirma a chave (CLI) | morta (`key_destination_asks_to_confirm_the_server_key`) |
| Conferência completa SFTP sem reler o servidor (achado da revisão) | morta (`a_full_check_rereads_the_server_even_with_a_reused_download_folder`) |
| Sem procurar a marca do destino no cadastro | morta (`the_same_server_folder_by_another_name_cannot_be_registered_twice`) |
| Substituir fatia de chave sem reler a reserva | morta (`a_lost_reservation_stops_key_replacement_at_once`) |
| Download substitui chave local diferente | morta (`different_local_keys_are_never_replaced_by_a_download`) |
| Sem apontar snapshots incompletos na pasta baixada | morta (`a_file_missing_on_the_server_is_reported_after_downloading`) |
| Leitura atravessa link | morta (`symlinks_on_the_server_are_refused`) |
| Renovação não muda a data da reserva | morta (`renewing_keeps_the_reservation_whole_and_fresh`) |
| Sem conferir as capacidades do servidor no cadastro | **sobreviveu**: os servidores de teste têm as capacidades; pegar essa mutação exige um servidor sem elas (ex.: `sftp-server -P posix-rename@openssh.com`), não montado nesta fase |

Revisão independente da Fase 9b (2026-12-05, um revisor sem o contexto
da implementação, lendo o código): 1 achado alto (conferência completa
com pasta baixada reaproveitada dava "OK" sem reler o servidor), 4
médios (arquivo apagado no servidor não apontado; download podia trocar
chave local mais nova pela da cópia; renovação da reserva truncava o
arquivo e a liberação não esperava a renovação, podendo deixar a reserva
vazia; computador identificado só pelo nome) e 6 baixos (janela do
`put_replace` depois de perder a reserva; tomada de reserva tratando
qualquer erro como ocupado e podendo levar uma reserva nova; leitura
seguindo link; "no file" do servidor tratado como queda e dica de frase
errada para chave RSA; senha copiada para a memória do SSH sem zerar;
sem `fsync` da pasta depois do rename). Todos corrigidos com teste,
menos os dois últimos, documentados: a cópia da senha dentro da `russh`
(SECURITY §8.2) e o `fsync` da pasta, que o protocolo SFTP não oferece
(R60). Também corrigida a falha do CI no OpenSSH do Windows (o
`realpath` dele não resolve links: a mesma pasta por link foi aceita) com
a marca do destino.

Medições da Fase 9b (esta máquina, Windows 10; binário release;
repositório e pasta de referência no D:; servidor OpenSSH no WSL
Ubuntu 24.04 pela interface local 127.0.0.1, autenticação por chave):
origem com 1546 arquivos, 555 MiB (40 de 8 MiB e 3 de 25 MiB
aleatórios, 3 de 25 MiB e 750 pequenos comprimíveis, 750 pequenos
aleatórios).

| Operação | Tempo |
|---|---|
| Backup (referência) | 11,7 s |
| Cadastro do destino SFTP (conexão, provas do servidor, marca) | 0,2 s |
| 1º envio SFTP: 1857 arquivos, 438,4 MiB | 56,7 s (7,7 MiB/s) |
| 1º envio da mesma cópia para uma pasta no D: (referência) | 10,9 s (≈ 40 MiB/s) |
| Envio sem nada novo (SFTP) | 0,8 s |
| Conferência sem senha (relê cada arquivo pelo SFTP) | 12,8 s |
| Conferência completa (baixa a cópia e decifra tudo) | 25,2 s |
| Restauração baixando a cópia para pasta nova | 29,6 s; SHA-256 dos 1546 arquivos igual à origem |

O envio SFTP é ~5× mais lento que o envio para pasta: cada arquivo
custa várias idas e voltas (criar, gravar, `fsync`, reler inteiro,
renomear, conferir o tamanho) em série, numa conexão só. Otimizar
(pedidos em paralelo, releitura por hash do servidor quando houver) ficou
fora desta fase (decisão 8 do ADR-020). Pela interface local não há
latência de rede: numa rede real, com dezenas de ms por ida e volta, o
custo por arquivo cresce.

Testes de mutação da Fase 9c (mesmo método; script no rascunho, cada
mutação roda os testes S3 que deveriam pegá-la contra o SeaweedFS e o
Garage, e o arquivo é restaurado):

| Mutação | Resultado |
|---|---|
| PUT sem `If-None-Match` (sobrescreve) | morta (`faults_on_the_server_are_detected_and_nothing_is_overwritten`) |
| Sem releitura depois do PUT | morta (idem) |
| Objeto existente diferente dado como igual | **sobreviveu** na 1ª rodada (o objeto plantado tinha outro tamanho e a leitura limitada já acusava); criado o teste de mesmo tamanho: morta (`an_existing_object_of_the_same_size_but_other_content_is_a_conflict`) |
| Servidor que ignora `If-None-Match` aceito | morta (`a_server_that_ignores_conditions_is_refused`, Garage) |
| Reserva ocupada tomada sempre | morta (`an_abandoned_reservation_expires_and_its_owner_notices`) |
| Substituir sem reler a reserva | morta (`a_lost_reservation_stops_key_replacement_at_once`) |
| Renovação sem contador | morta (`renewing_keeps_the_reservation_fresh`) |
| Reserva não volta a "livre" ao liberar | morta (`nothing_is_ever_deleted_on_the_server`) |
| Substituição de chave sem `If-Match` | **sobreviveu** na 1ª rodada; criada a falha `PlantBeforePublish` no `put_replace` e o teste: morta (`a_key_changed_by_someone_else_just_before_replacing_is_never_overwritten`) |
| Cadastro sem conferir as condições | morta (`a_server_that_ignores_conditions_cannot_be_registered`) |
| Envio sem reconferir as condições | **sobreviveu**: pegá-la exige um servidor que perca as condições depois do cadastro (mesma situação da M13 da 9b); a conferência em si é testada no armazenamento e no cadastro |
| S3 tratado como pasta (sem baixar) | morta (`an_s3_copy_is_sent_verified_downloaded_and_restored_identically`) |
| Sem procurar a marca do destino | morta (`the_same_bucket_folder_cannot_be_registered_twice_even_by_another_name`) |
| Segredo guardado não usado (CLI) | morta (`s3_destination_from_registration_to_restore`) |
| Objeto reprovado não isolado (achado da revisão) | morta (`an_object_that_fails_the_reread_is_emptied_and_the_next_send_replaces_it`) |
| Motor confia em objeto vazio (achado da revisão) | morta (`an_object_that_fails_the_reread_does_not_pass_as_sent_on_the_next_send`) |
| Qualquer falha na renovação perde a reserva (achado da revisão) | morta (`a_short_network_outage_during_renewal_does_not_lose_the_reservation`) |
| Sem prazo local da reserva (achado da revisão) | morta (`a_process_without_confirming_the_reservation_for_half_the_term_stops_publishing`) |

Revisão independente da Fase 9c (2026-12-06, um revisor sem o contexto
da implementação, lendo o commit): nenhum achado alto; 2 médios e 7
baixos, todos corrigidos (ver ADR-021); os que mudam comportamento têm
teste e mutação acima.

Medições da Fase 9c (esta máquina, Windows 10; binário release;
repositório e pasta de referência no D:; SeaweedFS 4.56 no WSL Ubuntu
24.04 pela interface local 127.0.0.1, HTTP): origem com 1546 arquivos,
480 MiB (40 de 8 MiB e 3 de 25 MiB aleatórios, 3 de 25 MiB e 750
pequenos comprimíveis, 750 pequenos aleatórios; mesma composição da 9b,
com os pequenos menores).

| Operação | Tempo |
|---|---|
| Backup (referência) | 7,4 s |
| Cadastro do destino S3 (bucket, prova das condições, marca) | 0,9 s |
| 1º envio S3: 1098 arquivos, 401,0 MiB | 44,9 s (8,9 MiB/s) |
| 1º envio da mesma cópia para uma pasta no D: (referência) | 5,4 s (74 MiB/s) |
| Envio sem nada novo (S3) | 1,2 s |
| Conferência sem senha (relê cada objeto do S3) | 2,8 s |
| Conferência completa (baixa a cópia e decifra tudo) | 11,5 s |
| Restauração baixando a cópia para pasta nova | 14,2 s; SHA-256 dos 1546 arquivos igual à origem |

O envio S3 é ~8× mais lento que para pasta: cada arquivo custa PUT
(com SHA-256 do corpo calculado duas vezes: assinatura e
`x-amz-checksum-sha256`) e GET de releitura inteira, em série, numa
conexão só. Paralelismo ficou fora desta fase (decisão 11 do ADR-021).
Pela interface local não há latência nem limite de banda: num serviço
real o tempo é dominado pela conexão de internet (o envio sobe a cópia
inteira e a releitura a desce de novo, R66).

Testes de mutação da Fase 10 (mesmo método; script no rascunho, cada
mutação roda os testes que deveriam pegá-la, e o arquivo é restaurado;
conferido depois que nenhuma sobrou no código):

| Mutação | Resultado |
|---|---|
| Coleta segue com um snapshot restante ilegível | morta (`nothing_is_deleted_when_a_remaining_snapshot_cannot_be_read`) |
| Coleta segue com operação interrompida sem resolução | morta (`an_unresolved_operation_or_a_strange_commit_blocks_everything`) |
| Coleta segue com nome estranho em `commits` | morta (idem) |
| Apaga um objeto ainda usado | morta (`forgetting_a_snapshot_removes_only_what_no_other_snapshot_uses`, `a_failure_at_any_deletion_leaves_the_remaining_snapshots_whole` e outro) |
| Apaga manifests em uso | morta (idem) |
| Não reconfere a lista de commits depois de apagar | **sobreviveu** na 1ª rodada (sob o lock ninguém publica); criado um gancho só de teste que publica um commit no meio da coleta: morta (`a_commit_that_appears_during_the_collection_stops_it_before_any_data_is_deleted`) |
| Regras não protegem o mais recente | morta (`without_rules_only_the_newest_of_each_folder_stays` e outro) |
| Danificado entra nas regras | morta (`damaged_and_undated_snapshots_are_never_marked_nor_counted`) |
| Coleta ignora o prazo | morta (`rules_mark_with_a_deadline_and_the_collection_frees_space_keeping_the_rest_whole`) |
| Esquecer o mais recente sem pedido explícito | morta (`the_newest_of_a_folder_needs_an_explicit_request` e o de concorrência) |
| Sincronização ignora as marcas (removido vira `degraded`) | morta (coleta interrompida, queda em cada exclusão, envio durante a coleta) |
| Marcar de novo muda o prazo | morta (`marks_keep_the_first_deadline_and_can_be_undone_until_removal`) |
| Remoção não limpa a história | morta (`finishing_a_removal_takes_the_snapshot_and_its_indexes_out_of_the_catalog`) |
| Envio conta removidos aqui como "só na cópia" | morta (`copies_keep_what_the_retention_removed_here_and_say_so`) |
| `repo gc --simular` apaga de verdade | morta (`retention_from_rules_to_collection`, CLI) |

Revisão independente da Fase 10 (2026-12-06, um revisor sem o contexto
da implementação, lendo o commit): núcleo da coleta considerado correto;
1 achado alto, 5 médios e baixos, todos corrigidos ou documentados (ver
ADR-022). Mutações das proteções acrescentadas depois dela:

| Mutação | Resultado |
|---|---|
| Coleta não segura marca vencida do último íntegro | morta (`the_last_intact_snapshot_is_held_back_when_the_newest_becomes_damaged`) |
| Sincronização conclui remoção antes do prazo | morta (`a_marked_snapshot_that_vanishes_before_the_deadline_is_damaged_not_removed`) |
| Desfazer sem conferir se o snapshot existe | morta (idem e `undoing_a_mark_is_refused_once_the_snapshot_is_gone`) |
| Coleta numa pasta que pode ser cópia | morta (`a_copy_opened_under_another_path_is_never_collected`) |
| Data no futuro conta como normal | morta (`a_date_in_the_future_does_not_take_the_place_of_the_real_newest`) |
| Sem proteção do último íntegro | morta (`the_newest_intact_snapshot_stays_when_the_newest_is_damaged` e outro) |
| Interrupção dita como "nada foi apagado" | morta (`a_failure_at_any_deletion_leaves_the_remaining_snapshots_whole` e outro) |
| Motor não registra o que saiu numa interrupção | morta (`an_interrupted_collection_records_at_once_what_left`) |

Testes de mutação da Fase 11 (mesmo método; scripts no rascunho, cada
mutação roda os testes que deveriam pegá-la numa cópia do projeto, e o
arquivo é restaurado). 1ª rodada, no código antes da revisão: 27 de 29
mortas.

| Mutação | Resultado |
|---|---|
| Congelamento nunca recusa | morta |
| Coleta sem conferir congelamento | morta |
| Aplicar regras sem conferir congelamento | **sobreviveu** na 1ª rodada; testes da CLI agora tentam `retencao aplicar` e `esquecer` congelados: morta na 2ª |
| Suspeito conta como normal na retenção | **sobreviveu** na 1ª rodada; o teste do monitor agora faz a prévia real depois de ataque confirmado: morta na 2ª |
| Suspeito pode ser o mais recente | morta |
| Volume sem o percentual | morta |
| Volume sem o mínimo de arquivos | morta |
| Bilhete sozinho abre alerta | morta |
| Extensão nunca vista conta sem sumiço | morta |
| Extensão nunca vista nunca conta | morta |
| Sufixo acrescentado não conta | morta |
| Tipo ≠ assinatura desligado | morta |
| Texto aleatório desligado | morta |
| Exceções ignoradas | morta |
| Amostra só do começo (sem janelas) | morta |
| Alerta sem pausar a pasta | morta |
| Alerta sem fechar o ciclo | morta |
| Monitor ignora a pausa | morta |
| Monitor não mede atividade | morta (o filho do teste de queda esperava para sempre: ganhou prazo, agora falha sozinho) |
| Falso positivo não retoma a pasta | morta |
| Retomar após alerta sem abrir o repositório | morta |
| Resolver sem conferir o repositório | morta |
| Sincronização não abre alerta | morta |
| Vigia do repositório ignora alteração | morta |
| Objeto corrompido não é evidência | morta |
| Objeto sumido é dano (coleta vira alarme) | morta |
| Exportação sem esconder caminhos | morta |
| Estado congelado ignora alertas abertos | morta |
| Conferência do objeto (`check_object_file`) sempre íntegra | morta |

2ª rodada, no código depois da revisão independente (as 2 sobreviventes
e as proteções novas): **19 de 19 mortas**.

| Mutação | Resultado |
|---|---|
| Aplicar regras sem conferir congelamento | morta |
| Suspeito conta como normal na retenção | morta |
| Esquecer sem conferir congelamento | morta |
| Resolver com dano novo achado na mesma abertura | morta |
| Resumo do alerta de repositório não refeito ao juntar | morta |
| Retomar apaga qualquer pausa (sem conferir motivo/alerta) | morta |
| Suspeitos sem o intervalo desde o snapshot-base | morta |
| Alerta sem o commit do snapshot-base | morta |
| Vigia ignora o cabeçalho do repositório | morta |
| Repositório que não abre não alerta | morta |
| Mede arquivo com o mesmo conteúdo (só a data mudou) | morta |
| Assinatura válida conta como extensão nova | morta |
| Sumidos das exceções contam | morta |
| `io.unreadable_now` rebaixa o snapshot | morta |
| Erro de leitura vira objeto corrompido | morta |
| `monitor remove` tira a pausa do alerta | morta |
| `seguranca status --json` sai 0 com alerta aberto | morta |
| Exportação corta o caminho na vírgula | morta |
| Ignora alteração do repositório fora da janela do próprio ciclo | morta |

Medição da Fase 11 (release, HDD do computador de desenvolvimento,
medianas de 3; backup incremental com todos os arquivos alterados, com
e sem a medição de atividade):

| Pasta | Sem medição | Com medição | Diferença |
|---|---|---|---|
| 2000 arquivos × 64 KiB | 14,723 s | 14,875 s | +1,0% |
| 200 arquivos × 1 MiB | 2,628 s | 2,862 s | +8,9% |

Alarme do repositório: abertura + sincronização 0,13–0,16 s (2000
arquivos) e 0,02–0,03 s (200 arquivos); conferir um objeto tocado
(`check_object_file`) 0,15–0,20 ms (objetos de 64 KiB) e 1,0–1,1 ms
(objetos de 1 MiB), lendo o objeto inteiro. A diferença de +8,9% nos
arquivos de 1 MiB não foi investigada nesta fase (fica como linha de base;
não otimizar sem medir de novo).

Testes de mutação da Fase 11b (mesmo método, numa cópia do projeto,
contra o SeaweedFS com Object Lock; scripts `mut11b*.py` no rascunho).
1ª rodada, no código antes da revisão: 19 de 22 mortas.

| Mutação | Resultado |
|---|---|
| Data da trava não conferida | morta |
| Objeto sem cabeçalho de trava aceito | morta |
| Prova não exige que apagar a versão seja recusado | sobreviveu (equivalente num servidor que trava; defesa em profundidade) |
| Prova aceita a extensão sem a data mudar | sobreviveu (idem; a prova sem a extensão é morta pela chave sem `PutObjectRetention`) |
| Releitura não anota a menor trava | morta |
| Vista ignora a data | morta |
| Vista ignora marca de exclusão | morta |
| Vista permite gravar | morta |
| Extensão aceita sem conferir | morta |
| Destino imutável aberto sem exigir trava | morta |
| Objeto sem trava não é fatal | morta |
| Extensão só quando já venceu | morta |
| Extensão ignora a trava vista no envio | morta |
| Extensão só até N dias | morta |
| Falha da extensão engolida | morta |
| Linha do tempo: arquivo novo conta como alteração | morta |
| Linha do tempo: troca de chave conta como alteração | morta |
| Linha do tempo: gravação por cima não conta | sobreviveu → teste novo (só gravação por cima), morta na 2ª rodada |
| Envio aceito na vista do passado | morta |
| Cadastro imutável em pasta já usada | morta |
| Prazo mínimo não validado | morta |
| `--em` aceito em destino pasta | morta |

2ª rodada, nas correções da revisão: 11 de 13 mortas (uma depois de um
teste novo).

| Mutação | Resultado |
|---|---|
| Prova não tenta contornar GOVERNANCE | morta |
| Prova aceita qualquer recusa (não só 403) | sobreviveu (equivalente: o servidor de teste sempre responde 403) |
| Destino COMPLIANCE aceita objeto em GOVERNANCE | morta |
| Vista do passado grava reserva | morta |
| Extensão aceita versão em outro modo | sobreviveu (precisa de versão em GOVERNANCE com data maior num destino COMPLIANCE; não montado) |
| Data garantida não desce antes de gravar | morta |
| Data garantida mantida depois de objeto sem trava | morta |
| Caminho rápido não regrava a data | morta |
| Troca de chave não vai para a auditoria | morta |
| Toda troca de chave é tida como nossa | morta |
| Versões de antes do cadastro entram | morta |
| Extensão inclui arquivos fora da cópia | sobreviveu → teste novo (arquivo plantado fora das pastas), morta |
| Linha do tempo: gravação por cima não conta | morta |

Gotcha do método: as cópias do projeto guardavam as datas dos arquivos
e dividiam a pasta de compilação; o cargo reaproveitou um crate antigo
(11 mutações "não compilavam"). Refeitas depois de atualizar as datas.

## 11. Fase Agente A (ADR-025)

| Área | O que é testado |
|---|---|
| Token e pipe | token do cliente: usuário, administrador, cópia herdável; personificação aninhada reaproveitada e desfeita mesmo com pânico; falha de personificação **não** roda a operação; pipe: ida e volta, segunda "primeira instância" recusada, pipe inexistente expira, cliente restrito visto como não administrador, cliente com só ler + gravar dados conversa mas **não** cria outra instância (controle: com acesso total cria); usuário restrito não cria instância num pipe com a DACL do serviço; o servidor abre a segunda instância com a primeira ocupada; conta procurada pelo nome dá o SID do token; SID achado no começo de um buffer maior |
| Authz | leitura conferida contra o SID: arquivo do próprio usuário lido; DACL só de metadados → não lê; arquivo só de SYSTEM → não lê (falha fechada) |
| Protocolo | ida e volta dos quadros; tamanho absurdo recusado sem alocar; lixo e truncamento são erro; `--data-dir`/`--local`, NUL, argumentos demais recusados; pasta atual absoluta; linhas de controle só com a marca do pedido |
| Cliente | pipe criado por outro processo com o nome de um serviço que está rodando → `Untrusted`, nenhum byte enviado |
| Classificação | o que reduz proteção/histórico exige administrador; comandos do dia a dia como usuário; `repo init`, `catalog init`, `monitor run`, `agente …` nunca pelo serviço; o processo do monitor só roda o monitor |
| Catálogo | cópia com outra chave (preserva id, auditoria, verificação; chave antiga não abre; não sobrescreve; chave errada não cria nada) |
| Aceitação (CI, administrador) | `scripts/agente-teste/aceitacao.ps1`: instala o serviço numa conta virtual, adota, e com token **sem elevação**: comandos pelo serviço; snapshot pula arquivo que o usuário não lê; restauração na própria pasta (dono = usuário) e negada em `C:\Windows`; gc/resolver/pausar/remover destino recusados (`agent.needs_admin`); `repo init` recusado; gravar/apagar/ler o repositório direto negados; modo local não abre o repositório; o monitor do serviço grava sozinho; quadros inválidos não derrubam o serviço; usuário não cria outra instância do pipe; desinstalar com adoção recusado; devolução + `catalog sync` + verificação; desinstalação preserva os dados |

Achados da CI (o roteiro de aceitação e o runner com administrador
elevado pegaram o que os testes locais não pegavam):

-   Agente B2, primeira rodada na CI (2026-12-09; antes a conta da
    GitHub recusava os jobs): com o VSS desligado, o VSS do runner
    respondeu `0x80042302` em `InitializeForBackup`, não "acesso negado"
    como no spike local, e a recusa saía como `vss.failed` (também no
    modo automático). Agora o serviço confere no próprio token se está em
    Operadores de Backup e recusa antes de chamar o VSS
    (`vss.not_allowed`); teste novo cobre o caminho sem o grupo. O
    roteiro procurava o segredo da pasta de rede como administrador, mas
    a pasta de chaves do serviço é só do serviço e do SYSTEM: agora
    confere que o administrador **não** lê e olha o arquivo por uma
    tarefa temporária como SYSTEM.

-   Instalação falhava com "SID inválido": `LookupAccountNameW` não
    informa o tamanho usado quando dá certo e o buffer inteiro era
    tratado como SID. Corrigido (tamanho pelo cabeçalho) e coberto por
    teste que procura o usuário atual pelo nome.
-   A DACL do pipe dava `GW` aos usuários, e `GW` inclui
    `FILE_CREATE_PIPE_INSTANCE`: um usuário sem elevação criava outra
    instância do pipe do serviço (o cliente ainda recusava o impostor
    pelo PID). Agora `0x12008b` (ler + gravar dados) e o cliente abre só
    com isso.
-   Essa primeira correção quebrou outra coisa (achada pela CI seguinte):
    a conta do serviço só entrava como usuário autenticado e também
    perdeu o direito de criar instâncias. O serviço passou a ter uma
    instância por vez (`pipe: CreateNamedPipeW … 5` no log) e, enquanto
    atendia, o nome ficava livre para qualquer um criar um pipe novo.
    Agora a DACL dá tudo ao SID do próprio servidor
    (`pipe_sddl(server_sid)`); teste novo abre a segunda instância com a
    primeira ocupada, e o roteiro confere que o log não tem erro de pipe.
-   Teste de pipe usava `OW` na DACL: com administrador elevado o dono do
    objeto é Administradores, o cliente restrito era barrado e o servidor
    ficava preso em `accept` até estourar o tempo do job. Agora SID
    explícito, e um cliente que falha nunca prende o servidor.
-   O monitor dentro do serviço se dizia "ADMINISTRADOR" (o token de
    serviço é elevado, mas não é de administrador); o aviso só vale fora
    do serviço, e o roteiro confere o log (com maiúsculas contando: a
    primeira versão da conferência achava "administrador: true" das
    linhas de pedido).
-   O roteiro agora para se instalar ou adotar falhar, para não conferir
    o resto sem o serviço.
-   CI do `main` depois do merge: corrida no `accept`. Um cliente que
    conecta e fecha antes de o servidor começar a esperar faz
    `ConnectNamedPipe` devolver `ERROR_NO_DATA` (232), e isso virava erro
    (no serviço: instância fechada e linha `pipe:` no log). Agora a
    instância é desconectada e volta a esperar, sem ser fechada; teste
    determinístico reproduz a corrida, e o teste do impostor não depende
    mais da ordem das threads.

Testes de mutação (17, todas mortas; uma só depois de teste novo):

| Mutação | Resultado |
|---|---|
| Cliente não confere o processo do pipe | morta |
| `--local` aceito do cliente | morta |
| NUL aceito na pasta atual | morta |
| Marca das linhas de controle ignorada | morta |
| Quadro acima de 1 MiB aceito | morta |
| `repo gc` sem administrador | morta |
| `repo esquecer` sem administrador | morta |
| `monitor run` pelo serviço | morta |
| Processo do monitor roda qualquer comando | morta |
| Personificação que falha roda a operação como o serviço | sobreviveu → teste novo (`failed_impersonation_never_runs_the_operation`), morta |
| Authz: acesso negado vira permitido | morta |
| Cópia do catálogo não relida com a chave nova | morta |
| SID da conta lido com o tamanho do buffer (código antigo) | morta |
| Cliente do pipe pede `GENERIC_WRITE` | morta |
| DACL do pipe volta a dar `GW` aos usuários | morta |
| DACL do pipe sem a ACE do servidor | morta localmente (erro 5 na segunda instância); na CI o runner é administrador e a ACE de Administradores mascara, por isso o roteiro também confere o log do serviço |
| `ERROR_NO_DATA` no `accept` volta a ser erro | morta (232, igual à CI) |

Não coberto por teste automático: dois usuários no mesmo computador
(`agent.not_owner`; a criação de um usuário de teste na CI ficou de fora
desta fase) e reinício do Windows com o serviço adotado (o spike provou o
DPAPI da conta virtual depois de reiniciar o serviço).

## 12. Fase Agente B1 (ADR-026)

| Área | O que é testado |
|---|---|
| Catálogo (migração 0013) | v12 migra para v13 com os padrões; agendas gravadas e valores fora da faixa recusados pelo esquema; falhas seguidas contadas, espera não conta, última execução lembrada; ligar a retenção recomeça pela prévia; remover destino apaga o estado das tarefas dele; snapshots pendentes/falhos não contam como "último snapshot"; checksum congelado |
| Quando roda | periódica a partir da última execução; envio depois de snapshot novo com intervalo mínimo; espera crescente depois de falha; espera de 15 min sem contar falha; pesadas esperam a tomada até 24 h; intervalo lido e escrito (`1m` a `366d`) |
| Comandos `agenda` | padrões marcados, definir e desligar; `executar-agora` envia, confere e acha cópia corrompida (código 2); retenção espera sem regras e com o repositório congelado; `agente tarefas` recusado fora do serviço |
| Classificação | o processo de tarefas só roda tarefas; `repo init` exige administrador; desligar e retenção exigem administrador; usuário só deixa mais frequente |
| Bandeja | resumo da CLI lido; avisos mostrados uma vez, o mais grave primeiro, mesmo depois de novo login; lista de vistos com limite; sem pasta de dados = só memória; erros que fecham a bandeja (não instalado, não é o dono) e que avisam (parado, impostor); campos fixos cortados e terminados; ícone embutido é PNG |
| Windows | estado da bateria lido; token mantido duplicado |
| Aceitação (CI, administrador) | `scripts/agente-teste/aceitacao.ps1` estendido: envio automático para cópia em pasta depois do snapshot do monitor; conferência e verificação agendadas e na auditoria; usuário sem elevação não desliga, não deixa menos frequente, não liga nem roda a retenção (`agent.needs_admin`); administrador liga a retenção: primeira rodada prévia (auditoria `repository.gc_simulated`), segunda aplica; congelado → `security.frozen`; rodada perdida roda depois de parar o serviço além do intervalo; resumo do dono sem caminhos; bandeja instalada, no `Run`, aberta para o dono, segunda instância fecha; `repo init` pelo serviço recusado sem elevação (nada criado) e funcionando com ela (usuário não grava na pasta nova; snapshot pelo serviço); desinstalação remove bandeja e registro |

Não coberto automaticamente: a notificação aparecendo na tela (a CI não
tem área de notificação visível; a lógica de quais avisos mostrar é
testada) e "outro usuário abre a bandeja" (precisa de uma segunda conta
logada; a recusa `agent.not_owner` é a mesma da Agente A).

## 13. Fase Agente B2 (ADR-027)

| Área | O que é testado |
|---|---|
| VSS (unidade) | códigos e textos de `vss.not_allowed` (com o comando que liga) e `vss.low_space` (livre e mínimo em MiB); sobra para diferenças do disco do sistema lida, com ou sem administrador, e nunca maior que o livre no disco |
| Rede (unidade) | pasta compartilhada de um caminho UNC (também `\\?\UNC\`); letra de unidade, caminho local e `\\?\C:` não são de rede; servidor inexistente falha com código e texto; conexão que falhou não faz o serviço agir como ele mesmo na pasta |
| CLI (integração) | `--usuario-rede` fora do serviço recusado (`cli.args`), nada cadastrado, senha fora da saída; `--usuario-rede` sem `--pasta` recusado; `agente vss` em serviço inexistente (`agent.not_installed`) e ação inválida |
| Spike local (administrador, UAC) | `spikes/agent-b2/run.ps1` com o código do produto: VSS recusado com só o direito de backup e com `VssAccessControl`, funcionando com o grupo; `netuse::connect` grava, lê e apaga; `spikes/agent-b2/produto-local.ps1`: 16 conferências do `agente vss` num serviço de teste sem adoção (estado inicial, ligar, idempotente, privilégios sem restaurar, desligar, desinstalar com VSS ligado tira do grupo, nada no login) |
| Aceitação (CI, administrador) | `scripts/agente-teste/aceitacao.ps1`: VSS desligado por padrão (`sempre` → `vss.not_allowed`, `auto` segue e diz por quê); sem elevação não liga; ligado, arquivo aberto sem compartilhamento lido pela cópia e restaurado; o que o usuário não lê continua de fora; serviço sem `SeRestorePrivilege`; desligar tira do grupo; pasta de rede (usuário local + compartilhamento na própria máquina): sem usuário recusada, sem elevação recusada, senha errada recusada sem aparecer, cadastrada, envio e conferência pelo usuário sem elevação, arquivos na pasta compartilhada, segredo não em texto puro, senha fora do log; desinstalar com VSS ligado tira do grupo |

Não coberto automaticamente: pasta de rede em **outro** computador (a CI
só tem a própria máquina; `\\localhost` passa pelo mesmo caminho do
Windows, mas não testa domínio nem servidor NAS); R53 com cópias
persistentes roda só na CI (spike, não na suíte), nunca na máquina do
usuário.

## 14. Fase 12a (ADR-028)

| Área | O que é testado |
|---|---|
| Progresso (unidade) | avisos espaçados por etapa (estado isolado); bytes somados dentro de um item grande movem o último aviso, outra etapa não mexe, depois do fim nada é avisado; JSON em camelCase sem caminhos |
| CLI (integração, `tests/interface.rs`) | `--progresso`: backup termina com `finished`, 3 arquivos e bytes exatos; só as chaves de contagem, nenhum nome de pasta ou arquivo na saída de erro; verificação 1 de 1; envio e conferência terminam com feito = total; sem a opção, nenhuma linha. `repo estatisticas`: sem senha `cli.secret_missing`, senha errada `repo.wrong_password`; vazio = zeros; dois snapshots iguais dobram a soma, não o único; arquivos iguais guardados uma vez; economia de compressão = único − gravado; texto mostra as duas economias separadas. `snapshot list --catalogo`: sem senha, aceita barras e maiúsculas diferentes, repositório não cadastrado dá `cli.repo_not_registered` |
| Ponte (Rust, `apps/desktop/src-tauri/src/bridge/tests.rs`) | pedidos viram argumentos fixos e senhas vão só para a entrada padrão; operação desconhecida ou campo extra recusados; valores que virariam opção, caminhos relativos, identificadores inválidos, senha com quebra de linha, S3 sem https, SFTP sem `SHA256:` recusados; `Debug` não mostra segredos; **a CLI de verdade** numa pasta temporária: catálogo, repositório (chave de recuperação), backup sem senha recusado com código e sem a senha na mensagem, backup com senha e progresso final, estatísticas, lista; CLI ausente |
| Interface (vitest, ponte simulada no formato da CLI) | menu só com as telas existentes; primeira vez só prepara o catálogo quando o usuário pede; CLI ausente avisada sem nenhum pedido; painel com dados reais e "não medido" antes de medir; senha pedida, senha errada avisada e janela limpa, senha certa mede; compressão negativa explicada; criar repositório (senhas diferentes bloqueiam, chave de recuperação só fecha depois de confirmar); backup com progresso sem porcentagem inventada; pausar e parar de monitorar com confirmação; envio, conferência com arquivo danificado vira erro, cadastro S3 só completo e com https, remover com confirmação; falha de um repositório vira aviso; tema e intensidade das animações |
| Demonstração manual (compilação de desenvolvimento, `PANDA_DEV_DATA_DIR` numa pasta de teste) | painel com dados reais, medição de economia, Meus backups, envio real com resultado, conferência completa com barra de progresso, tema escuro, senha errada e certa num repositório sem chave lembrada |

Não coberto automaticamente: clique de ponta a ponta na janela real
(WebDriver fica para depois; a demonstração foi manual), o seletor de
pastas nativo (simulado nos testes).

## 15. Fase 12b (ADR-029)

| Área | O que é testado |
|---|---|
| Explorador (unidade, `apps/panda-cli/src/explore/tests.rs`) | raiz com pastas primeiro e em ordem de nome, arquivos e bytes dentro de cada pasta (em qualquer nível), pasta vazia com zero, data em RFC 3339, itens não copiados só da pasta mostrada; subpasta sem diferenciar maiúsculas devolvendo o nome do snapshot; pasta inexistente `cli.path_not_in_snapshot`, arquivo `cli.not_a_folder`; divisão de caminho e conversão de FILETIME |
| CLI (integração, `tests/interface.rs`) | `snapshot explorar` sem senha recusado, com senha lista raiz e subpasta (`--pasta sub` acha `Sub`); `history deleted/versions/timeline --catalogo` sem senha acham o arquivo excluído, a versão 1 restaurável e as mudanças |
| Ponte (Rust) | argumentos fixos de histórico, explorar, restaurar (com caminho, cópia e download) e restaurar versão; caminho com `..`, barra, vazio ou controle recusado; destino relativo, cópia com id inválido, caminho vazio, snapshot inválido, versão 0 e arquivo relativo recusados; **CLI de verdade**: explorar, versões, restaurar o snapshot com progresso final e conteúdo igual ao original, restaurar de novo na mesma pasta recusado, restaurar uma versão |
| Interface (vitest) | linha do tempo agrupada por backup com resumo e aviso de alterações sem backup; janela de restauração só libera com pasta escolhida e nome válido, mostra o caminho final, pedido exato e resultado com aviso; explorar pede a senha uma vez e não pede de novo ao entrar numa pasta, mostra itens não copiados, restaura um item com o caminho por partes; versões restauram a versão escolhida; excluídos restauram a última versão; cópia SFTP exige a pasta de download; auxiliares (caminhos, nomes inválidos, agrupamento, plural) |
| Demonstração manual (`PANDA_DEV_DATA_DIR`, pasta de teste) | linha do tempo com 6 backups reais (alterado, excluído, novos), explorar o backup e entrar em subpasta, restaurar a pasta Fotos pelo seletor nativo numa pasta nova (2 arquivos, 2 pastas, conteúdo conferido no disco), aba de excluídos com a última versão; corrigida na demonstração a linha da tabela quebrada pela célula de ações |

Não coberto automaticamente: o seletor de pastas nativo (simulado) e o
clique de ponta a ponta na janela real.

## 16. Fase 12c1 (ADR-030)

| Área | O que é testado |
|---|---|
| Elevação (`panda-fs-windows/src/elevate/tests.rs`) | citação de argumentos (espaços, aspas, barras no fim, vazio, acentos) conferida separando de volta com `CommandLineToArgvW`; NUL recusado |
| CLI (`tests/agenda.rs`) | rodar à mão sem a senha ou com a errada: erro com o código de senha, nenhuma linha de execução e nada registrado; com a senha, roda e registra |
| CLI (`channel.rs`) | sem canal nada muda; pedido completo lido; nome fora do padrão, PID zero ou ausente e usuário inválido recusados |
| Canal (`desktop/src-tauri/src/admin/tests.rs`, CLI de verdade sem elevação) | senha duas vezes pela entrada, resultado, progresso e erro com código (sem a senha na mensagem) passam pelos pipes; sem a linha da senha a CLI recebe o fim da entrada; outro usuário do Windows recusado com `ui.admin_other_user`; PID combinado errado faz a CLI não ligar; intruso conectado no lugar do processo cancela o pedido (`ui.admin_channel`); processo que termina sem conectar e UAC recusado não travam |
| Elevação real (mesmo arquivo) | só num processo já administrador (CI, sem pergunta; falha sem administrador com `PANDA_REQUIRE_ADMIN_TESTS`): a CLI roda elevada, cria o catálogo na pasta pedida e responde |
| Ponte (Rust) | argumentos fixos de agenda, retenção (regras viram opções), prévia, aplicar, desfazer marca, coleta, senha (atual/nova/nova pela entrada), serviço e VSS; intervalo, regras, período e senha com quebra de linha inválidos recusados; tarefa ou campo fora da lista nem viram pedido; lista fechada do que pode rodar como administrador (prévias, leitura, backup e restauração nunca); período de segurança 0 recusado; CLI recusando os argumentos (código 2 sem relatório) vira erro `cli.usage`, não sucesso; **CLI de verdade**: agenda padrão, mudar, rodar agora (uma linha por destino, com dois destinos), desligar; regras, prévia que não marca, aplicar, desfazer a marca, coleta que não apaga nada dentro do período; trocar a senha (a velha não abre mais), lembrar, esquecer, senha nova fraca recusada sem trocar |
| Interface (vitest, `Settings.test.tsx` e `settingsHelpers.test.ts`) | tarefas com intervalo e resultado; mudar o intervalo pede administrador só depois da recusa da CLI e repete elevado; recusar o administrador não eleva nada; rodar agora pede a senha e resume; regras pela sugestão, prévia pede a senha uma vez e marcar reaproveita a mesma; desfazer marca; limpeza só depois da prévia e do "não tem volta"; trocar a senha confere tamanho e confirmação e não abre a janela de senha com a atual errada; esquecer pergunta antes; instalar explica, roda como administrador e mostra a recusa do UAC; auxiliares (intervalos, regras em frases, última execução) |
| Demonstração manual (`PANDA_DEV_DATA_DIR`, pasta de teste com 5 backups) | tarefas com intervalo e última execução; rodar agora a verificação (pede a senha, "Tudo certo"); mudar o envio para 6 horas; retenção: prévia (1 fica, 3 a marcar, 1 já marcado, espaço que volta), marcar 3 sem pedir a senha de novo, desfazer uma marca, limpeza sem nada vencido explicando o prazo; trocar a senha (a antiga recusada e a nova aceita pela CLI, conferido) e lembrar a chave (arquivo criado na pasta de teste); aba Serviço só vista. Achados corrigidos na hora: rodar agora sem senha virava "falhou" registrado sem pedir a senha; período de segurança 0 mostrava "Regras salvas" sem salvar (erro de uso da CLI lido como "problemas"); mensagens de resultado abaixo da dobra; marcados fora de ordem; rótulo "entre os últimos" |

Não coberto automaticamente: o UAC de verdade numa máquina com
confirmação (o CI já é administrador) e instalar/adotar o serviço pela
janela nesta máquina (mexeria no sistema e nos backups reais; a CLI
desses comandos é testada na aceitação do Agente no CI).

## 17. Fase 12c2 (ADR-031)

| Área | O que é testado |
|---|---|
| CLI (`agent_mode.rs`) | `seguranca config` sem opções roda como usuário pelo serviço; com sensibilidade ou exceção exige administrador; `auditoria exportar` como usuário |
| Ponte (Rust) | argumentos fixos de status com resolvidos, decidir (`--fui-eu`/`--ataque`, senha pela entrada), congelar, descongelar, mostrar e mudar a detecção (só a diferença), listar e exportar a auditoria; recusados: identificador com `-` ou fora do hexadecimal, repositório relativo, pasta por caminho, extensões com espaço/`;`/começando com `-`, subpastas com `..`, unidade, `\\` ou `\` no começo, `-` ou `*`, pedido sem mudança, mais de 50 exceções, sensibilidade fora da lista, limite 0 ou acima de 5000, arquivo relativo; lista do que pode subir a administrador (decidir, descongelar, mudar detecção) e do que nunca sobe (ler, congelar, exportar); permissões da janela exatamente `core:default`, `dialog:allow-open`, `dialog:allow-save`; **CLI de verdade**: detecção mostrar/mudar/tirar; congelar recusa a retenção, descongelar sem senha é erro e com senha volta; **ataque simulado com o monitor de verdade** (40 textos viram ruído): status com problema, alerta aberto com evidências, campos do resumo que a tela lê, último backup bom, pasta pausada e repositório congelado; "foi eu" sem senha não muda nada, com senha resolve, descongela e retoma; auditoria com os eventos; exportação sem caminhos (nem o nome da pasta aparece) e segunda exportação no mesmo arquivo recusada sem mexer nele |
| Interface (vitest, `Security.test.tsx`, `securityHelpers.test.ts`) | tudo certo; alerta com motivos, escala, exemplos e backup bom; restaurar abre Restaurar explorando o backup de antes; "foi eu" com confirmação e administrador depois da recusa; "é ataque" só confirma com o nome exato; retomar pasta atacada avisa; retomar desligado com alerta aberto; congelar/descongelar com senha; detecção manda só a diferença e confere subpasta enquanto digita; Painel com aviso legível, contagem sem repetir e os dois atalhos; Atividade lista do mais novo, rótulos, tipo desconhecido com código, filtros; exportar sem caminhos, cancelar não faz nada, com caminhos pede confirmação, arquivo existente explica |
| Acessibilidade (`a11y.test.tsx`, `contrast.test.ts`) | axe-core sem violações em todas as telas do menu e nas janelas "Confirmar o ataque" e "Sensibilidade e exceções" (com um problema plantado para provar que o axe acusa); foco preso na janela e devolvido; contraste AA (4,5:1) de 19 pares de cor nos dois temas |
| Demonstração manual (`PANDA_DEV_DATA_DIR`, pasta de teste, alerta real gerado pelo monitor) | Painel com o aviso e a contagem; Segurança com motivos, escala e 20 exemplos; restaurar a versão de antes abre o backup bom (12:59:34) com a senha; "é ataque" só com o nome completo; retomar avisa e retoma com a senha; congelar e descongelar; detecção alta com `hc`, `kdbx` e `Cofre` (conferido pela CLI); Atividade com 14 eventos; exportação sem caminhos (nenhum caminho no arquivo) e a segunda no mesmo arquivo recusada mesmo com "Sim" no "substituir" do Windows (arquivo idêntico, mesmo hash). Achados corrigidos na hora: aviso "[object Object]" no Painel (formato do resumo mudou na Fase 11 e a tela não acompanhou); alerta contado duas vezes (alerta + congelamento dele); campos do resumo lidos com o nome errado (teste da ponte agora fixa os nomes); "tudo certo" sumia com congelamento manual; lista de exemplos sem limite de altura; rótulo da mudança de detecção; fonte da caixa de subpastas |

Não coberto automaticamente: contraste de cada elemento renderizado (o
jsdom não calcula cores; o teste cobre os pares de cor do tema) e leitor
de tela de verdade (NVDA/Narrador).

## 18. Fase USN + R24, parte A (ADR-032)

| Área | O que é testado |
|---|---|
| NTFS (`panda-fs-windows`, `ntfs/tests.rs`, `watch.rs`) | lista de fluxos de arquivo e pasta; contagem e criação de hard link; data de mudança anda ao trocar permissão e ao gravar fluxo, e **não** anda ao ler conteúdo, fluxos, permissões ou listar a pasta; permissões ida e volta (só explícitas, proteção contra herança, DACL nula pulada, dono mantido quando o Windows recusa, SDDL inválido é erro); o vigia marca o arquivo quando só a permissão muda e quando um fluxo é gravado (chega como o próprio arquivo) |
| Formato (`format.rs`) | manifest v4 completo passa; campos v4, tabela de permissões, data de mudança e `metadataUnreadable` recusados no v2/v3; preservação da versão; índice fora da tabela; SDDL vazio, com quebra de linha, não ASCII ou grande demais (ACE condicional com espaços aceita); fluxos repetidos sem maiúsculas, nome perigoso, pedaços que não fecham, mais de 256; pasta com fluxo sim, com hard link não; hard link com alvo depois, com outro conteúdo, inexistente ou para si mesmo |
| Motor (`tests/ntfs.rs`) | backup guarda fluxo de arquivo e de pasta, hard link (segundo nome aponta para o primeiro), permissões em tabela sem repetição e a explícita do arquivo; restauração padrão devolve fluxos conferidos e o hard link (2 nomes, mesmo arquivo), datas certas depois dos fluxos e **não** aplica permissões; com o pedido aplica em todos menos o hard link; só o segundo nome restaurado vira arquivo comum completo; verificação completa OK e nada órfão para a coleta de lixo; objeto de fluxo estragado acusado pela verificação (com o nome do fluxo) e restauração recusada sem criar o destino. Incremental: sem mudança nada é gravado; só a permissão mudou → snapshot novo sem reler conteúdo (0 bytes lidos) com a permissão nova (a mesma no hard link); fluxo novo entra com o conteúdo reaproveitado. Fluxo com nome que o formato recusa: conteúdo copiado, item em `metadataUnreadable`, restauração o lista à parte |
| Linha do tempo (`history.rs`) | v3 → v4 com o mesmo conteúdo e datas: nenhuma mudança; só a data de mudança andou: nenhuma; permissão ou fluxo mudados: "metadados"; item com `metadataUnreadable` continua presente |
| Compatibilidade (`restore.rs`, `fixtures/repo-v3-fase12`) | repositório cifrado gravado pelo binário da Fase 12c2 de uma pasta com fluxo, hard link e permissão explícita: verifica OK e restaura só o conteúdo (sem fluxo, dois arquivos comuns), com e sem o pedido de permissões |
| Ponte e interface | `--permissoes` só quando pedido; caixa desmarcada por padrão, texto do risco ao marcar; resultado com fluxos e o aviso de permissões não aplicadas |
| Rollback (manual, binário `bfaff1e`, REPOSITORY_FORMAT.md §10.11) | snapshot v4 `DEGRADADO`, restauração recusada, coleta de lixo recusada, nada alterado (hash de todos os arquivos); backup antigo no repositório v4 grava v3 que o binário novo lê e verifica |

## 19. Fase USN + R24, parte B (ADR-033)

| Área | O que é testado |
|---|---|
| Journal (`panda-fs-windows`, `usn.rs`) | registros V2 e V3 lidos de um bloco; tamanho impossível, versão desconhecida e sobra curta recusados (nunca leitura parcial calada); na máquina de teste (sem administrador): arquivo novo aparece com o ID dele e o da pasta; limite de registros; posição já descartada pelo Windows → `RecordsLost` |
| Pastas a relistar (`panda-engine`, `journal.rs`) | registro de arquivo da árvore marca o item (todos os nomes do hard link) e a pasta dele; registros de fora são ignorados; pasta criada depois leva ao ancestral da árvore pela cadeia dos registros; ciclo nos registros não trava; aviso do vigia relista só a pasta-mãe |
| Motor (`tests/journal.rs`) | com o monitor "parado": edição com mesmo tamanho e mesma data, pasta nova com subpasta, arquivo apagado e pasta renomeada → ciclo pelo journal lista no máximo 8 de 38 pastas, chega ao mesmo snapshot que a conferência completa (que, com ele como base, não acha nada) e a restauração devolve a pasta; sem mudanças, nenhuma pasta listada; verificação completa OK. Na dúvida, tudo: journal recriado, posição à frente, registros descartados, snapshot sem IDs, registros demais (a posição nova continua valendo), sem snapshot-base. Item não copiado no snapshot anterior: a pasta dele é relistada e ele entra |
| Catálogo (`tests.rs`) | posição gravada com o ciclo e válida com o snapshot-base certo; ciclo sem snapshot novo mantém a base; volume sem journal sem posição; apagada com a pasta; migração v13 → v14 com cópia prévia, cadastro e base intactos |
| Monitor (`tests/journal.rs`) | monitor parado, mudanças (inclusive uma só visível no journal), monitor religado → primeiro ciclo pelo journal relista no máximo 5 de mais de 40 pastas e a restauração devolve a pasta; `monitor_journal` com a base nova; a conferência completa periódica continua (motivo "periódica") |
| Serviço (CI, `scripts/agente-teste/aceitacao.ps1`) | o monitor dentro do serviço (conta virtual, sem administrador) faz o ciclo seguinte ao primeiro pelo journal (`monitor status --json`, campo `journal.lastByJournal`) |
| Medição (manual, release, §12 de WINDOWS_MONITORING.md) | ciclo com o journal × conferência completa com 5 000 e 50 000 arquivos e 10 / 1 000 mudados |

## 20. Fase 13a — robustez (ADR-034)

| Área | O que é testado |
|---|---|
| Fuzzing estável (`crates/panda-fuzz`, toda suíte) | 9 alvos com entradas vindas de fora: registros do repositório (objeto, commit, manifest, nos formatos 2 e 3, a partir de arquivos reais de uma fixture), cabeçalho, envelopes claro e cifrado, descompressão, quadros do pipe do serviço, linhas de controle do filho, respostas do S3 e reservas, chaves/endereços/SID, registros do USN. Sementes + regressões guardadas + 2 000 mutações determinísticas por alvo (`PANDA_FUZZ_ITERS`, `PANDA_FUZZ_SEED`). Propriedades: nada entra em pânico; objeto alterado nunca aceito com outro conteúdo; formato 3, idem para commit e manifest; descompressão nunca passa do limite; nome do S3 nunca vazio nem com `/`; linha de controle só com a marca. As sementes do repositório são aceitas (a propriedade não é vazia) |
| Fuzzing guiado por cobertura (`fuzz/`, job de robustez) | os mesmos 9 alvos no cargo-fuzz com AddressSanitizer (`scripts/robustez/fuzz.ps1`, 300 s por alvo na CI); entrada que derruba um alvo sai no log em base64 e vira regressão |
| Quedas sorteadas (`apps/panda-cli/tests/quedas.rs`, toda suíte) | o executável real da CLI encerrado com `TerminateProcess` num instante sorteado de um backup, de uma coleta de lixo (snapshot esquecido fora da janela) ou de uma restauração; depois de cada queda: verificação completa, nenhum snapshot pela metade, todo concluído restaura a pasta exata do momento dele, restauração interrompida nunca publica o destino, próximo backup funciona; formatos 2 e 3; 6 rodadas por formato (60 no job; `PANDA_QUEDAS`, `PANDA_QUEDAS_SEED`) |
| Estresse (`apps/panda-cli/tests/estresse.rs`, job de robustez, release) | 100 000 arquivos (completo, sem mudança, 1 000 mudanças, verificação, restauração igual); arquivo de 5 GiB esparso com marcas em volta de 2³² (restaurado igual byte a byte); 300 snapshots (listar, verificar, coleta simulada, restaurar o mais antigo); monitor + backups + coleta + verificação ao mesmo tempo (cada comando termina bem ou recusa por ocupado; no fim, verificação completa e toda versão concluída restaura). Linhas `MEDIDA` com tempo e pico de memória; teto conferido: 2 GiB por processo |
| Disco cheio (`scripts/robustez/disco-cheio.ps1`, só CI) | repositório num disco virtual de 96 MB com 160 MB de origem: o backup falha (nunca "concluído"), verificação completa passa, nada pela metade; com menos dados o backup volta (com coleta se preciso) e restaura igual; restauração para o disco cheio falha sem publicar o destino |
| Queda de energia real (`scripts/robustez/queda-de-energia-vm.ps1`, manual) | VM Hyper-V desligada "na tomada" em instantes sorteados durante backups contínuos; depois de religar, verificação completa e cada snapshot concluído igual a um estado gravado (com flush) antes de um backup. **Executado** em 2026-12-11/12: 75 quedas, nenhuma falha (§28) |
| Memória (`panda-fs-windows`, `process.rs`) | pico de memória do próprio processo conhecido e crescendo com 64 MiB alocados |

**Resultados nesta máquina** (2026-12-10; Windows 10, MSVC):

- Fuzzing estável em release, 1 000 000 de mutações por alvo com três
  sementes (20261210, 777, 99991): nenhum defeito depois da correção
  abaixo.
- cargo-fuzz, 45 s por alvo: 12,8 milhões de execuções no total
  (agent_control 1 305 384; agent_frame 479 522; codec 1 538 550;
  envelope 1 726 717; repo_header 2 680 644; repo_record 1 340 708;
  s3_listing 513 322; text_inputs 913 996; usn_records 2 323 695),
  nenhuma queda nem vazamento acusado.
- **Defeito achado** (rodada de 300 000 mutações, semente 20261210):
  data HTTP anterior a 1601 numa resposta do S3 derrubava o processo.
  Corrigido; teste unitário e regressão `s3_listing/data-http-ano-1026.bin`.
- Quedas sorteadas (debug, 12 rodadas por formato, semente
  1796907523150955101): 12 das 24 rodadas caíram no meio da operação
  (backups e uma restauração); tudo conferido.
- Estresse em escala pequena (release; 3 000 arquivos, 25 snapshots,
  25 s ao mesmo tempo): backup completo de 3 000 arquivos pequenos
  19,6–21,0 s (pico 36–43 MiB), sem mudanças 1,4 s, 1 000 mudanças
  7,7–8,1 s, restauração 19,1–21,6 s; 25 backups pequenos 2,3–2,6 s;
  ao mesmo tempo: 17 backups, 18 coletas simuladas, 17 verificações, 16
  listagens, nenhuma recusa por ocupado, 33 versões restauradas. O tempo
  por arquivo pequeno (~6,5 ms) fica registrado para a medição de
  desempenho; a causa não foi investigada nesta fase.

**Resultados na CI** (job de robustez, runner `windows-latest`, release,
execução 48560148418, 2026-12-10; tudo verde):

- cargo-fuzz com AddressSanitizer, 300 s por alvo, 9 alvos: nenhuma
  queda nem erro de memória.
- Fuzzing estável, 2 000 000 de mutações por alvo: nenhum defeito.
- Quedas sorteadas, 60 rodadas por formato: 32 (formato 2) e 29
  (formato 3) caíram no meio da operação; tudo conferido.
- Disco cheio: o backup falha por falta de espaço (`os error 112`),
  verificação passa, nada pela metade; com menos dados volta sem coleta e
  restaura igual; restauração para o disco cheio falha sem publicar.
- Estresse (tempos e picos de memória por processo):

| Caso | Tempo | Pico de memória |
|---|---|---|
| Arquivo de 5 GiB: backup / verificação / restauração | 22,7 s / 10,2 s / 38,1 s | 35 / 27 / 27 MiB |
| 100 000 arquivos pequenos: backup completo | 1 270 s | 401 MiB |
| 100 000 arquivos: backup sem mudanças | 52,5 s | 430 MiB |
| 100 000 arquivos: backup com 1 000 mudanças | 72,0 s | 430 MiB |
| 100 000 arquivos: verificação completa / restauração | 38,8 s / 759 s | 233 / 228 MiB |
| 300 backups pequenos | 90,2 s | — |
| 300 snapshots: listar / verificar / coleta simulada / restaurar o mais antigo | 0,3 / 0,8 / 0,6 / 0,5 s | 20–21 MiB |
| 120 s ao mesmo tempo (monitor ligado) | 41 backups, 41 coletas, 40 verificações, 40 listagens, nenhuma recusa | — |

O teto de 2 GiB por processo foi respeitado com folga (máximo 430 MiB).
O custo por arquivo pequeno (~12,7 ms no backup e ~7,6 ms na restauração
no runner) é o gargalo medido: arquivos grandes andam a ~230 MB/s. Fica
registrado como R124; nenhuma meta de tempo foi definida.

## 21. Fase 13b — instalador, atualização e desinstalação (ADR-035)

| Área | O que é testado |
|---|---|
| Configuração (`apps/desktop/src-tauri/tests/instalador.rs`) | uma versão só (workspace, `tauri.conf.json`, `package.json`); instalador por máquina, só NSIS, versão anterior recusada, WebView2 pelo instalador pequeno, CLI e bandeja junto com os nomes que o app e o serviço procuram; configuração normal sem empacotar; arquivo de idioma com as 28 chaves do modelo, sem marcador por trocar e dizendo que dados nunca são apagados; ganchos com os quatro pontos, a variável da atualização e nenhum comando que apague arquivos; BOM certo em cada arquivo |
| Atualização do serviço (`panda-agent`, `install.rs`) | comparação de versões como SemVer (pré-lançamento, números, formatos inválidos); troca guardando a anterior e desfazendo; anterior ainda aberta (bandeja) vira outro nome; troca num lugar vazio desfeita; só as nossas sobras são reconhecidas |
| Instalador de verdade (job "Instalador" da CI, `scripts/instalador/teste-instalacao.ps1`) | gera dois instaladores (versão atual e uma acima) assinados com um certificado de teste do runner; instala em silêncio: arquivos, versão no Windows igual à da CLI, serviço rodando na conta própria com a mesma versão, atalho, usuários comuns sem gravar na pasta, todos os executáveis assinados; catálogo, repositório cifrado, backup e entrega ao serviço; desinstalar com a entrega é recusado sem remover nada; atualização no modo passivo: CLI, registro e serviço na versão nova, serviço rodando, sem sobras, entrega e snapshots mantidos, backup pelo serviço e verificação completa; o desinstalador da atualização com interface (variável da atualização) mantém serviço e entrega; versão anterior por cima é recusada e nada muda; devolver e desinstalar: serviço, programa, registro e atalho removidos, catálogo, chaves, dados do serviço e repositório mantidos e íntegros; reinstalar com `/SEMSERVICO`: sem serviço, os 3 snapshots voltam ao catálogo e o último restaura igual; desinstalação final |
| Geração local (`scripts/instalador/gerar.ps1`) | o instalador gera nesta máquina sem instalar nada (2026-12-10: `PANDA BACKUP_0.13.0_x64-setup.exe`); makensis só com o aviso conhecido 6040 |

## 22. Fase 13c — matriz de testes da versão candidata

Onde roda cada categoria do plano (§2–§9). **Suíte** = `cargo test
--workspace` + `pnpm test` no job "Windows" da CI (cada push e pedido);
**Agente** = job "Agente" da CI; **Instalador** = job "Instalador" da
CI; **Robustez** = `robustez.yml` (diário às 05:00 UTC e sob pedido);
**Manual** = `docs/ROTEIRO_TESTE_MANUAL.md`.

| Categoria | Onde | Detalhe |
|---|---|---|
| §2 Conteúdo (vazios, grandes, esparsos, Unicode, nomes longos, em uso) | Suíte; Robustez (estresse) | §10 "Backup de pasta", "Manifest v2"; 5 GiB esparso e 100 000 arquivos em §20 |
| §3 Eventos (rename, rajadas, journal recriado, volume removido) | Suíte; Agente | §10 monitor, §18–§19 (USN); serviço no §11–§13 |
| §4 Integridade (bit, truncar, remover, manifest, catálogo, commit, GC) | Suíte; Robustez (fuzzing) | §10 "Repositório: falhas/corrupção", "Engine"; §20 fuzzing |
| §5 Criptografia (senha/chave erradas, alteração, re-envelope, logs) | Suíte; Robustez (fuzzing do envelope) | §10 criptografia e "Logs"; ensaio (abaixo) confere senha errada, chave de recuperação e senha nova |
| §6 Restauração (pasta limpa, hashes, metadados) | Suíte; Robustez; Instalador | §10 restauração; §20 quedas; ensaio de restauração (abaixo) |
| §7 Quedas em cada etapa | Suíte (pontos do protocolo, quedas sorteadas); Robustez (60 rodadas, disco cheio); **Manual** (energia, R122) | §10 "Quedas reais", §20 |
| §8 Desempenho | Robustez (linhas `MEDIDA`) | §20; números só os medidos (R124 aberto) |
| §9 Dependências auditadas | CI (`cargo-deny`, `pnpm audit --prod`) | licenças, vulnerabilidades e origens |
| §9 Logs sem segredos | Suíte | §10 "Logs", "CLI (ponta a ponta)" |
| §9 Formato e migrações documentados | Suíte (checksums congelados, fixtures de fases antigas) | DATABASE.md §8.4, REPOSITORY_FORMAT.md, `docs/MIGRACAO_E_ROLLBACK.md` |
| §9 Instalador/atualizador | Instalador; **Manual** (interface, R130; executado numa VM em §30) | §21; rollback para a versão anterior (passo 7 do teste) |
| §9 Restore drill | Instalador (ensaio); **Manual** (AWS, Fase 11b) | abaixo; `docs/usuario/perdi-o-computador.md` |
| Serviço do Windows | Agente | §11–§13 |
| Interface | Suíte (frontend) | §10 "Interface", §14–§17 |

**Ensaio de restauração** (`scripts/ensaio/ensaio-restauracao.ps1`, job
"Instalador", só na CI porque apaga o catálogo e as chaves do usuário
do Windows): instala, cria repositório cifrado, dois backups (o segundo
com arquivo novo e um apagado) e anota a chave de recuperação mostrada
na criação; desinstala, **apaga** `%LOCALAPPDATA%\PandaBackup` e a pasta
de origem e muda o repositório de caminho (disco externo noutro
computador); instala do zero, `catalog sync` só com a chave de
recuperação, senha errada recusada, verificação completa, restaura os
dois snapshots e confere que cada um é exatamente a pasta do seu
momento; define senha nova com a chave (`repo senha redefinir`): a nova
abre, a antiga não, a chave continua abrindo. Linha `MEDIDA` com o tempo
da recuperação completa.

**Rollback** (passo 7 de `teste-instalacao.ps1`): depois de desinstalar
a versão nova, instala a **anterior** sem o serviço; ela abre o catálogo
(`catalog verify`), sincroniza e restaura igual.

**O que fica manual antes da 1.0** (roteiro): instalador com interface
(R130), rollback com migração de catálogo (sem versão anterior publicada
até a 1.0), S3 imutável na AWS (R89,
Fase 11b), assinatura com certificado real (R125).

**Testes novos da revisão de segurança e das correções (13c):**

| Área | O que é testado |
|---|---|
| Permissões de árvore (`panda-fs-windows`, `tree_acl.rs`) | entradas herdadas calculadas como o Windows (pasta e arquivo, OI/CI, recusa de SDDL que não sabe calcular); árvore com topo protegido e filhos herdados; junção no topo recusada sem tocar o destino; junção num ancestral recusada; junção e hard link dentro da árvore nunca seguidos (destinos intactos, listados no relatório, o próprio link protegido); arquivo sozinho; donos aceitos para pasta do sistema |
| Pipe (`pipe.rs`) | cliente calado: o servidor desiste no prazo; cliente que não lê: a espera da leitura termina no limite; sessão do cliente identificada |
| Serviço (`panda-agent`) | `--canal`, `--canal-pid`, `--canal-usuario` recusados nos pedidos; processo comum nunca é "filho do serviço" |
| Restauração (`panda-restore`) | `CON`, `nul.txt`, `COM1`, `aux`, `fim.` e `fim ` restaurados como arquivos com o conteúdo certo |
| Janela | conferência completa de cópia SFTP e S3 pede a pasta (cancelar não roda nada; a pasta vai no pedido); restaurar de cópia SFTP e S3 pede onde baixar; ponte manda `--baixar-em` na conferência completa e recusa pasta relativa |
| Instalador e serviço de verdade (CI, jobs Agente e Instalador) | entrega, devolução e instalação do serviço passam pela troca de permissões nova |

**Resultado na CI** (2026-12-10, run 48614821937, `windows-latest`): os
quatro jobs verdes. Ensaio de restauração: todas as conferências;
`MEDIDA recuperação completa (instalar, sincronizar, verificar, restaurar
2 snapshots): 3.1 s` (61 arquivos pequenos; não é medida de desempenho
geral, ver R124). Rollback para a versão anterior: todas as conferências.

## 23. Fase 13d — abrir repositório existente e recuperar de servidor (ADR-037)

| Teste | O que confere |
|---|---|
| `crypto.rs::an_existing_repository_opens_on_a_new_computer` | catálogo vazio: senha errada não registra nada; pela senha registra, mostra 1 versão e o aviso de criptografia experimental, sem lembrar a chave; noutro catálogo, pela chave de recuperação com `--lembrar`, depois abre sem pedir nada; a chave não aparece na saída |
| `destinos_sftp.rs::a_new_computer_recovers_from_the_server_copy_alone` | servidor SFTP real: sem impressão digital (com entrada padrão), impressão errada e senha do servidor errada não baixam nada; certo baixa 1 snapshot completo, de novo retoma sem baixar; `repo abrir` + restauração igual ao original; download dentro de repositório registrado recusado |
| `destinos_s3.rs::a_new_computer_recovers_from_the_bucket_copy_alone` | S3 real: segredo errado não baixa nada nem aparece; certo baixa, abre e restaura igual |
| `destinos_s3.rs::recovering_an_unencrypted_copy_is_refused` | bucket com o cabeçalho de um repositório sem criptografia: `destination.copy_unencrypted`, nada baixado |
| `bridge::tests::requests_become_fixed_arguments` (repoOpen) e `recovering_a_server_copy_becomes_fixed_arguments` | argumentos fixos, segredo só pela entrada padrão, pasta relativa, impressão fora do formato, endereço que vira opção, bucket sem https e data fora do formato recusados; nunca como administrador |
| `App.test.tsx` (Meus backups) | aviso na tela de boas-vindas e nas janelas de criar e abrir; abrir pela senha e pela chave (espaços ignorados); senha errada aparece sem fechar; S3: data inválida bloqueia, cópia incompleta não abre, senha errada não baixa de novo; SFTP com impressão digital e chave de recuperação |
| Ensaio de restauração (job Instalador) | passo 3 pelo `repo abrir` do guia; passo 5: catálogo e repositório apagados, só a cópia no servidor SFTP: senha do servidor errada não baixa, certa baixa 2 snapshots, abre com a chave, restaura os dois iguais; linha `MEDIDA` |

**Não coberto por teste automático:** a janela contra a CLI real com
servidor (a ponte é testada com a CLI real em outras operações; esta
usa os mesmos caminhos) e o S3 imutável real na recuperação (R89).

**Resultado na CI** (2026-12-10, run 48630108725, `windows-latest`): os
quatro jobs verdes; testes SFTP e S3 reais da recuperação passaram.
Ensaio: `MEDIDA recuperação completa ... 2.8 s` e `MEDIDA recuperação só
do servidor SFTP (baixar, abrir, restaurar 2 snapshots): 1.7 s` (61
arquivos pequenos, servidor local; não é medida de desempenho geral).

## 24. Fase 13e — desempenho com muitos arquivos pequenos (ADR-038)

| Teste | O que confere |
|---|---|
| `panda-fs-windows` `perf` (unitários) | nomes de etapa únicos; desligado por padrão não soma nada |
| `apps/panda-cli/tests/perfil.rs` | a linha `{"perfil": ...}` só sai com `PANDA_PERFIL=1`; só nome da etapa, contagem e tempo (nenhum nome de pasta, arquivo ou conteúdo); contagens certas no backup e na restauração; restauração igual |
| `panda-repository` `object_that_does_not_read_back_is_never_published` | releitura corrompida (`FaultAction::CorruptReadBack`) no 2º objeto: erro `repo.verify_after_write_failed`, só o 1º objeto publicado, `tmp\` vazio, snapshot não concluído, verificação completa limpa |
| Suítes existentes (repositório, restauração, motor, CLI, quedas) | a ordem nova (releitura antes do rename) passa em todos os pontos de falha e quedas |
| Estresse (job de robustez) | além do tempo total, uma linha `MEDIDA <comando> / <etapa>` por etapa |

**Medição nesta máquina** (2026-12-10; Windows 10, SSD NVMe, release,
antivírus do Windows ligado; roteiro no scratchpad com 3 000 arquivos de
10 B a 2 KiB, a mesma distribuição do estresse):

| | Antes | Depois |
|---|---|---|
| Backup completo, formato 2 | 36,0 s (12,0 ms/arquivo) | 8,4–9,8 s (2,8–3,3 ms/arquivo) |
| Backup completo, formato 3 | — | 10,6–11,8 s (3,5–3,9 ms/arquivo) |
| Restauração completa, formato 2 | 22,8 s (7,6 ms/arquivo) | 7,4 s (2,45 ms/arquivo) |
| Restauração completa, formato 3 | — | 7,3 s (2,44 ms/arquivo) |

Por etapa, antes: abrir a origem 4,9 ms, reler o objeto publicado 4,2 ms,
flush 1,5 ms (backup); reler o arquivo restaurado 5,3 ms, flush 1,5 ms
(restauração). Depois: reler 0,02 ms (objeto) e 0,16–0,2 ms (arquivo
restaurado); abrir a origem 0,05 ms. Sobram flush (~1,8–2,1 ms) e rename
com write-through (~0,6 ms) de cada objeto, e o flush de cada arquivo
restaurado (~1,5 ms).

Experimentos isolados (executável Rust mínimo, 500 arquivos):
reabrir logo depois de gravar, temporário → flush → rename → reabrir,
0,24 ms com texto e 3,4 ms com bytes de aparência aleatória; flush de
2 000 arquivos pequenos com 1/2/4/8 em paralelo: 1,78/1,39/1,33/1,12 ms
por arquivo.

Com 20 000 arquivos acabados de criar (formato 3): backup 8,7 ms por
arquivo, dos quais 5,3 ms para **abrir a origem**: o antivírus examina
cada arquivo novo na primeira leitura. Com a origem já examinada antes
(rodadas seguintes), essa etapa custou 0,05 ms. A restauração ficou em
2,5 ms por arquivo; `snapshot create` sem mudanças, 0,55 ms por arquivo
(relê tudo e reaproveita os objetos).

**Resultados na CI** (job de robustez, runner `windows-latest`, release,
execução 48657801425, 2026-12-10; tudo verde: estresse, quedas
sorteadas, fuzzing estável e guiado, disco cheio):

| Caso | Antes (13a, 48560148418) | Depois |
|---|---|---|
| 100 000 arquivos: backup completo | 1 270 s (12,7 ms/arquivo) | 855 s (8,6 ms/arquivo), pico 402 MiB |
| 100 000 arquivos: `snapshot create` sem mudanças | 52,5 s | 29,1 s, pico 430 MiB |
| 100 000 arquivos: 1 000 mudanças | 72,0 s | 42,5 s |
| 100 000 arquivos: verificação completa | 38,8 s | 23,4 s |
| 100 000 arquivos: restauração | 759 s (7,6 ms/arquivo) | 499 s (5,0 ms/arquivo), pico 227 MiB |
| Arquivo de 5 GiB: backup / verificação / restauração | 22,7 / 10,2 / 38,1 s | 12,3 / 5,5 / 41,6 s |
| 300 backups pequenos | 90,2 s | 51,9 s |

Por etapa no backup completo de 100 000 arquivos: flush 466 s (4,7 ms
por objeto), rename com write-through 335 s (3,3 ms), releitura 0,8 s,
abrir a origem 2,3 s. Na restauração: flush 420 s (4,2 ms por arquivo),
releitura 18 s. No runner, o disco torna o flush e o rename bem mais
caros que nesta máquina (1,8–2,1 e 0,6 ms): o ganho lá foi de ~1,5 vez,
contra 3–4 vezes aqui. O que sobra é o custo de durabilidade por objeto
(R39). Os tempos entre execuções do runner variam; a comparação é
indicativa, não uma meta.

**Versão candidata `1.0.0-rc.1`** (2026-12-10): teste de versão única
(`apps/desktop/src-tauri/tests/instalador.rs`) passa; instalador gerado
nesta máquina com `scripts/instalador/gerar.ps1` (não instalado):
`PANDA BACKUP_1.0.0-rc.1_x64-setup.exe`, 8,3 MiB, SHA-256
`9a9551fe2b467b1db0057d3178f2fbea5a188536cf6bc4afba7bdf301f1e0edd`
(build local, sem assinatura; o da CI tem outro hash). O NSIS aceitou a
versão com sufixo `-rc.1`. CI no commit da versão candidata (execução
48658933972): os 4 jobs verdes; instalar `1.0.0-rc.1`, atualizar para
`1.0.1`, voltar à anterior e desinstalar passaram; ensaio de restauração
2,9 s (disco) e 1,9 s (só a cópia SFTP).

## 25. Fase 14a — prova de conceito dos pacotes (ADR-039)

Ferramenta fora do aplicativo (`tools/pack-poc`), sem nenhum arquivo do
usuário: pedaços de 10 B a ~2 KiB (a distribuição do estresse) com
conteúdo de aparência aleatória (como objetos cifrados), gravados com a
mesma sequência do repositório (temporário → flush → releitura pelo
mesmo handle → rename sem substituir com write-through). Cifrar não
entra (~0,015 ms por pedaço, igual nos dois jeitos). Na CI, job
`pacotes` do workflow de robustez, só sob demanda
(`gh workflow run robustez.yml -f so_pacotes=true`), medindo nos dois
discos do runner: `RUNNER_TEMP` (D:) e `%TEMP%` (C:, onde o teste de
estresse do produto grava).

| Cenário (ms por pedaço ou arquivo) | Esta máquina, 20 000 | CI D:, 100 000 (2 rodadas) | CI C:, 100 000 |
|---|---|---|---|
| `objetos-1`: um arquivo por pedaço (como hoje) | 2,529 | 0,934 / 0,559 | 10,159 / 10,089 |
| `objetos-4`: idem, 4 ao mesmo tempo | 2,969 | 5,444 / 2,063 | 11,581 |
| `pacotes-4`: pacotes de 4 MiB | 0,010 | 0,005 / 0,006 | — |
| `pacotes-16`: pacotes de 16 MiB | 0,009 | 0,003 / 0,006 | 0,012 |
| `restauracao-1`: arquivo do usuário com flush | 4,938 | 0,517 / 0,309 | 5,861 |
| `restauracao-2` | 4,453 | 1,054 / 1,423 | — |
| `restauracao-4` | 3,521 | 4,821 / 1,825 | 7,020 |
| `restauracao-8` | 3,401 | 5,419 / 2,431 | — |
| `ler`: um arquivo por pedaço × pacotes | 0,106 × 0,004 | 0,042 × 0,002 / 0,025 × 0,001 | — |

Execuções: esta máquina 2026-12-10 (SSD NVMe, antivírus ligado); CI
48681103713 e 48686452129 (runner `windows-latest`).

Leitura dos resultados:

- **Pacotes** baixam a gravação de cada pedaço pequeno em 250–850
  vezes, em todos os discos (2,5 → 0,009 ms aqui; 10,1 → 0,012 ms no C:
  da CI).
- **O disco manda**: no C: do runner, um arquivo por pedaço custa
  ~10 ms, o mesmo que o estresse do produto mediu (flush 4,7 + rename
  3,3 ms, TESTING §24); no D:, 0,6–0,9 ms.
- **Gravar em paralelo piora** em 11 das 14 comparações (só a restauração
  nesta máquina ganhou, até ~30%). Fica descartado (ADR-038, decisão 4).
- **A restauração não muda com pacotes**: o custo é o flush de cada
  arquivo do usuário restaurado (5,9 ms no C: da CI, 4,9 ms aqui).

## 26. Fase 14b — formato 4 com pacotes (ADR-040)

Testes novos (todos rodam na CI comum, salvo indicação):

- `panda-repository` `tests_pack.rs` (12): backup e leitura pelos
  pacotes; conteúdo igual reaproveitado sem pacote novo; queda em
  **cada** ponto de `FaultPoint::ALL_PACKED` (14) nunca deixa snapshot
  falso; pacote que não relê igual nunca é publicado; pedaços indexados
  antes de uma queda reaproveitados no backup seguinte; pacote alterado
  acusado pela verificação completa e pela conferência do arquivo
  (monitor); índice perdido nunca faz a coleta apagar dados em uso e é
  refeito; índice corrompido bloqueia a coleta até `repo indice
  --refazer`; coleta remove só pacotes sem uso e mantém os snapshots
  restantes inteiros; queda em cada ponto da coleta (`GC_PACKED`);
  regras do cabeçalho do formato 4; índice de outro repositório recusado.
- `pack.rs` (unitários): ida e volta e regras do índice do pacote e do
  repositório; quantidades declaradas nunca alocam além da entrada;
  rodapés e layouts inválidos recusados.
- `panda-engine` `crash.rs`: o formato 4 entra na queda **de processo de
  verdade** em todos os pontos.
- `panda-cli` `quedas.rs`: `quedas_sorteadas_no_formato_4_pacotes`;
  `pacotes.rs`: criar pela opção escondida, backup, restauração igual à
  origem, índice apagado acusado e refeito, verificação completa com a
  linha "Pacotes", destino recusado (`destination.format_not_supported`).
- `panda-monitor`: caminhos de `packs\` e `index\` vigiados como os de
  `objects\`.
- `panda-fuzz`: alvo novo `repo_pack` (pacote e índice, sem e com chave:
  o que é aceito tem de ser idêntico ao original); repositório de
  exemplo dos fuzzers também no formato 4. Robustez: cargo-fuzz com
  AddressSanitizer inclui o alvo.
- Volta para a 1.0.0-rc.1 (manual, executável da rc.1 contra um
  repositório formato 4 criado pela versão nova): recusa sem alterar
  nada, com `repo.invalid_record` ("unknown field `packing`"); a versão
  nova abre e verifica depois. Registrado em NOTAS_DA_VERSAO.

### 26.1 Medição no produto (robustez, `estresse_formatos`)

100 000 arquivos pequenos, mesmo teste (`muitos_arquivos`, release),
runner `windows-latest`, repositório no disco C: (%TEMP%), formatos 3 e 4
lado a lado no mesmo run (Robustez 48789916242, 2026-12-11):

| Etapa | Formato 3 | Formato 4 | |
|---|---|---|---|
| backup completo | 1510,2 s, 337 MiB | **26,3 s**, 380 MiB | 57× mais rápido |
| backup sem mudanças | 56,0 s, 367 MiB | 27,5 s, 376 MiB | 2× |
| backup com 1000 mudanças | 75,9 s, 367 MiB | 34,9 s, 377 MiB | 2,2× |
| verificação completa | 45,6 s, 201 MiB | 16,1 s, 210 MiB | 2,8× |
| restauração completa | 879,4 s, 196 MiB | 709,6 s, 205 MiB | 1,2× |

Leitura:

- O ganho estimado na 14a se confirma no produto: o backup inicial de
  muitos arquivos pequenos deixa de ser dominado por um flush e um
  rename por pedaço.
- **Memória**: +43 MiB no pico do backup com 100 000 pedaços (índice em
  memória e pacote em montagem), dentro do teto do teste (2 GiB).
- **Restauração** quase não muda (o custo é o flush de cada arquivo
  restaurado, TESTING §25); continua o ponto lento com muitos arquivos
  pequenos (R124).
- Execuções da CI da 14b: CI 48789911751 (4 jobs verdes) e Robustez
  48789916242 (todos os jobs verdes).

## 27. Fase 14c — formato 4 completo e padrão (ADR-041)

Testes novos ou estendidos:

- `panda-repository` `tests_pack.rs`: reempacotamento mantém os snapshots
  inteiros, libera a parte sem uso e não se repete na coleta seguinte
  (cada pacote que fica tem menos de 1/4 sem uso); pacotes pequenos
  juntados só quando somam o limite; **falha em cada passo** do
  reempacotamento (pontos do pacote, do índice e da coleta, mais releitura
  corrompida) nunca perde dado em uso, e a coleta seguinte termina com
  verificação completa e auditoria de nonces limpas; pacote adulterado não
  é tocado pelo reempacotamento. `pack.rs`: índice compacto acha a cópia
  mais nova de cada pedaço (prefixo igual, pedaços repetidos, mapa recente
  e lista ordenada juntos).
- `panda-engine` `destinations.rs`, `destinations_sftp.rs`,
  `destinations_s3.rs`: cópia do formato 4 segue um reempacotamento (envio
  leva pacote e índice novos, os antigos ficam), conferência completa da
  cópia passa, restauração da cópia = do original, e o snapshot esquecido
  no repositório ainda restaura da cópia; S3 imutável: pacotes e índices
  travados e com a trava estendida.
- `panda-restore` `restore.rs`: repositório de exemplo **`repo-v4-fase14c`**
  (nunca alterar) verifica, passa na auditoria de nonces e restaura os dois
  snapshots (fluxo alternativo, Unicode, 300 000 bytes por BLAKE3).
- `panda-cli`: `repo init` sem opção cria o formato 4 (testes de
  criptografia, agenda e destinos passam a usá-lo); `pacotes.rs` envia e
  confere uma cópia em pasta; quedas sorteadas e estresse fixam
  `--formato 3` quando medem o formato 3.
- Aplicativo: ponte `repoIndexRebuild` (argumentos e lista de elevação) e
  tela "Refazer o índice" quando a limpeza é bloqueada pelo índice.

### 27.1 Memória do índice (esta máquina, release)

`cargo test --release -p panda-repository memoria_do_indice -- --ignored
--nocapture` (`PANDA_INDICE_PEDACOS` = quantos), 2026-12-11:

| Pedaços | Antes (tabela hash, 14b) | Depois (lista compacta, 14c) | Montagem | Busca |
|---|---|---|---|---|
| 1 000 000 | 168 MiB (176 B/pedaço) | **62 MiB (65 B/pedaço)** | 0,11 s | ~0,15 µs |
| 5 000 000 | — | 314 MiB (66 B/pedaço) | 0,59 s | ~0,6 µs |

### 27.2 CI da Fase 14c (2026-12-11)

- CI 48823078238 (commit `deebf6c`): **verde** nos 4 jobs (Windows Rust +
  frontend + build, com SFTP e S3 reais; cargo-deny; agente/serviço;
  instalador gerar/instalar/atualizar/desinstalar/ensaio).
- Robustez 48823103420: **verde** (disco cheio, fuzzing com ASan, estresse
  com quedas sorteadas, muitos arquivos nos formatos 3 e 4).

100 000 arquivos pequenos no runner (mesma máquina virtual, discos lentos;
variação entre rodadas de ±20%):

| Medida | Formato 3 | Formato 4 (14c) |
|---|---|---|
| backup completo | 1221,7 s, 336 MiB | **31,6 s**, 376 MiB |
| backup sem mudanças | 37,9 s | 34,7 s |
| verificação completa | 32,9 s | 17,5 s |
| restauração completa | 756,8 s | 615,1 s |

O índice compacto não mudou o tempo do formato 4 em relação à 14b (26,3 s
no backup completo, dentro da variação).

## 28. Queda de energia de verdade em VM (R122) e runtime do Visual C++ (R142)

Executado nesta máquina de desenvolvimento em 2026-12-11/12, a pedido do
usuário, com `scripts/robustez/executar-r122.ps1` (elevado; cria a VM com
`criar-vm-queda.ps1` e chama `queda-de-energia-vm.ps1`). A CLI testada é a
da **1.0.0-rc.2 publicada** (prefixo do SHA-256 `857BCB2F4D490359`).

**Ambiente.** VM Hyper-V de geração 2, sem placa de rede, 4 GB e 4
processadores, com Windows 11 Enterprise Evaluation 24H2 (10.0.26100)
aplicado direto no disco virtual (ISO oficial, SHA-256 `755a90d4…`),
sem checkpoints; o hospedeiro corta a VM com `Stop-VM -TurnOff` (é como
puxar a tomada) em um instante sorteado entre 5 e 90 s depois que o laço de
backups começa. Cada rodada: muda 15 dos 300 arquivos da origem, grava o
estado esperado com flush **antes** do backup e faz snapshot sem parar até
o corte; depois de religar, `repo verify --full`, nenhum snapshot que não
seja `committed` ou `failed`, e cada snapshot concluído ainda não conferido
(mais o último) restaurado e comparado, por SHA-256 de cada arquivo, com
os estados gravados. Repositórios cifrados (`--kdf-minimo`, senha pela
entrada padrão).

| | Formato 4 (padrão) | Formato 3 |
|---|---|---|
| quedas de energia | 50 | 25 |
| falhas | **0** | **0** |
| snapshots concluídos ao fim | 535 | 230 |
| snapshots marcados `failed` (cortados no meio) | 9 | 12 |
| restaurações conferidas (soma das rodadas) | 584 | 253 |
| cortes | 5–89 s depois do início | 5–89 s |
| duração | 19h33 → 01h29 | 01h29 → 03h47 |

Todo snapshot concluído restaurou exatamente um dos estados gravados; a
verificação completa passou depois de cada queda; os snapshots cortados no
meio ficaram como `failed`, nunca pela metade. Logs (fora do repositório):
`F:\panda-r122\formato-4\queda-de-energia.log`,
`formato-3\queda-de-energia.log` e `executar-r122.log` (transcrição com a
saída do convidado em cada rodada).

**Defeito achado (R142).** Na VM limpa, a CLI da rc.2 não abriu: código
`-1073741515` (0xC0000135, DLL não encontrada). O Windows 11 sem o Visual C++
Redistributable não tem `vcruntime140.dll`, e a CLI e a bandeja a
importavam (o app da janela não: o tauri-build já embute o runtime). Para o
teste seguir, o roteiro copiou a DLL do hospedeiro para junto da CLI
(`CLI com vcruntime140.dll ao lado: 0|pandabackup-cli 1.0.0-rc.2`). Corrigido
em `main` 6ef40d8: `+crt-static` em `.cargo/config.toml` e
`scripts/instalador/conferir-dll.ps1` no `gerar.ps1`, que recusa o
instalador se algum executável importar vcruntime/msvcp. CI 48892614659 e
48901023148: o instalador atual e o de uma versão acima saem sem nenhuma
DLL do Visual C++ Redistributable; o conferidor recusa a CLI da rc.2
(`PROIBIDA pandabackup-cli.exe: VCRUNTIME140.dll`).

**Confirmado na VM limpa (2026-12-12, `testar-rc3.ps1`, log
`F:\panda-r122\testar-rc3.log`):** com a CLI e a bandeja da 1.0.0-rc.3
sozinhas numa pasta nova, sem `vcruntime140.dll` no System32 nem ao lado,
`--version` respondeu `1.0.0-rc.3` (código 0); repositório cifrado criado,
snapshot, `repo verify --full` e restauração deram código 0, e os 20
arquivos restaurados são iguais aos originais (SHA-256). A bandeja carregou
e saiu com código 0 (a sessão remota não tem área de trabalho; uma DLL
faltando daria 0xC0000135).

**Ajuste do roteiro.** O log de cada rodada saía sem a saída do convidado
(`Write-Host` vai para o fluxo de informação, que `2>&1` não pega);
`queda-de-energia-vm.ps1` passou a usar `*>&1`. A aprovação de cada rodada
(pelo código de saída) não dependia disso.

## 29. Destino S3 imutável na AWS de verdade (Fase 11b, R89)

Executado em 2026-12-12 numa conta AWS do usuário criada para o teste,
com a CLI da 1.0.0-rc.3 e dados de teste (pasta temporária, `--data-dir`).
Até aqui o Object Lock só tinha sido provado no SeaweedFS da CI.

**Preparo (feito pelo AWS CLI com o acesso do dono da conta, via
`aws login`).** Bucket `pandabackup-teste-2881` em `us-east-2`, criado com
Object Lock (versionamento ligado junto), retenção padrão **COMPLIANCE de 1
dia** e acesso público bloqueado. Usuário IAM só para o teste, com política
em linha limitada ao bucket: listar, ler (inclusive versões), gravar, ler e
estender a trava, e **apagar objetos e versões**. Essa última permissão foi
dada de propósito: assim, a recusa só pode vir da trava, não da falta de
permissão (a dúvida da revisão interna no R89). Sem
`s3:BypassGovernanceRetention`.

| Passo | Resultado |
|---|---|
| `destino adicionar --imutavel-dias 30` (o bucket tem 1) | recusado: `destination.not_immutable`, "objeto de prova ficou bloqueado só até …; o mínimo pedido é 30 dia(s)" |
| `destino adicionar --imutavel-dias 1` | cadastrado; prova no cadastro: `mode` COMPLIANCE, `credentialCanDelete` true (aviso mostrado no `destino listar`) |
| `destino enviar` | 8 arquivos (1 074 560 bytes), "tudo na cópia travado até pelo menos 14/12/2026 00:24:02 (trava de 8 versões estendida agora)" |
| `destino verificar` (sem senha) | cópia íntegra |
| `destino historico` | "8 novo(s)", "Nada gravado por cima nem apagado." |
| `destino recuperar` (computador novo, sem cadastro) | 8 arquivos, completa; `repo verify --full` OK; restauração igual à origem (30 arquivos, SHA-256) |

**Provas com o acesso de administrador da conta** (`AccountFullAccessRole`),
num pacote da cópia travado até 2026-12-14T03:24:02Z:

- apagar a versão: `AccessDenied ... because object protected by object lock`;
- encurtar a trava para dali a 1 hora: a mesma recusa;
- trocar para GOVERNANCE com `--bypass-governance-retention`: a mesma recusa;
- depois das tentativas: trava e conteúdo iguais.

**Ataque simulado (administrador).** O administrador gravou 5 000 bytes
aleatórios **por cima** do mesmo pacote (nova versão) e pôs uma marca de
exclusão num arquivo do índice.

- `destino historico`: código 2, "1 GRAVADO(S) POR CIMA, 1 APAGADO(S)", com
  o comando para baixar a cópia de antes (`--em "2026-12-12T15:26:51Z"`).
- `destino verificar`: código 2, "o pacote está na cópia com tamanho
  diferente"; lembra que as versões anteriores continuam no bucket.
- `destino recuperar --em "2026-12-12T15:26:51Z"`: 8 arquivos, completa;
  `repo verify --full` OK; restauração igual à origem (30 arquivos).

Uma primeira tentativa com `--em "2026-12-12 12:24"` (minuto do envio, hora
local) baixou um ponto **anterior** ao fim do envio e corretamente não achou
repositório (`repo.not_a_repository`): o `--em` sugerido pelo `historico` é
o certo.

**Limpeza.** A chave e o usuário IAM de teste foram apagados no mesmo dia.
O bucket só pode ser esvaziado depois de 2026-12-14T03:24Z (COMPLIANCE).

**Observações para depois (não bloqueiam):**

- a AWS diferencia a recusa da trava ("because object protected by object
  lock") da falta de permissão; a prova do cadastro aceita qualquer 403
  (R89). Dá para exigir, além do 403, que a extensão da trava funcione e
  que encurtar seja recusado, sem depender do texto da mensagem;
- a saída de texto da CLI chama o destino S3 de "(pasta de rede)", porque o
  meio gravado é `network`. É só um rótulo.

## 30. Instalador com interface numa VM limpa (R130)

Executado em 2026-12-12, a pedido do usuário, com
`scripts/instalador/interface/executar-r130.ps1` (elevado, no hospedeiro).
O instalador testado é o **da 1.0.0-rc.3 publicada** (SHA-256
`7eafe4e9…fc4565f`, igual ao da release); para a atualização, um instalador
`1.0.0-rc.99` gerado só para o teste (numa cópia descartável do código com
a versão trocada à mão; `gerar.ps1 -Versao` é só da CI).

**Ambiente.** VM Hyper-V de geração 2, sem placa de rede, criada por
`criar-vm-queda.ps1 -LoginAutomatico` com o **Windows 11 Enterprise
Evaluation 26H2 em português** (10.0.26300, ISO oficial
`29BD7592…D76C09`), sem o Visual C++ Redistributable. Login automático
numa conta administradora comum; um ponto de restauração "limpa" logo
depois da primeira inicialização.

**Como roda.** Para cada cenário o hospedeiro grava uma tarefa agendada
na sessão da área de trabalho da VM, que roda o piloto
`scripts/instalador/interface/guiar.ps1`. O piloto abre o instalador ou o
desinstalador como uma pessoa faria e lê as janelas pelas mensagens do
Windows (texto de cada controle, estado das caixas e opções, botões
habilitados). Clica só no que a regra do cenário manda; tira foto da tela
e da janela a cada mudança; uma janela não esperada que fique mais de 30 s
na tela, com botão habilitado, é anotada e fechada (nenhuma apareceu).
Depois de cada cenário o hospedeiro confere pelo PowerShell Direct:
versão no registro e na CLI, pasta do programa, atalho no menu Iniciar,
serviço, pastas de dados e repositório.

| Cenário (roteiro manual §A) | Resultado | O que apareceu / estado depois |
|---|---|---|
| UAC (A1) | OK | dois cliques no instalador abriram o pedido de administrador (`consent.exe`); nada instalado |
| Instalação nova (A1) | OK | textos em português sem caractere trocado; pergunta do serviço → Sim; página final com "Executar" e "Criar atalho"; app abriu ("Bem-vindo ao PANDA BACKUP"); rc.3 no registro e na CLI, serviço `Running`, atalho no menu |
| Primeiro uso (A2) | OK | `repo init` cifrado, snapshot de 25 arquivos, `agente adotar`, `agente status` = rodando/adotado (código 0 em todos) |
| Desinstalar com backups entregues (A3) | OK | "A desinstalação foi cancelada e nada foi removido… Configurações > Serviço > Devolver ao meu usuário"; página "Desinstalação Abortada"; programa, serviço e repositório intactos |
| Atualizar (A4) | OK | página "já instalado" com a opção padrão "Desinstalar antes de instalar"; sem a janela de desinstalação cancelada; rc.99 no registro e na CLI, serviço `Running`, repositório presente |
| Versão anterior por cima (A5) | OK | "Já está instalada uma versão mais nova… (1.0.0-rc.99)… (1.0.0-rc.3)"; nada mudou |
| App aberto (A8) | OK | "PANDA BACKUP está aberto! Clique OK para fechar ele."; o instalador fechou o app e seguiu |
| Devolver e desinstalar (A7) | OK | `agente devolver`; a caixa do cache diz que backups, catálogo, chaves e configurações nunca são apagados; janela final diz onde os dados ficaram; programa removido, dados do usuário, do serviço e repositório mantidos |
| Reinstalar (A7) | OK | pergunta do serviço → Não; `snapshot list` mostra o repositório e o snapshot de antes |
| Instalar sem o serviço (A6, VM limpa de novo) | OK | pergunta do serviço → Não; termina sem erro; app abriu; serviço não instalado |

Resultado completo fora do repositório: `F:\panda-r130\executar-r130.log`
(transcrição), `F:\panda-r130\saida\<cenário>\` (`passos.txt`,
`comandos.txt`, `estado.txt`, fotos `tela-NN.png`/`janela-NN.png`). Nove
cenários passaram na rodada de 19h05 a 19h35; o de UAC, repetido sozinho
às 22h35 (ver abaixo).

**Ajustes do roteiro ao longo das rodadas** (nenhum mudou o produto):

- a automação da interface do Windows (UI Automation) via os botões do
  instalador como texto e não clicava; o piloto passou a usar as
  mensagens do Windows (`WM_GETTEXT`, `BM_GETCHECK`, `BN_CLICKED`);
- o desinstalador se copia para a pasta temporária e roda como `Un`; o
  piloto e a limpeza entre cenários passaram a conhecê-lo;
- uma janela de transição vazia do instalador era tomada por janela não
  esperada; a regra passou a exigir botão habilitado e 30 s seguidos;
- logo depois de voltar ao ponto "limpa", a 1ª tentativa de rodar a tarefa
  agendada fica em `0x41303` mesmo com o relógio acertado, e a 2ª roda; e
  o piloto leva até ~8 min para começar (compilação e antivírus). O
  hospedeiro confere se a tarefa começou e tenta de novo, e espera até 20
  min por cenário;
- a primeira VM usava a ISO de avaliação 24H2 de 2024, **vencida**: o
  Windows desligava sozinho a cada hora e derrubava a rodada. Trocada pela
  26H2 em português; `criar-vm-queda.ps1` passou a usar o idioma da
  imagem no `unattend.xml` (grupo "Administradores" em pt-BR).

**Observações de texto (não bloqueiam; mudar só com aprovação):**

- durante a cópia aparece por um instante, em inglês, "Size:101 Kb
  Files:1 Folders:" (o `${GetSize}` do modelo NSIS do Tauri);
- o título das janelas do instalador termina com um espaço ("Instalação do
  PANDA BACKUP ");
- a mensagem de app aberto é a padrão do Tauri, informal ("…para fechar
  ele.");
- na página "Desinstalação Abortada" só "Cancelar" fica habilitado
  (comportamento padrão do NSIS); fecha normalmente.

## 31. S3 imutável local em Docker, no lugar da AWS (2026-12-16)

A pedido do usuário, a conta de teste da AWS (§29) deixou de ser usada.
O S3 de teste local passa a ser o **SeaweedFS 4.56 em Docker** (o mesmo
servidor e versão da CI), em `scripts/s3-teste/docker/`:
`docker.ps1 subir` gera as chaves em `D:\Docker\panda-s3` (fora do
repositório), sobe o contêiner só em `127.0.0.1:8333` (dados no volume
`panda-s3-dados`, no disco do Docker em `D:\Docker`) e cria os buckets
`panda-teste`, `panda-trava` (COMPLIANCE 1 dia) e `panda-trava-gov`
(GOVERNANCE 1 dia) com as mesmas identidades da CI.

Executado nesta máquina (Docker Desktop 4.103, motor 29.10.2) com
`PANDA_REQUIRE_S3_TESTS=1`:

| Teste | Resultado |
|---|---|
| `panda-storage --test s3` | 25 passaram |
| `panda-engine --test destinations_s3` | 26 passaram, 1 ignorado (processo filho) |
| `panda-cli --test destinos_s3` | 5 passaram |

Inclui os 16 testes de trava (cadastro imutável, extensão que nunca
encurta, credencial sem direito de estender, bucket que parou de travar,
ataque com a credencial do app). O HTTPS com certificado recusado e o
Garage (S3 sem gravações condicionais) continuam no `wsl.ps1`/CI.

Também nesta data: o teste `tests_pack::unchanged_content_is_reused_without_new_packs`
falhava em ~3% das execuções (6 de 200 aqui; 1 vez na CI do PR #2): o
arquivo "novo" de 5000 bytes era maior que o pedaço mínimo do teste
(4096), e o corte, que depende da chave sorteada do repositório, às
vezes dava dois pedaços. Defeito do teste, não do programa; o arquivo
passou a ter 3000 bytes (0 falhas em 300).

## 32. Formato 5: tabela da chave e Padmé (R140, 2026-12-18)

Testes novos ou estendidos (todos rodam na CI):

- `panda-repository` `chunker.rs`: `golden_keyed_gear` (3 entradas da
  tabela conferidas com o `hmac` do Python e 15 tamanhos de pedaços fixos
  para uma chave fixa) e `keyed_gear_table_is_independent_of_the_public_one`.
- `codec.rs`: `padme_matches_the_paper_and_bounds_the_overhead` (valores
  conferidos com uma implementação independente em Python) e `padded_codec_round_trips_and_has_a_single_form`
  (marca ausente, byte não zero depois da marca e tamanho fora do Padmé são
  recusados).
- `tests_pack.rs`: **toda** a suíte de pacotes roda nos formatos 4 e 5
  (`mod v4`/`mod v5` sobre `tests_pack_cases.rs`), mais `formato_5`:
  objetos só preenchidos no formato 5 e com tamanho Padmé exato; os mesmos
  arquivos cortados diferente em dois repositórios; codec do outro formato
  recusado mesmo autêntico; regras do cabeçalho.
- `panda-engine` `crash.rs`: queda em cada ponto também no formato 5.
- `panda-cli`: `pacotes.rs` (formato 4 explícito e formato 5 padrão),
  `quedas.rs` (`quedas_sorteadas_no_formato_5_padme`), `crypto.rs`
  (repositório novo nasce no 5).
- `panda-fuzz`: fixture com repositório formato 5.
- `panda-restore` `restore.rs`: repositório de exemplo **`repo-v5-r140`**
  (as mesmas duas versões da pasta do `repo-v4-fase14c`), verificação
  completa, auditoria de nonces e restauração byte a byte.
- `robustez.yml`: estresse de 100 000 arquivos nos formatos 3, 4 e 5.

Custo do Padmé: só estimado por simulação (200 000 tamanhos sorteados):
~1,0% em média para pedaços de 256 KiB a 4 MiB (pior caso 3,1%), ~1,1%
para arquivos de 1 B a 256 KiB. Medição real no repositório de exemplo:
305 155 bytes de conteúdo em uso, 307 582 bytes guardados nos objetos
(+0,8%, incluindo zstd e envelopes; 37 objetos).

Defeito de teste achado no caminho: `a_format_4_copy_follows_repacking…`
(`panda-engine` `destinations.rs`) contava as entradas de `packs\` (as
pastas de prefixo `xx`), não os pacotes; um pacote novo com prefixo já
existente não mudava a conta (3 falhas em 60 aqui). A contagem passou a
ser recursiva (0 falhas em 60).
