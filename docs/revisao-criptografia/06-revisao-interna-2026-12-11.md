# 06 — Revisão interna (2026-12-11)

> **Não é a revisão independente do R45.** Foi feita por agentes de IA
> (Claude), cada um sem o contexto de quem escreveu o código, lendo este
> pacote e conferindo cada afirmação no código da versão `1.0.0-rc.2`
> (`main` `7207fba`). Serve para chegar à auditoria profissional com os
> defeitos baratos já corrigidos e as perguntas mais afiadas. O R45 continua
> aberto até uma empresa independente revisar.

Três frentes, em paralelo: (1) envelope, AEAD, chaves, Argon2id, HKDF, CDC;
(2) formato 4 (pacotes, índice, coleta, cópias); (3) chaves no computador,
adoção pelo serviço, pipe, S3/SFTP.

## Achados e situação

| # | Gravidade | Achado | Situação |
|---|---|---|---|
| A1 | **Média** | Pacote plantado com o campo de tamanho perto de 2^64 fazia `pos + len` dar a volta e o processo cair (`panic = "abort"`) ao conferir o pacote sem chave: monitor, coleta, envio, download, refazer índice. Reproduzido. | **Corrigido** (`pack.rs`, `check_pack_bytes`/`sealed_len_at`: soma conferida e tamanho limitado a 64 MiB; `layout` e `PackEntry::end` sem estouro). Testes: `a_huge_sealed_size_is_rejected_without_crashing`, regressão `regressoes/repo_pack/tamanho-enorme-r45.bin`. |
| A2 | **Média** | A coleta tratava um pedaço como "a salvo em outro pacote" só porque o arquivo desse outro pacote existia, sem conferir o conteúdo. Com essa cópia estragada (disco ou alguém que só cria arquivos), apagava o único pacote com a cópia boa. Reproduzido (o teste novo falha sem a correção). | **Corrigido** (`gc.rs`: a outra cópia é conferida com a chave, `check_packed_chunk`, antes de apagar um pacote fora do índice e antes de deixar de copiar um pedaço no reempacotamento). Teste: `a_damaged_copy_never_counts_as_the_safe_copy_when_deleting`. |
| A3 | Baixa | O fuzzing dos pacotes usava sempre o nome do pacote original, então a entrada alterada parava na conferência do nome e nunca chegava à leitura da estrutura (por isso A1 passou). | **Corrigido** (`panda-fuzz`, alvo `repo_pack`: terceiro modo com o nome certo para os bytes). |
| A4 | Baixa | A auditoria de nonces contava como "mesmo envelope" dois envelopes com o mesmo pedaço e o mesmo nonce sem conferir se os bytes eram iguais; o mesmo pedaço cifrado de novo com o mesmo nonce (reuso real) ficaria escondido. | **Corrigido** (`pack_nonces`/`nonce_audit`: exige também o mesmo BLAKE3 final do envelope). |
| A5 | **Média** | Adoção pelo serviço: trocava as permissões de qualquer pasta listada no catálogo do usuário (que um programa do usuário pode alterar), inclusive pastas do sistema; o desfazer podia dar ao usuário a posse dessa pasta (ex.: a pasta do executável do serviço). | **Corrigido** (`agente_cmds.rs`: antes de mudar qualquer coisa, cada pasta tem de ser um repositório PANDA com o mesmo id do catálogo, sem junção, e fora de Windows, Arquivos de Programas, ProgramData, raiz de disco, `C:\Users` e raiz de perfil). Teste: `system_folders_and_roots_are_refused_but_user_folders_are_not`. |
| A6 | Baixa | A recusa de rebaixamento (cabeçalho sem cifra por cima de repositório cifrado) não olhava `objects\`, `packs\` nem `index\`: apagando `keys\` e as pastas de registros, o cabeçalho falso passava. | **Corrigido** (`refuse_encrypted_traces`: `packs\`/`index\` existentes ou objeto cifrado numa amostra de 64 arquivos denunciam). Teste estendido: `forged_unencrypted_header_is_refused_and_changes_nothing`. |
| A7 | **Média** | Depois da adoção, chaves lembradas, segredos de destinos e a chave do catálogo ficam com o DPAPI da conta virtual do serviço, que depende só de segredos da máquina. Quem tem o disco (sem BitLocker) consegue decifrar tudo sem senha. | **Documentado** (R139). Recomendação ao usuário: BitLocker no disco do sistema. Aviso na adoção = trabalho futuro. |
| A8 | Média (desenho) | A semente da divisão por conteúdo tem só 64 bits (tabela pública XOR semente) e provavelmente pode ser recuperada com texto conhecido + tamanhos; no formato 4 os tamanhos continuam no prefixo em claro de cada envelope. | **Documentado** (R43 atualizado, R140). Exige formato novo (tabela inteira derivada de PRF, preenchimento): pergunta P1/P29 aos revisores. |
| A9 | Baixa | Sem proteção contra volta de versão do `keys\keyset`; a chave de metadados (id 0) não pode ser trocada sem formato novo; trocar a chave mestra regravaria 3 arquivos sem atomicidade. | **Documentado** (pré-requisito da rotação de chaves, R46). Nada disso é usado hoje (não há rotação). |
| A10 | Baixa | A prova do Object Lock aceita "apagar versão → 403", que também vem de um simples "negar" na política do usuário; não prova que sobrescrever cria versão nova. | **Documentado** (R89). Testes extras sugeridos (sobrescrever e encurtar a trava) = trabalho futuro. |
| A11 | Baixa | Leitura sem plano B: se a cópia do pedaço que o índice aponta estiver estragada, a restauração falha mesmo havendo outra cópia boa em outro pacote; no download, um pacote antigo estragado bloqueia a cópia inteira. | **Documentado** (R141). Só disponibilidade: nada errado é aceito. |
| A12 | Info | Zeragem de segredos incompleta em pontos de memória (realocação de `Vec`, estado do HMAC/HKDF, mensagem de erro do serde com até 200 caracteres de texto decifrado); `Debug` do protocolo do serviço sem redação. | Documentado (R133). Nada é registrado hoje. |

Confirmado sem problema pelas três frentes: nonce aleatório de 192 bits por
envelope; contexto autenticado sem ambiguidade (troca de tipo, repositório
ou nome sempre recusada); ordem de verificação (BLAKE3 → regra da chave →
AEAD → descompressão limitada); slots com tamanho exato e parâmetros do
Argon2id limitados antes de rodar; keyset ligado ao cabeçalho; separação de
domínio do HKDF; DPAPI por usuário com entropia por finalidade; canal do
serviço (pipe) com conferência de PID e usuário; SigV4 conforme a
especificação; SFTP com impressão digital exata; senhas só pela entrada
padrão. O índice de cada pacote não pode ser trocado pelo de outro, e uma
cópia remota maliciosa não faz o download ou a restauração aceitar dado
errado nem substituir chaves locais.

## Respostas resumidas às perguntas do `05-perguntas-abertas.md`

- **P1/P29**: ver A8. Tabela GEAR inteira derivada de PRF e preenchimento
  (por exemplo Padmé) dentro do envelope; cifrar o prefixo só depois.
- **P2/P3**: ataques de compressão e de deduplicação são possíveis em casos
  estreitos; aceitáveis para uso pessoal/pequena empresa se documentados.
- **P4–P7**: nonces, AAD e regra da chave estão corretos.
- **P10**: ver A6 (corrigido); recomendam também tirar a criação do formato
  2 da CLI.
- **P11**: parâmetros adequados; `--kdf-minimo` deveria sumir das versões de
  lançamento (é opção escondida, usada nos testes).
- **P12**: normalizar a senha (NFC) num slot de versão nova.
- **P15/P16**: rotação ainda não está pronta (A9).
- **P18–P23**: desenho das chaves locais adequado; ver A5 e A7.
- **P24**: SigV4 correta.
- **P25**: ver A10.
- **P26**: copiar o envelope byte a byte não é reuso de nonce; revela só
  quais pedaços continuaram em uso.
- **P27**: o índice do pacote está bem amarrado; o índice do repositório
  aceita arquivos antigos autênticos (nome lógico fixo), o que alimentava A2.
- **P28**: ver A2 (corrigido).
