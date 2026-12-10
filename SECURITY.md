# SECURITY --- Modelo de segurança

## 1. Objetivos

Confidencialidade, integridade, disponibilidade e recuperação. Proteger
conteúdo, metadados, credenciais, chaves e operações administrativas.

## 2. Modelo de ameaças

Considerar: - Roubo/perda do computador ou disco. - Acesso de outro
usuário local. - Malware/ransomware com privilégios de usuário. -
Administrador local comprometido. - Roubo de credenciais de nuvem. -
Alteração, truncamento ou substituição de objetos. - Falha de energia,
crash e corrupção. - Destino remoto malicioso ou indisponível. - Perda
da senha/chave de recuperação.

Limite importante: software executado em um computador totalmente
comprometido não consegue garantir sozinho que o atacante não altere ou
apague backups locais. Para defesa forte, manter cópia remota com
credenciais separadas e retenção/imutabilidade do lado do provedor.

## 3. Criptografia

-   Usar AEAD reconhecida: avaliar XChaCha20-Poly1305 ou AES-256-GCM com
    biblioteca madura.
-   Nonce deve ser único por chave. Definir contador/geração segura ou
    chave por objeto; testar crash e concorrência.
-   Chaves de dados aleatórias; não derivar diretamente da senha.
-   Argon2id deriva uma KEK a partir da senha, com salt único e
    parâmetros armazenados/versionados.
-   Master Key envelopa chaves de dados e metadados.
-   Derivar subchaves por contexto com KDF segura.
-   Identificadores de chunks usam HMAC com chave secreta.
-   Autenticar contexto: repository UUID, object ID, codec version e
    crypto version.
-   Nunca reutilizar nonce sob a mesma chave.
-   Nunca inventar algoritmo criptográfico.

Implementado na Fase 7 (formato 3, REPOSITORY_FORMAT §12, ADR-017):
XChaCha20-Poly1305 com nonce aleatório de 192 bits por gravação e
auditoria de nonces na verificação completa; Argon2id calibrado (256 MiB,
passadas para ~1 s neste computador, entre 3 e 16; ao abrir, aceita a
partir de 64 MiB/t=3) para a KEK da senha; chave mestra aleatória que só
cifra o keyset (por uma subchave HKDF-SHA-256 dela); chaves aleatórias e
independentes de índice (HMAC), metadados e dados (com id, para
rotação);
contexto autenticado com tipo, id do repositório, nome lógico, versão,
codec e id da chave. **Ainda sem revisão profissional independente**
(RISKS R45).

## 4. Gestão de chaves

-   Senha não é recovery key.
-   Oferecer recovery key de alta entropia, exibida uma vez e exportável
    de modo seguro.
-   Permitir re-envelopar chaves para troca de senha sem recriptografar
    todos os dados, se o desenho suportar.
-   Planejar rotação de chaves de dados e índice.
-   Proteger credenciais de destinos com Windows Credential
    Manager/DPAPI ou mecanismo adequado.
-   Não colocar segredo no banco em texto puro, arquivo de configuração,
    log ou crash dump.
-   Documentar que perder todas as cópias de chave torna o backup
    irrecuperável.

Fase 7: chave de recuperação obrigatória (256 bits + conferência,
mostrada uma vez; digitada de volta só no console interativo, não com
`--senha-stdin`/`--json` nem na janela, que pede só a confirmação "guardei"); troca de senha regrava só o
slot da senha; "lembrar neste computador" opcional guarda a chave
mestra com DPAPI **fora** do repositório (RISKS R42); senha nunca por
argumento ou variável de ambiente; rotação da chave de dados prevista
no formato (sem comando); a chave do índice não roda.

## 5. Metadados

Nomes, caminhos, estrutura de diretórios, timestamps e tamanhos podem
revelar informações. Proteger manifests e catálogo. Minimizar metadados
expostos a provedores. Não usar nome de arquivo como object key.

## 6. Integridade

