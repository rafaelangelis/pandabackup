# Revisão de segurança para a versão candidata (Fase 13c)

Data: 2026-12-10. Duas partes: (1) estado dos riscos de severidade Alta
do registro (`docs/RISKS.md`); (2) revisão do código sensível, feita
por um revisor independente (agente, só leitura, sem ver as conclusões
anteriores) e **cada achado conferido no código** antes de corrigir.
Não substitui a revisão profissional da criptografia (R45).

## 1. Riscos de severidade Alta

| Risco | Estado para a versão candidata |
|---|---|
| R7 (USN e VSS exigem administrador) | De projeto. USN lido sem administrador (ADR-033); VSS só pelo serviço ou com o processo elevado (ADR-018, ADR-027). Sem ação. |
| R16 (repositório sem criptografia, formatos 1 e 2) | Repositórios novos são formato 3 (cifrado); o formato 2 só sai de uma opção oculta de compatibilidade/teste e o 1 não é mais criado; os antigos continuam legíveis. Sem ação. |
| R44 (senha **e** chave de recuperação perdidas = irrecuperável) | De propósito. Chave conferida ao criar; ensaio de restauração na CI recupera só com a chave (TESTING §22). Sem ação. |
| R45 (criptografia sem revisão profissional) | **Aberto. Bloqueia o uso com dados reais**, pelo próprio registro. A CLI mostra o aviso em toda gravação (`ENCRYPTED_WARNING`); a **janela não mostrava nenhum**. *Correção (13d): a primeira versão deste relatório dizia que o aviso não existia mais em lugar nenhum; a busca usou o texto errado. Só a janela estava sem aviso.* Decisão do usuário (ver §3). |
| R57 (cópia em pasta pode ser apagada por quem tem acesso) | Mitigado pelo destino S3 imutável (Fase 11b); validação na AWS pendente (R89). |
| R79 (malware com os direitos do usuário) | Mitigado pela entrega ao serviço (ADR-025). Os achados 1 e 2 abaixo **quebravam** essa mitigação: corrigidos. |
| R97 (serviço lê tudo) | De projeto. Achado 3 abaixo (pipe) corrigido; o resto da superfície conferido sem problema. |

## 2. Revisão do código sensível

Áreas: segredos (senhas, chave de recuperação, chave mestra, senhas de
destinos), canal com o serviço (pipe) e canal janela→CLI elevada,
instalador e atualização do serviço, restauração (caminhos vindos do
manifest) e blocos `unsafe`.

### Achados e correções

