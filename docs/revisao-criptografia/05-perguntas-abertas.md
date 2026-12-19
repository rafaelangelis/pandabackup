# 05 — Perguntas abertas para os revisores

Pontos em que o desenho fez escolhas não óbvias. Cada pergunta traz o
contexto, onde está no código e nos documentos, e o que queremos saber.
Além destas, pedimos qualquer achado fora da lista.

ADRs de onde saem as decisões: **ADR-017** (Fase 7, formato 3,
`DECISIONS.md:513-596`), **ADR-024** (Fase 11b, S3 imutável,
`DECISIONS.md:1229-1384`), ADR-007 (catálogo SQLCipher, `DECISIONS.md:108-152`),
ADR-016 (CDC e HMAC, `DECISIONS.md:449-511`), ADR-025 (serviço e adoção,
`DECISIONS.md:1386-1540`), ADR-042 (correções da revisão interna,
`DECISIONS.md:2764-2786`).

**Situação depois da revisão interna de 2026-12-11** (feita por agentes de
IA, não independente; `06-revisao-interna-2026-12-11.md`). Corrigidos no
código, cada um com teste que falha sem a correção (ADR-042): A1 (pacote
plantado com tamanho perto de 2^64 derrubava o processo), A2 (coleta
confiava numa cópia não conferida, ver P28), A3 (fuzzing não chegava à
estrutura do pacote), A4 (auditoria de nonces, ver P4 e P26), A5 (adoção
sem conferir a pasta, ver P21) e A6 (rebaixamento sem olhar objetos e
pacotes, ver P10). Continuam **abertos** e são perguntas a vocês: R139
(DPAPI da conta do serviço sem BitLocker, ver P18–P21), R140 (semente de
64 bits da divisão, ver P1 e P29; tratado nos repositórios novos pelo
formato 5, `01-desenho.md` §16, que pedimos para revisarem) e R141 (leitura sem plano B no formato
4, ver P28). As respostas resumidas da revisão interna estão no fim do
`06`; queremos a opinião de vocês sem partir delas.

## A. Vazamentos por tamanho e deduplicação (R43)

**P1 — Semente da divisão por conteúdo.** A tabela GEAR do FastCDC 2020 é
personalizada por repositório com uma semente de 64 bits (8 bytes de um HMAC
da chave de índice). A biblioteca não embaralha a tabela: faz XOR de cada
entrada com a semente (`fastcdc` 5.0.0, `src/v2020/mod.rs:268-285`;
`crates/panda-repository/src/chunker.rs:110-116, 139-149`). Até a Fase
13d os documentos diziam ao mesmo tempo que isso impede reconhecer
conteúdo pelos tamanhos e que ataques publicados contra CDC com chave
funcionam mesmo com semente secreta (divergências D2 e D3 no `README.md`);
hoje dizem que não impede (`REPOSITORY_FORMAT.md:491-498, 785-788`). A
revisão interna achou provável recuperar a semente com texto conhecido e
os tamanhos, que no formato 4 continuam no prefixo em claro de cada
envelope (achado A8, risco R140 aberto, `docs/RISKS.md:146`).
**Formato 5 (R140, ADR-044, padrão dos repositórios novos):** a tabela
GEAR inteira vem da chave (cada entrada = 8 bytes de
`HMAC-SHA-256(chave de índice, "panda-backup/cdc-gear/v2\0" ‖ i)`,
`chunker.rs:125`) e cada objeto é preenchido até o tamanho Padmé dentro da
cifra (`codec.rs:34-63`, `lib.rs:1139, 1187`); o prefixo do envelope
continua em claro. Os formatos 3 e 4 continuam como descrito acima.
Perguntas: (a) com tamanhos de objetos observáveis e algum texto conhecido,
dá para recuperar a semente ou as fronteiras (formato 4)? E no formato 5,
com a tabela da chave e os tamanhos arredondados pelo Padmé? (b) Que proteção vocês
recomendam com custo razoável (tabela derivada inteira de um PRF,
preenchimento, packs, tamanhos em buckets)? (c) A mesma chave de índice
gera os ids (HMAC) e a semente, com separação de domínio — algum problema?

**P2 — Compressão antes de cifrar.** Zstandard nível 3 só quando reduz
(`crates/panda-repository/src/codec.rs:12-21`), sem preenchimento; o
tamanho de cada objeto no disco é visível sem a senha
(`REPOSITORY_FORMAT.md:782-784`). Há um cenário realista de ataque de
compressão (estilo CRIME) quando o atacante influencia parte de um arquivo
de origem e observa o repositório ou a cópia remota? Recomendam desligar a
compressão para algum tipo de dado ou acrescentar preenchimento?