-   Hash do conteúdo original para validação de restauração.
-   AEAD para autenticidade de blocos.
-   Manifest autenticado e versionado.
-   Checksums de transferência e validação pós-upload.
-   Scrubbing periódico configurável.
-   Relatórios de objetos ausentes/corrompidos.
-   Não confundir hash de integridade com assinatura de autoria.
-   **Até onde vai a autenticação, por formato** (revisado na Fase 13a,
    ADR-034). Formato 3 (com senha): objetos, manifests, commits, journal
    e chaves em AEAD com contexto; o cabeçalho fica em claro, mas o hash
    dele entra no contexto do keyset; quem não tem a senha não consegue
    trocar nada sem a leitura recusar (o fuzzing confere: registro
    alterado nunca é aceito como o gravado). Formatos 1 e 2 (sem senha):
    só hash sem chave nos registros e HMAC com a chave guardada no próprio
    repositório nos objetos; detectam corrupção acidental (disco, cópia,
    transmissão), **não** adulteração proposital por quem pode escrever
    na pasta do repositório. Para isso, use o formato 3.

## 7. Segurança Windows

-   Menor privilégio.
-   ACLs restritas em diretórios, serviço e IPC.
-   Não executar todo o aplicativo como administrador.
-   VSS pode exigir privilégios específicos; elevar apenas operação
    necessária. Fase 8: o VSS exige o processo inteiro elevado (o
    usuário abre o terminal como administrador); o auxiliar com
    operações fechadas fica para a fase do agente (ADR-018, R47). Sem
    administrador o app não tenta o VSS.
-   Validar caminhos e evitar symlink/reparse point escape.
-   Proteger contra DLL search-order hijacking e atualização não
    autenticada.
-   Assinar binários/instalador no lançamento.

### 7.1 Serviço do Windows (Fase Agente A, ADR-025)

-   Conta virtual própria `NT SERVICE\<nome>`, nunca LocalSystem nem
    administrador. Privilégios obrigatórios fechados:
    `SeBackupPrivilege` (ler origens), `SeImpersonatePrivilege` (gravar
    como o usuário), `SeChangeNotifyPrivilege`.