| # | Sev. | Achado (conferido) | Correção |
|---|---|---|---|
| 1 | **Alta** | Entregar/devolver os backups ao serviço trocava as permissões com `TreeSetNamedSecurityInfoW`, que trabalha por nome e segue junções. Um programa do usuário trocava a pasta do repositório por uma junção para `C:\Windows\System32`: na entrega (administrador) o System32 ficava só para o serviço; na devolução, o **usuário virava dono** do System32 (caminho para SYSTEM). Também valia renomeando um repositório já entregue e pondo a junção no lugar. | `panda_fs_windows::tree_acl`: abre sem seguir links; recusa topo que seja link ou cujo caminho final (do handle) não seja o pedido (link num ancestral, `subst`); cada pasta fica aberta sem compartilhar exclusão enquanto é percorrida; lista pelo handle; grava pelo handle (`SetKernelObjectSecurity`, sem propagação por nome); links internos recebem a segurança no próprio link e não são seguidos; arquivos com mais de um nome não são tocados (aviso). Testes com junção no topo, num ancestral, dentro da árvore e hard link. |
| 2 | **Alta** | `%ProgramData%\PandaBackup` criada **antes** da instalação por um usuário comum continuava dele (dono tem direito de mudar as permissões): ele lia o estado do serviço e podia se pôr como dono da entrega; se fosse uma junção, o instalador trocava as permissões do destino. | A instalação recusa a pasta de dados que seja link ou cujo dono não seja Administradores, SYSTEM, TrustedInstaller ou o próprio administrador que instala (nada é apagado; a mensagem diz o que conferir); o dono de tudo dentro dela passa a ser Administradores. |
| 3 | Média | Qualquer usuário autenticado da máquina ocupava as 8 vagas do pipe do serviço (conectar e não mandar nada; ou não ler a resposta, prendendo a thread em `FlushFileBuffers`): o dono recebia "ocupado" até o serviço reiniciar. | Prazo de 10 s para o primeiro pedido; 8 vagas **por sessão do Windows** (outro usuário logado não ocupa as do dono), teto de 64 conexões vivas; a vaga é liberada antes de esperar o cliente ler; a espera pela leitura tem limite de 30 s (`CancelSynchronousIo`). |
| 4 | Baixa | A CLI elevada pelo UAC herda o ambiente do usuário (`HKCU\Environment`): `PANDA_AGENTE_FILHO=1` ligava o modo "filho do serviço" (instalação do serviço recusada) e fazia a CLI fechar um handle qualquer como se fosse o token do cliente. | O modo filho só vale numa conta de serviço (SID S-1-5-80-…); fora dela as variáveis são ignoradas. Resta R132. |
| 5 | Baixa | Um pedido ao serviço podia levar `--canal…` (uso interno da janela) e ligar a entrada e a saída do processo do serviço a um pipe do cliente. Sem ganho de privilégio hoje. | `--canal`, `--canal-pid`, `--canal-usuario` recusados nos pedidos ao serviço (como `--data-dir` e `--local`). |
| 6 | Baixa | Cópias de segredos sem zerar evitáveis: a resposta secreta no serviço era copiada com a capacidade exata e realocada ao receber a quebra de linha. | Capacidade reservada antes; nenhuma realocação. As demais cópias (buffer da entrada padrão, buffers do `serde_json`, chave de recuperação mostrada pelo serviço) ficam em R133. |
| 7 | Baixa | A restauração montava caminhos Win32 sem `\\?\` quando curtos: um nome `CON` no manifest gravava no console e a releitura **travava** esperando o teclado; `NUL` "restaurava" para lugar nenhum; `x.` e `x` colidiam. | Toda a árvore restaurada usa caminhos `\\?\`: esses nomes viram arquivos comuns. Teste com `CON`, `nul.txt`, `COM1`, `aux`, `fim.`, `fim `. |
| 8 | Baixa | A bandeja recebia um ponteiro (`Box<Poll>`) no parâmetro de uma mensagem de janela: outro programa da mesma sessão podia postar a mensagem com um ponteiro qualquer (queda ou comportamento indefinido). | A mensagem só avisa; o resultado fica numa área própria da bandeja; mensagem sem resultado é ignorada. |

### Conferido sem problema

- **Segredos**: `Debug` oculto em todos os tipos com segredo (inclusive
  `Zeroizing`); nenhum segredo por argumento (entrada padrão, console sem
  eco, janela pela entrada); credenciais no endereço de SFTP/S3
  recusadas; parâmetros do Argon2 validados antes de derivar; tags
  conferidas pela biblioteca; AAD liga slot e keyset ao repositório;
  DPAPI com entropia e buffer do sistema zerado; log do serviço só com o
  verbo.
- **Pipes**: `PIPE_REJECT_REMOTE_CLIENTS`, primeira instância exclusiva,
  DACL sem direito de criar instância; cliente confere o PID do serviço
  antes de mandar algo; identidade pelo token; quadros e argumentos
  limitados; marca aleatória nas linhas de controle; canal da janela com
  nível identificação, PID conferido dos dois lados e mesmo SID.
- **Instalador e atualização**: pastas do sistema por *known folders*;
  caminho do serviço, comando da bandeja e chamadas do NSIS entre aspas;
  instalação por máquina; versão anterior recusada; troca dos
  executáveis com volta numa pasta só de administradores.
- **Restauração**: `..`, separadores e `:` recusados nos nomes e
  fluxos; hard link só para o que acabou de ser restaurado; pasta parcial
  com nome aleatório, cada pasta conferida contra reparse point,
  `create_new`, publicação sem substituir, tudo como o usuário.
- **`unsafe`**: sem bug de memória achado nos módulos de
  `panda-fs-windows` (pipe, token, svc, dirs, console, netuse, elevate,
  wide, usn, watch, ntfs, reparse, acl, authz, atomic, vss); fora dele,
  DPAPI e `sqlite3_key_v2` corretos. Vazamento sem impacto de segurança
  em `vss.rs` (falha de `wait_async`) anotado.

## 3. Decisões para o usuário

1. **R45**: a criptografia nunca passou por revisão profissional, e o
   próprio registro diz que ela é necessária antes de dados reais. Para
   uma 1.0: contratar a revisão antes, ou publicar a versão candidata
   com aviso claro (no manual e na primeira tela) de que ela ainda não
   aconteceu.
2. **Recuperação sem a janela**: abrir um repositório que já existe
   (computador novo) e recuperar só de uma cópia SFTP/S3 sem o cadastro
   do computador antigo ainda exigem linha de comando ou programa de
   terceiros (R134, R135; resolvidos na 13d, ADR-037).