**P3 — Deduplicação observável.** Quem consegue pôr um arquivo na origem e
ver o repositório descobre se o conteúdo já existia (nenhum objeto novo)
(R43, `docs/RISKS.md:49`). O reaproveitamento é por repositório (ids com
chave própria). Isso é aceitável para um backup de uso pessoal/pequena
empresa, ou recomendam mitigação?

## B. Composição da AEAD

**P4 — Nonce aleatório de 192 bits sem contador** (ADR-017 decisão 2,
`DECISIONS.md:524-527`; `crates/panda-crypto/src/lib.rs:102-130`). Uma
chave de dados por repositório (sem rotação por comando) e uma chave de
metadados para a vida toda do repositório. Confirmam que os limites de uso
por chave do XChaCha20-Poly1305 com nonce aleatório não preocupam nesse
volume (milhões de objetos)? A auditoria de nonces na verificação completa
(`crates/panda-repository/src/verify.rs:535-625`) acrescenta algo ou é só
higiene? (Correção A4: dois envelopes com o mesmo pedaço e o mesmo nonce
só contam como cópia do mesmo envelope se o BLAKE3 final também for
igual; antes, o mesmo pedaço cifrado de novo com o mesmo nonce ficaria
escondido.)

**P5 — Formato do contexto autenticado.** Contexto =
`"panda-backup/envelope/v2\0" ‖ rótulo ‖ 0x00 ‖ id do repositório ‖ 0x00 ‖ nome`
(`crates/panda-repository/src/envelope.rs:184-195`), sem prefixo de
tamanho; a AAD é `bytes[0..16) do envelope ‖ contexto` e o campo de
tamanho (bytes 16..24) fica fora da AAD (`envelope.rs:214-216, 287-293`). O
id é UUID canônico e os nomes são hex ou UUID. Há alguma ambiguidade de
codificação explorável? Recomendam codificação com tamanhos?

**P6 — Falta de compromisso com a chave (key commitment).**
XChaCha20-Poly1305 não compromete a chave. O slot da senha é aberto com uma
KEK derivada da senha, e um servidor malicioso (A3) pode entregar um
`keys\password` (e um `keys\keyset`) feitos por ele quando o usuário abre
ou baixa uma cópia, observando se a abertura deu certo. Existe risco de
ataque de oráculo de partição (testar muitas senhas candidatas com um só
slot) nesse fluxo? A abertura do keyset depois do slot
(`crates/panda-repository/src/lib.rs:922-930`) e os tetos do Argon2id
mudam a análise? Recomendam um compromisso explícito (por exemplo, um valor
de conferência da KEK) no slot?

**P7 — Regra de chave por tipo antes de decifrar.** Objetos só com chave de
dados (id ≥ 1), demais registros só com a de metadados (id 0)
(`crates/panda-repository/src/lib.rs:1157-1164`). O id da chave está na
AAD. Está suficiente, ou deveria haver separação adicional (por exemplo,
subchaves por tipo de registro)?

## C. Integridade do repositório como um todo

**P8 — Completude e atualidade.** Cada registro é autenticado
isoladamente; não existe um estado do repositório autenticado e monotônico
(lista de snapshots, contador, "último commit"). Um atacante com acesso à
pasta ou ao servidor (A1, A3) pode apagar um snapshot inteiro (commit +
manifest + objetos só dele) ou servir versões antigas de arquivos
mutáveis (fatias de chave) sem que a criptografia acuse; quem percebe é o
catálogo local, o alarme do repositório ou a linha do tempo do destino
imutável (`SECURITY.md:408-425, 473-480`). Isso deveria ser objetivo da
criptografia? Que desenho recomendam (MAC encadeado dos commits, contador
no keyset, assinatura do estado)?

**P9 — Cabeçalho em claro autenticado pelo keyset.** O cabeçalho é lido e
validado **antes** de qualquer autenticação e só depois fica autenticado,
pelo BLAKE3 (sem chave) dos bytes do arquivo no contexto do keyset
(`crates/panda-repository/src/lib.rs:466-472, 917-930`;
`REPOSITORY_FORMAT.md:668-671`). Os tamanhos dos pedaços e os algoritmos
saem dele. Algum problema nessa ordem (por exemplo, recursos gastos antes
da autenticação, ou uso de algum campo antes de o keyset abrir)?