-   Executável copiado para `%ProgramFiles%\<nome>\` (só
    administradores gravam). Dados em `%ProgramData%\<nome>` com DACL
    protegida (SYSTEM, Administradores, serviço); catálogo e chaves do
    serviço protegidos por DPAPI **da conta do serviço**.
-   Repositório adotado: DACL protegida (SYSTEM, Administradores,
    serviço), dono Administradores. O usuário sem elevação não grava,
    não apaga e não lê; tudo passa pelo serviço.
-   Pipe só local (`PIPE_REJECT_REMOTE_CLIENTS`), primeira instância
    exclusiva, usuários autenticados só leem e gravam **dados**
    (`0x12008b`; sem `GW`, que inclui o direito de criar outra instância
    do pipe); a conta do serviço, SYSTEM e Administradores com tudo (o
    serviço precisa criar as instâncias seguintes, senão o nome ficaria
    livre enquanto ele atende). Quadros de até 1 MiB; argumentos limitados; `--data-dir`
    e `--local` recusados. O cliente confere que o processo dono do pipe
    é o do serviço antes de mandar qualquer coisa (senhas incluídas).
-   Identidade do cliente pelo token do Windows (nunca pelo que ele
    diz). Só o dono e administradores elevados usam o serviço.
-   Cada pedido roda num processo filho; o filho decide, por comando
    (lista fechada), o que exige administrador + senha (a chave lembrada
    é ignorada) e o que não roda pelo serviço.
-   Leituras de origem: só o que o **dono** pode ler (Authz contra o SID
    dele, conferido no handle aberto). Gravações no lado do usuário
    (restauração, destino em pasta, exportação, chave SSH): como ele; se
    não der para agir como ele, a operação falha.
-   Segredos no pipe: só senhas e a chave de transporte da adoção (uso
    único); os quadros são zerados depois de usados; nada disso vai para
    o log do serviço (só comando, SID, pid e códigos).
-   Riscos: R94–R100.

### 7.2 Tarefas automáticas e bandeja (Fase Agente B1, ADR-026)

-   Agendador dentro do serviço (não o Agendador de Tarefas do Windows):
    um filho `agente tarefas` por minuto, que só roda isso; nunca pede
    senha (sem chave lembrada, a tarefa espera).
-   O que reduz proteção continua exigindo administrador: desligar
    qualquer tarefa, deixar uma tarefa menos frequente que o padrão,
    ligar/mudar/rodar a retenção. A retenção automática nasce
    desligada, começa por uma prévia e espera com o repositório
    congelado.
-   Gravações nas cópias em pasta: como o **dono**, com a cópia do token
    dele guardada por até 10 min depois de um pedido dele (R101); sem
    ela, a tarefa espera. Nunca como o serviço (exceção da B2: pasta de
    rede com usuário cadastrado pelo administrador, §7.3).
-   Bandeja: executável em `%ProgramFiles%` (só administradores gravam),
    aberto pelo `HKLM\…\Run`; fala com o serviço pelo mesmo cliente da
    CLI (confere o processo do serviço) e só com o comando de resumo
    (leitura); quem não é o dono recebe `agent.not_owner` e ela fecha.
    Menu sem nenhuma ação que reduz proteção. Avisos e resumo **sem
    caminhos** (o texto pode aparecer na tela bloqueada).
-   `repo init` pelo serviço: só administrador; pasta criada como ele e
    protegida na hora; pasta de rede recusada.
-   Riscos: R101–R104.

### 7.3 Cópia de sombra e pasta de rede pelo serviço (Fase Agente B2, ADR-027)

-   **VSS desligado por padrão.** Só um administrador liga
    (`agente vss ligar`): a conta virtual entra no grupo Operadores de
    Backup, o mínimo que o VSS aceitou (a chave `VssAccessControl` foi
    medida e não basta). A lista fechada de privilégios do serviço não
    muda: sem `SeRestorePrivilege` (medido). Desligar e desinstalar tiram
    a conta do grupo (R105).
-   Com VSS, cada arquivo lido da cópia de sombra continua conferido
    contra os direitos do dono (no handle aberto); o que ele não lê fica
    de fora, como sem VSS.
-   **R53:** nenhuma cópia é criada com menos de 1 GiB de sobra para
    diferenças (limite configurado e livre no disco); cópias só
    temporárias, nunca apagamos cópias que não criamos.
-   **Pasta de rede:** só o administrador cadastra o usuário da pasta
    compartilhada (`--usuario-rede`, UAC). Senha pedida no console ou
    `--senha-stdin`, nunca por argumento; conferida antes de guardar;
    guardada com DPAPI da conta do serviço (entropia ligada ao destino),
    em arquivo na pasta do serviço (só serviço, SYSTEM e
    administradores); nunca em mensagens ou logs; a cópia em UTF-16
    passada ao Windows é zerada depois da chamada (R106).
-   Nessa pasta compartilhada o serviço age **como ele mesmo**, com a
    conexão feita com o usuário cadastrado (a identidade do dono não
    chega à rede); a autorização é a do administrador que cadastrou. Nas
    demais pastas, nada muda (como o dono).
-   Conexão sem letra de unidade, temporária (não volta no próximo
    logon), desfeita no fim de cada comando. Letras de unidade mapeadas
    são recusadas pelo serviço.
-   Riscos: R53, R98, R105–R107.

### 7.4 Interface e motor (Fase 12a, ADR-028)

-   A janela não abre o catálogo nem repositórios: roda a CLI da **própria
    pasta do app** (nunca do PATH), sem shell, com uma lista fechada de
    pedidos convertidos em argumentos fixos (caminhos absolutos,
    identificadores conferidos, nada começando com `-`).
-   Senhas e segredos só pela entrada padrão, zerados depois; o tipo dos
    pedidos não tem `Debug` automático e o log registra só o nome da
    operação. A tela não guarda senhas: a janela de senha vale para uma
    operação.
-   Progresso só com contagens (`--progresso`), nunca caminhos.
-   Permissões da janela: núcleo do Tauri, os comandos do app e
    `dialog:allow-open` (seletor de pastas). Sem fs, shell, opener ou
    http; CSP inalterada.
-   A chave de recuperação aparece uma vez, sem botão de copiar (evita o
    histórico da área de transferência); a janela só fecha depois de o
    usuário confirmar que guardou.
-   Riscos: R108, R109.

**Restauração pela interface (Fase 12b, ADR-029).**

-   Restaurar só cria pasta nova (escolhida pelo usuário); nada é
    sobrescrito e cada arquivo é conferido pelo hash.
-   Caminhos dentro do backup vão à ponte por partes conferidas (sem
    barra, `.`, `..` ou controle) e junto da opção, sem virar opção.
-   Histórico pelo índice do catálogo, sem senha; o explorador abre o
    repositório e pede a senha se ela não está lembrada.
-   A senha digitada na tela Restaurar fica só na memória da janela,
    enquanto a tela está aberta (R110).

**Configurações e ações de administrador (Fase 12c1, ADR-030).**

-   A janela continua sem administrador. Só uma lista fechada de pedidos
    pode rodar como administrador, com o UAC; a tela tenta primeiro sem
    e explica antes de pedir.
-   Canal com o processo elevado: três pipes nomeados criados pela janela
    (nome aleatório, primeira instância exclusiva, DACL só do usuário,
    sem clientes de rede); PID de quem conecta conferido; a CLI confere o
    PID do servidor, conecta com nível identificação e exige o mesmo
    usuário do Windows. Nada de segredo na linha de comando (R111).
-   Retenção e limpeza: prévia com números reais antes de marcar; marcar
    não apaga e pode ser desfeito; a limpeza apaga só o que passou do
    período de segurança, depois de uma confirmação que diz que não tem
    volta. A senha da aba fica só na memória enquanto ela está aberta
    (R112).
-   Trocar a senha: atual, nova e confirmação só pela entrada da CLI; o
    erro de senha atual não abre outra janela de senha.

**Permissões, fluxos e hard links (Fase USN + R24, parte A, ADR-032).**

-   Permissões guardadas sem a SACL; no formato 3 ficam no manifest
    cifrado (R117). Nunca vão para logs nem para a auditoria.
-   Aplicar permissões na restauração é opcional e desligado por padrão
    (R115); sempre como o usuário (o serviço personifica), só as
    explícitas, numa pasta nova, depois de conferir o conteúdo; DACL
    nula não é aplicada.
-   Fluxos alternativos: lidos pelo serviço só se o dono da pasta pode
    ler o arquivo (mesma regra do conteúdo); nome validado como nome de
    arquivo; até 256 por item; restaurados sem sobrescrever e conferidos
    (R116).
-   SDDL validado ao ler o manifest (ASCII imprimível, até 64 KiB) e
    convertido pelo próprio Windows na restauração; índice fora da
    tabela, hard link para item que não vem antes ou com outro conteúdo
    tornam o manifest inválido.

**Segurança e atividade na interface (Fase 12c2, ADR-031).**

-   Decidir um alerta, descongelar e mudar a detecção pedem a senha e,
    pelo serviço, administrador (UAC); "É ataque" exige digitar o nome
    da pasta; retomar uma pasta atacada avisa para restaurar antes
    (R113).
-   Exceções da detecção conferidas na tela e na ponte: extensões sem
    caracteres especiais; subpastas sempre dentro da pasta monitorada
    (sem `..`, unidade ou barra no começo); até 50 por pedido.
-   Exportar a atividade: a janela só escolhe o nome (permissão nova
    `dialog:allow-save`, conferida por teste com a lista exata de
    permissões); a CLI cria o arquivo novo como o usuário e nunca
    sobrescreve; sem caminhos nem endereços por padrão, com caminhos só
    depois de aviso e confirmação (R114).

### 7.5 Instalador (Fase 13b, ADR-035)

-   Por máquina, em `%ProgramFiles%\PANDA BACKUP` (herda a DACL de
    Arquivos de Programas: usuários comuns só leem e executam; conferido
    no teste da CI). O serviço roda a cópia dele em
    `%ProgramFiles%\PandaBackup` (§7.1).
-   Atualização só pelo instalador novo, rodado por um administrador; nada
    é baixado pelo app. Versão anterior por cima é recusada (catálogo
    possivelmente migrado). A troca dos executáveis do serviço guarda os
    anteriores e volta para eles se o serviço não subir.
-   Desinstalar nunca apaga catálogo, chaves, configurações, dados do
    serviço nem repositórios; com os backups entregues ao serviço, é
    recusado sem remover nada (senão os repositórios ficariam com a DACL
    de uma conta que deixou de existir).
-   Assinatura de código (Authenticode, SHA-256, carimbo de tempo) pronta
    em `scripts/instalador/assinar.ps1`; enquanto não houver certificado
    (decisão do usuário), o Windows mostra o aviso do SmartScreen e a
    autenticidade só pode ser conferida pelo SHA-256 publicado com o
    instalador (R125). A senha do certificado vai só para o signtool.

### 7.6 Revisão de segurança da versão candidata (Fase 13c, ADR-036)

Relatório completo em `docs/REVISAO_SEGURANCA_13C.md`. Mudanças:

- Entrega e devolução dos backups ao serviço, pasta de dados do serviço
  e criação de repositório pelo serviço trocam permissões com
  `tree_acl`: nunca seguem links, recusam caminho que passe por um,
  prendem cada pasta enquanto a percorrem e gravam pelo handle.
- `%ProgramData%\PandaBackup` tem dono Administradores; a instalação
  recusa pasta pré-existente de outro dono ou que seja link.
- Pipe do serviço: 10 s para o primeiro pedido, 8 vagas por sessão do
  Windows (64 conexões no total), espera de leitura do cliente limitada
  a 30 s.
- Modo filho do serviço só em conta de serviço; `--canal*` recusado nos
  pedidos ao serviço; bandeja sem ponteiro em mensagem de janela.
- Restauração em caminhos `\\?\` (nomes de dispositivo como arquivos).

### 7.7 Computador novo: abrir e recuperar sem cadastro (Fase 13d, ADR-037)

- Aviso de criptografia não auditada (R45) também na janela: tela de
  boas-vindas, criação e abertura de repositório.
- `repo abrir`: registra um repositório existente depois de conferir a
  senha ou a chave de recuperação (AEAD do slot); senha errada não
  registra nada; não altera o repositório. Pelo serviço exige
  administrador, como `catalog sync`.
- `destino recuperar` (R135): baixa sem cadastro uma cópia SFTP ou S3.
  Mesmas regras do download de destino cadastrado (cada arquivo
  conferido antes de gravar, commits por último, nada sobrescrito), e
  ainda: **só cópia cifrada** (sem repositório esperado, uma cópia sem
  criptografia abriria sem senha com o conteúdo que o servidor
  quisesse); SFTP só com a impressão digital da chave do servidor
  confirmada (`--impressao` ou "sim" no console, obrigatória com
  `--senha-stdin`); credenciais do servidor pedidas e **não guardadas**;
  a pasta local não pode ser nem conter um repositório registrado;
  recusado pelo serviço (roda como o usuário). Um servidor malicioso
  pode servir a cópia de outro repositório cifrado: ela não abre com a
  senha nem com a chave de recuperação do usuário.

## 8. Ransomware e imutabilidade

Detecção por anomalias é heurística, não antivírus. Permitir pausa,
alertas e recuperação. Não apagar histórico automaticamente durante
suspeita. Para imutabilidade real, usar Object Lock/WORM ou retenção
controlada por credenciais separadas no destino remoto: destino S3
imutável (Fase 11b, §8.4).

### 8.0 Atividade suspeita e alarme do repositório (Fase 11, ADR-023)

**O que é medido.** Só no backup **incremental do monitor** (há um
snapshot-base), sobre os arquivos que o backup **releu**, com amostras
tiradas durante a própria leitura (sem E/S extra): os primeiros 1024
bytes e até três janelas de 4 KiB (início, meio, fim).

| Sinal | Quando conta |
|---|---|
| Tipo não confere | Extensão com assinatura conhecida (≈30 tipos: Office, PDF, imagens, áudio/vídeo, compactados, executáveis, SQLite…), arquivo ≥ 1 KiB, início diferente da assinatura. Arquivos de trava do Office (`~$…`) não contam. |
| Texto aleatório | Extensão de texto (`txt`, `csv`, `json`, fontes…) com alguma janela ≥ 7,5 bits/byte. |
| Extensão nova | Arquivo **novo**, todas as janelas aleatórias, e: o nome sem a extensão já existia (sufixo acrescentado, `contrato.docx.cifrado`) **ou** a extensão nunca apareceu na pasta. Extensões nunca vistas só contam se sumiram pelo menos metade desse número de arquivos (troca, não criação). Vale o maior grupo. |
| Mesmo arquivo em várias pastas | Mesmo conteúdo, novo, 1 B–64 KiB, em N pastas (bilhete de resgate). **Só corrobora**: sozinho nunca abre alerta. |

**Limites** (por pasta; padrão média):

| Sensibilidade | Arquivos | % dos lidos | Bilhete: pastas / arquivos |
|---|---|---|---|
| Baixa | 50 | 25% | 10 / 10 |
| Média | 20 | 10% | 5 / 5 |
| Alta | 10 | 5% | 3 / 3 |

Alerta se (arquivos suspeitos ≥ limite **e** ≥ % dos lidos) **ou**
(bilhete em ≥ N pastas **e** suspeitos ≥ mínimo do bilhete). Exceções
por pasta (`seguranca config --excluir-extensao/--excluir-subpasta`)
continuam com backup; só não contam.

**O que acontece.** O snapshot do ciclo é **gravado** (nada se perde) e
marcado como suspeito; a pasta é **pausada** (os avisos continuam na
fila, sem backup); as **exclusões do repositório inteiro congelam**
(aplicar regras, marcar e coletar são recusados com `security.frozen`;
a coleta recusa até sobras, porque um commit apagado por ataque deixa
os dados dele como "sobra"); o envio para cópias continua. O texto
nunca diz "ransomware detectado": diz "atividade suspeita", com as
contagens e até 20 exemplos por sinal (caminho **relativo**).

**Decisão.** `seguranca resolver <id> --fui-eu|--ataque` **abre o
repositório** (senha ou chave lembrada): um programa que só escreve no
catálogo não resolve alerta. Falso positivo: o snapshot volta ao normal,
a pasta retoma, a fila vira backup. Ataque confirmado: os snapshots do
alerta ficam fora da contagem da retenção para sempre e a pasta segue
pausada até `monitor retomar` (que também abre o repositório). O
`seguranca status` mostra o último backup antes do alerta e o comando
de restauração. Se a abertura feita para decidir encontra dano **novo**
(que entra no mesmo alerta), a decisão é recusada
(`security.alert_changed`): o usuário vê antes de decidir. `monitor
remove` recusa uma pasta pausada por alerta. Num repositório **sem
criptografia** (formatos 1 e 2) ou com a **chave lembrada**, abrir não
pede nada: a exigência só vale de verdade com senha digitada (R79).

**O que não conta.** Arquivo relido com o mesmo conteúdo do
snapshot-base (só as datas mudaram); arquivo novo com a assinatura
válida do próprio tipo (`x.log.gz`, `.zip` baixado) como "extensão
nova"; arquivos sumidos de exceções. Um snapshot gravado por um ciclo
que caiu entre o commit e o alerta também fica suspeito (o alerta guarda
o commit do snapshot-base; os snapshots da pasta entre ele e o do alerta
entram).

**Alarme do repositório.** (1) Toda abertura sincroniza o catálogo: um
snapshot que estava íntegro e passa a ter problema (arquivo sumido,
alterado, commit apagado) abre alerta de repositório — vale para CLI,
monitor e conferência. (2) Com o monitor rodando, a pasta do
repositório é vigiada: alteração, renomeação ou sumiço em `objects\`,
`manifests\`, `commits\` dispara, 2 s depois, a abertura (sincroniza) e
a conferência de cada objeto tocado (`check_object_file`: lê, confere o
envelope e o identificador). Objeto que **sumiu** e que nenhum snapshot
usa é coleta legítima (ignorado); se algum snapshot o usa, a
sincronização acusa. Novas evidências entram no alerta aberto do mesmo
repositório. Também vigiados: `keys\`, o cabeçalho e `index.key`; se o
repositório deixa de abrir (3 tentativas seguidas, sem ser "ocupado"),
alerta "o repositório não abre mais". Erro de leitura passageiro
(`io.unreadable_now`) não rebaixa snapshot nem alerta (R82). Avisos de
"alterado" das gravações do próprio monitor são ignorados por 2 s
depois de cada ciclo (R81). Sem monitor rodando, só a abertura seguinte percebe
(decisão 9). Congelamento manual: `seguranca congelar` (sem senha: só
protege) / `seguranca descongelar` (com senha).

**Limites conhecidos** (RISKS R76–R81): ataque lento (abaixo do limite
em cada ciclo); cifragem parcial que poupa o início e as janelas
amostradas; ataque que preserva cabeçalhos; malware com os direitos do
usuário pode apagar o repositório local, o catálogo, ou ler a senha
quando digitada — a proteção contra isso é a cópia remota imutável
(Fase 11b) e o agente com identidade própria (fase do agente).

## 8.1 Destinos (Fase 9)

- Cadastrar um destino é o consentimento para gravar nele (inclusive na
  rede); nada é enviado sem `destino enviar`.
- Repositório sem criptografia nunca vai para pasta de rede.
- Os arquivos vão cifrados como estão no original: o envio não usa nem
  pede a senha. A conferência completa e a restauração da cópia pedem.
- SMB usa a identidade do Windows; nenhuma senha de compartilhamento é
  guardada pelo aplicativo.
- A pasta da cópia recebe a mesma DACL restrita do repositório quando é
  criada pelo aplicativo em disco local ou removível (melhor esforço). Em
  pasta de rede ela não é aplicada: valem as permissões do
  compartilhamento, configuradas no servidor.
- Junções e links dentro da cópia são recusados (desviariam gravações).
- A cópia não é imutável: quem acessa a pasta pode apagar ou alterar
  arquivos (R57). A conferência detecta, mas não impede.
- Troca de senha chega à cópia no próximo envio; até lá a cópia abre com
  a senha antiga, e uma cópia antiga guardada continua abrindo com ela
  (R46).

## 8.2 Destino SFTP (Fase 9b)

- **Identidade do servidor**: confirmada pelo usuário na primeira
  conexão (impressão SHA256 mostrada; só "sim" ou `--impressao` igual).
  Com `--senha-stdin` a impressão é obrigatória (não há como perguntar).
  Chave diferente depois = nada é enviado, conferido nem baixado, e
  nenhum segredo é enviado (a chave é conferida antes da autenticação),
  até `destino confiar` com nova confirmação.
- **Segredos**: senha do servidor e frase da chave SSH lidas só do
  console sem eco ou da entrada padrão (`--senha-stdin`), nunca de
  argumento ou variável de ambiente; guardadas com DPAPI fora do catálogo
  (DATABASE §8.12), em memória que é zerada (`Zeroizing`, com a ressalva
  da cópia entregue ao SSH, abaixo), redigidas em
  `Debug`. Teste ponta a ponta confere que a senha não aparece em nenhum
  arquivo do aplicativo (catálogo, logs, configuração).
- Qualquer programa rodando como o mesmo usuário consegue usar o segredo
  guardado (como a chave lembrada, R42) e entrar no servidor (R61).
- O servidor só vê arquivos cifrados (o envio não usa a senha do
  repositório); repositório sem criptografia nunca vai para SFTP.
- Quem controla o servidor pode apagar, trocar ou reter arquivos da
  cópia (R57). A conferência detecta (a completa relê o servidor mesmo
  quando a pasta baixada já existe). Arquivo alterado: o download recusa
  e não grava nenhum commit. Arquivo **apagado**: sem a senha não se sabe
  quem dependia dele, então o download traz o resto; ao abrir a pasta
  baixada com a senha (restauração, conferência completa) os snapshots
  sem algum arquivo são apontados, e restaurar um deles falha no arquivo
  que falta (nunca restaura errado em silêncio).
- O download nunca substitui chaves da pasta local que sejam diferentes
  das da cópia (podem ser mais novas): acusa
  `destination.download_keys_differ` e pede pasta vazia.
- Links simbólicos no caminho da cópia são recusados, para gravar e para
  ler (desviariam gravações ou leituras para fora da pasta).
- A senha do servidor é zerada na memória do aplicativo; a biblioteca SSH
  (`russh`) recebe uma cópia dela para autenticar que não é zerada ao ser
  liberada (fica na memória do processo até ser reaproveitada).
- Criptografia do SSH: `ring` (troca de chaves curve25519, cifras
  ChaCha20-Poly1305/AES-GCM). Sem RSA (alerta RUSTSEC-2023-0071 da crate
  `rsa`).

## 8.3 Destino S3 (Fase 9c)

- **Segredo da chave de acesso**: lido só do console sem eco ou da
  entrada padrão; guardado com DPAPI fora do catálogo (DATABASE §8.13);
  em memória que é zerada, redigido em `Debug`. Diferente da senha SFTP,
  ele **nunca trafega**: só assina cada pedido (HMAC-SHA256, SigV4).
  Teste ponta a ponta confere que ele não aparece em nenhum arquivo do
  aplicativo nem nas mensagens de erro.
- **HTTPS obrigatório** (certificados do Windows; certificado não
  confiável recusado); HTTP só para `127.0.0.1`/`localhost` (testes).
- O bucket só vê arquivos cifrados; repositório sem criptografia nunca
  vai para S3.
- **Nada é apagado** pelo aplicativo. Recomendações (mostradas no
  cadastro): chave de acesso própria, só para o bucket, com
  `s3:GetObject`, `s3:PutObject` e `s3:ListBucket` (sem
  `s3:DeleteObject`), e **versionamento do bucket ligado**: aí nem quem
  roubar a chave consegue destruir as versões anteriores, só gravar
  versões novas (R61 vale também aqui). Exemplo de política (AWS):

  ```json
  {"Version":"2012-10-17","Statement":[
    {"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::meu-bucket"},
    {"Effect":"Allow","Action":["s3:GetObject","s3:PutObject"],"Resource":"arn:aws:s3:::meu-bucket/pc/*"}
  ]}
  ```
- Servidor que ignora gravações condicionais é recusado: sem elas, uma
  cópia poderia ser sobrescrita sem aviso por outro envio.
- Quem controla o serviço pode apagar ou trocar objetos (R57): a
  conferência detecta, como no SFTP.

## 8.4 Destino S3 imutável (Fase 11b, ADR-024)

- Objetivo: a chave S3 guardada no computador (que o malware pode usar,
  R61) **não** consegue apagar nem trocar o que já foi enviado dentro do
  prazo. Quem garante é o servidor (Object Lock), não o app: o app só
  **prova** que a garantia existe e a mantém (extensão).
- O app nunca recebe nem pede poder sobre a configuração do bucket;
  política recomendada (com `Deny` explícito de apagar versão, contornar
  a trava e mudar bucket/regra) no ADR-024.
- Ataque com a chave do app (teste de aceite
  `an_attack_with_the_app_credential_is_undone_by_reading_the_copy_as_it_was`):
  gravar lixo por cima de tudo e "apagar" os commits → as versões
  travadas continuam; apagar versões é recusado; `destino historico`
  mostra o ataque; a cópia lida com `--em` antes dele restaura igual ao
  original, com o repositório local perdido.
- Brechas que continuam: marca de exclusão (se a chave tiver
  `DeleteObject`), GOVERNANCE com permissão de contornar, proteção que
  vence se não houver envio por mais de 1,5 × N dias (sem
  `DeleteObjectVersion` a chave ainda não apaga), a fatia de chave antiga
  fica travada depois de uma troca de senha, e quem controla a conta do
  bucket (RISKS R83–R90).
- Datas: a vista `--em` usa a data do servidor (`LastModified`), que o
  cliente não escolhe; a data sugerida vem só das versões.

## 9. Auditoria e privacidade

Registrar alterações de configuração, restaurações, exclusões e falhas.
Não registrar conteúdo nem segredos. Permitir exportação de diagnóstico
com redaction.

**Implementado (Fase 11).** `auditoria listar [--limite N]` mostra os
eventos deste computador (o catálogo é cifrado). `auditoria exportar
<arquivo>` grava um arquivo **novo** (nunca sobrescreve) com uma linha
JSON por evento e um cabeçalho (`pathsRedacted`); por padrão caminhos
de disco (`C:\…`), de rede (`\\servidor\…`) e endereços (`https://`,
`sftp://`, `s3://`, `usuario@servidor`) viram `<caminho>`/`<endereço>`
— sobra marcador a mais, nunca caminho a menos. `--com-caminhos` inclui
tudo (decisão 8). Detalhes de auditoria nunca têm senha, chave nem
conteúdo; alertas guardam só contagens no resumo e caminhos relativos
nas evidências.

## 10. Revisão

Antes do lançamento, realizar revisão criptográfica e teste de invasão
por profissional independente. Documentar dependências, CVEs, licenças e
processo de resposta a incidentes.