**P10 — Rebaixamento.** A recusa de abrir como formato 1/2 depende de
rastros na pasta (`keys\`, `packs\`/`index\`, objeto cifrado numa amostra
de 64 arquivos ou registros com magic de envelope cifrado; `packs\`,
`index\` e objetos desde a correção A6) e do
catálogo (id ou local) (`crates/panda-repository/src/lib.rs:1686-1734`;
`crates/panda-engine/src/lib.rs:261-276`). Resta o caso do R44: apagar
`keys\` e truncar todos os registros num computador cujo catálogo não
conhece o local faz os backups seguintes irem sem cifra
(`docs/RISKS.md:50`); o formato 2 ainda pode ser criado por uma opção
oculta (`apps/panda-cli/src/repo_cmds.rs:35-37`). Recomendam fechar de
outro jeito (por exemplo, nunca gravar sem cifra numa pasta que já teve
formato 3, ou retirar o formato 2 da CLI)?

## D. Senha, Argon2id e chave de recuperação

**P11 — Parâmetros do Argon2id.** Calibração com 256 MiB, p=1 e t entre 3 e
16 para ~1 s; piso aceito 64 MiB/t=3/p=1; tetos 1 GiB/t=16/p=4
(`crates/panda-crypto/src/lib.rs:165-221`; ADR-017 decisão 3; tetos
reduzidos de 4 GiB/t=64/p=16 na revisão interna, `DECISIONS.md:589-590`).
O piso é aceito ao abrir mesmo que o app sempre grave 256 MiB, e a opção
oculta `--kdf-minimo` grava o piso (`apps/panda-cli/src/repo_cmds.rs:31-34`).
Perguntas: os valores são adequados? Deveria haver p > 1? O piso aceito ao
abrir deveria subir? A opção oculta deveria sair do binário de produção? Um
slot plantado com o teto (1 GiB) é aceitável como custo de negação de
serviço?

**P12 — Política de senha.** Só mínimo de 10 caracteres, sem medidor de
força nem normalização Unicode (`crates/panda-repository/src/lib.rs:88, 444-455`;
`DECISIONS.md:573-574`); a senha vai como bytes UTF-8 direto ao Argon2id. A
falta de normalização (NFC) pode impedir abrir o repositório digitando a
mesma senha em outro teclado/sistema. Recomendam normalizar? Recomendam
outra regra mínima?

**P13 — Chave de recuperação** (ADR-017 decisão 4). 256 bits aleatórios + 24
bits de conferência (3 bytes de BLAKE3 com domínio), base32, KEK por
HKDF-SHA-256 com o sal do slot e **sem** Argon2
(`crates/panda-crypto/src/lib.rs:244-339, 433-447`). Confirmam que os 24
bits de conferência (um hash curto da própria chave) não reduzem a
segurança e que dispensar o Argon2 é correto? Exibição: uma vez, sem
conferência com `--senha-stdin`/`--json` e pela saída padrão
(`apps/panda-cli/src/repo_cmds.rs:189-217`; R133) — aceitável?

**P14 — Comparações sem tempo constante.** Chaves, keyset e chave de
recuperação usam igualdade derivada (`#[derive(PartialEq)]`,
`crates/panda-crypto/src/lib.rs:62, 254, 525`), usada para conferir o que
acabou de ser gravado (`crates/panda-repository/src/lib.rs:794, 798, 1047, 1078`)
e a chave digitada de volta (`apps/panda-cli/src/repo_cmds.rs:205`). Todas
são locais e sem oráculo remoto, a nosso ver. Concordam que não importa, ou
recomendam `subtle`/`ConstantTimeEq`?

## E. Troca de senha, revogação e rotação (R46, R87)

**P15 — Troca de senha não revoga** (ADR-017 decisão 7;
`crates/panda-repository/src/lib.rs:1017-1052`; R46). A chave mestra continua
a mesma, então cópias antigas (inclusive versões travadas no S3, R87)
abrem com a senha antiga. Como a mestra só cifra o keyset, trocar só a
mestra não basta: o keyset antigo tem as mesmas chaves de dados e de
metadados. Qual é o desenho mínimo correto de revogação que vocês
recomendam (nova mestra + novas chaves de dados e metadados para o que for
gravado depois, com as antigas só para leitura)? Ele precisa também de uma
chave de índice nova (que acaba com o reaproveitamento)?

**P16 — Rotação só no formato.** A rotação da chave de dados existe no
keyset (até 1024 chaves, ids ≥ 1) mas sem comando, e objetos existentes
continuam com a chave antiga (`crates/panda-crypto/src/lib.rs:579-589`;
`crates/panda-repository/src/lib.rs:1093-1109`); a chave de índice nunca
roda (`REPOSITORY_FORMAT.md:826-829`). O formato do keyset e do envelope
(id da chave na AAD) está pronto para uma rotação segura no futuro? Falta
algo (por exemplo, marcar uma chave como "só leitura")?

**P17 — Fatias de chave no destino S3 imutável** (ADR-024; R87,
`docs/RISKS.md:94`). A extensão da trava estende **todas** as versões,
inclusive fatias de chave antigas, para que as versões de antes de um
ataque não percam a proteção; o preço é a senha antiga continuar abrindo a
cópia para quem lê o bucket. A alternativa (não estender versões antigas
de `keys/`) foi recusada pelo dono. Concordam com a troca de riscos?

## F. Chaves guardadas no computador

**P18 — Chave mestra lembrada (R42).** "Lembrar neste computador" guarda a
**chave mestra** inteira com DPAPI do usuário e entropia fixa + id do
repositório (`crates/panda-keystore/src/lib.rs:119-186`); com ela se abre
tudo e se grava um slot de senha novo. Seria melhor guardar algo de menor
poder (por exemplo, uma KEK própria com um slot `lembrada` no repositório,
revogável sem trocar a mestra)? A entropia DPAPI fixa por aplicativo é
útil contra outro programa do mesmo usuário, ou só separa domínios?
Depois da adoção pelo serviço, essas chaves ficam com o DPAPI da conta
virtual do serviço, que depende só de segredos da máquina: quem leva o
disco sem BitLocker decifra tudo sem senha (R139, `docs/RISKS.md:145`,
aberto; achado A7). Aviso de BitLocker na adoção e chave presa ao TPM
estão como trabalho futuro. Que proteção recomendam?

**P19 — Catálogo SQLCipher** (ADR-007). Chave aleatória de 256 bits como
chave bruta (sem PBKDF2), DPAPI do usuário com entropia fixa, padrões da
compatibilidade 4 (`crates/panda-catalog/src/lib.rs:63, 495-528`;
`crates/panda-keystore/src/lib.rs:26-36, 263-331`). O catálogo tem nomes e
caminhos que o repositório formato 3 esconde, mas abre para qualquer
programa do usuário. A ideia de envelopar a chave do catálogo com a chave
mestra (`DECISIONS.md:144-145`) não foi feita. Recomendam? A configuração
do SQLCipher (chave bruta, `cipher_compatibility = 4`, `cipher_log_level =
NONE`) está correta?

**P20 — Segredos de destinos.** Senha SFTP, frase SSH, segredo S3 e senha de
pasta de rede ficam em DPAPI (usuário ou conta do serviço) com entropia
ligada ao id do destino (`crates/panda-keystore/src/lib.rs:188-261`;
R61, R106). Algum ponto a melhorar?

**P21 — Adoção pelo serviço** (ADR-025). Chave de transporte K de 256 bits,
passada em hex pelo pipe; duas chaves por HKDF sem sal; pacote
XChaCha20-Poly1305 com AAD fixa, sem ligar a pasta de transferência nem o
serviço (`apps/panda-cli/src/agente_cmds.rs:489, 539-548, 756-791, 891-961`).
Algum problema (por exemplo, reaproveitar um pacote antigo, ou a falta de
contexto na AAD)? Note a divergência D1 (o ADR dizia AES-GCM; corrigido
na 13d). Correção A5: antes de mudar permissões, cada pasta do catálogo
tem de ser um repositório PANDA com o mesmo id, sem junção, fora das
pastas do sistema e das raízes. Ver também R139 em P18.

## G. Memória e erros

**P22 — Zeragem.** Chaves em `Zeroizing`, `Debug` sem bytes; restam cópias
conhecidas (R133, `docs/RISKS.md:139`; cópia da senha SSH no `russh`,
`SECURITY.md:486-488`); o texto em claro dos registros volta como `Vec`
comum depois de descomprimir (`crates/panda-repository/src/codec.rs:24-39`;
`lib.rs:1166`). Isso é aceitável dado o modelo de ameaças (A2 já lê a
memória do usuário)?

**P23 — Mensagens de erro.** Erros distinguem corrupção (BLAKE3), falha de
autenticação, chave desconhecida, senha errada e chave de recuperação
errada (`crates/panda-repository/src/envelope.rs:160-182`;
`crates/panda-repository/src/lib.rs:825-852`). Alguma distinção funciona
como oráculo útil para um atacante (por exemplo, combinada com P6)?

## H. S3 e assinatura

**P24 — SigV4 própria** (ADR-021, `DECISIONS.md:880-992`): implementada com
`hmac` + `sha2`, conferida com vetores oficiais
(`crates/panda-storage/src/s3/sigv4.rs`). Pedimos revisão da canonização
(URI, query, cabeçalhos assinados) e da derivação da chave de assinatura.

**P25 — Prova do Object Lock por comportamento** (ADR-024 decisões 2, 4, 5;
`crates/panda-storage/src/s3/mod.rs:941-1392`). A prova aceita "apagar
versão recusado" só com HTTP 403 e confere modo e data em cada objeto
relido. Um servidor que minta de forma consistente passa (R89). A
revisão interna notou que o 403 também vem de um simples "negar" na
política do usuário e que a prova não mostra que sobrescrever cria versão
nova (achado A10, documentado no R89). Validado no SeaweedFS e na AWS S3
(2026-12-12, `TESTING.md` §29); B2, R2 e Wasabi não. Há algo
mais que o cliente possa conferir sem permissão de ler a configuração do
bucket?

## J. Formato 4: pacotes (Fases 14b e 14c)

**P26 — Mesmo envelope em dois pacotes.** O reempacotamento copia o
envelope de cada pedaço byte a byte (sem decifrar e recifrar) e as cópias
em destinos guardam o pacote antigo e o novo (`01-desenho.md` §15). Isso
expõe o mesmo (nonce, texto cifrado) duas vezes, nunca um nonce com textos
diferentes. Concordam que não há problema, ou recomendam recifrar (nonce
novo) ao reempacotar?

**P27 — Índice do pacote amarrado aos bytes.** O índice de cada pacote é
um envelope de metadados cujo nome lógico autenticado é o BLAKE3 dos bytes
anteriores a ele (`pack.rs`, `flush_pack`, `open_pack`). Isso basta para
impedir trocar o índice de um pacote pelo de outro do mesmo repositório,
ou reaproveitar pedaços de um pacote noutro?

**P28 — Índice do repositório adulterado ou antigo.** Um atacante A1/A3
pode apagar arquivos de `index\`, devolver arquivos antigos (autênticos)
ou plantar pacotes antigos. A coleta só apaga um pacote fora do índice
depois de ler o índice **dele** e confirmar que cada pedaço em uso dele
está num pacote do índice que existe no disco e que essa cópia confere
com a chave (`check_packed_chunk`; correção A2: antes bastava o arquivo
existir); um pacote do índice só sai
se nenhum pedaço dele é usado (`gc.rs`, `pack_plan`, `repack`). Veem algum
caminho para a coleta apagar o único lugar de um pedaço em uso? Em aberto
(R141, `docs/RISKS.md:147`): a leitura usa só a cópia que o índice
aponta; se ela estiver estragada, a restauração do pedaço falha mesmo
havendo outra cópia boa (só disponibilidade: nada errado é aceito).

**P29 — Tamanhos dentro do pacote.** Ver P1/P2: o prefixo de cada
envelope traz o tamanho do selado em claro. Vale cifrar o prefixo ou
preencher os pedaços dentro dos pacotes, dado o custo de mudar o envelope?
A revisão interna sugeriu tabela GEAR inteira derivada de PRF e
preenchimento dentro do envelope (por exemplo Padmé), com o prefixo
cifrado só depois; exige formato novo (R140). **Feito no formato 5**
(tabela da chave + Padmé, prefixo ainda em claro): o que sobra (tamanho
arredondado, quantidade de pedaços por pacote, deduplicação observável) é
aceitável, ou recomendam cifrar o prefixo também?

## I. Riscos que pedimos para os revisores reavaliarem

| Risco | Pergunta |
|---|---|
| R38 (`docs/RISKS.md:44`) | O formato 2 (chave de índice em claro na pasta) deve continuar podendo ser criado (opção oculta)? |
| R42 (`docs/RISKS.md:48`) | Ver P18. |
| R43 (`docs/RISKS.md:49`) | Ver P1–P3 e P29. A gravidade "Baixa" está certa? |
| R136, R137 (`docs/RISKS.md`) | Ver P26–P28. |
| R44 (`docs/RISKS.md:50`) | Ver P10. |
| R45 (`docs/RISKS.md:51`) | Esta revisão. Depois dela, o que falta para tirar o aviso "experimental"? |
| R46 (`docs/RISKS.md:52`) | Ver P15. |
| R87 (`docs/RISKS.md:94`) | Ver P17. |
| R89 (`docs/RISKS.md:96`) | Ver P25. |
| R139 (`docs/RISKS.md:145`) | Ver P18. A gravidade "Média" e a recomendação de BitLocker bastam? |
| R140 (`docs/RISKS.md:146`) | Ver P1 e P29. Qual formato novo recomendam? |
| R141 (`docs/RISKS.md:147`) | Ver P28. Concordam que é só disponibilidade? |
