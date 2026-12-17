# PANDA BACKUP — notas da versão

## 1.0.0

Primeira versão final. Os mesmos formatos e correções da 1.0.0-rc.3:
os repositórios e o catálogo das versões candidatas continuam como
estão. Para atualizar, basta rodar o instalador novo por cima.

### O que muda em relação à rc.3

- Instalador: as mensagens de "o PANDA BACKUP está aberto" foram
  reescritas em português correto, e não aparece mais, durante a cópia,
  o texto em inglês "Size:… Files:… Folders:".

### Importante

- **O instalador não tem assinatura digital.** O Windows mostra o aviso
  "o Windows protegeu o computador" / "editor desconhecido"; clique em
  "Mais informações" e "Executar assim mesmo". Para conferir que o
  arquivo é o original, compare o SHA-256 dele com o publicado na página
  da versão no GitHub.
- A criptografia dos repositórios ainda não passou por revisão de
  segurança independente (só revisão interna e testes). O aviso continua
  na janela e na linha de comando: não guarde dados importantes **só**
  num repositório cifrado; mantenha outra cópia.

## 1.0.0-rc.3 (versão candidata)

Terceira versão candidata, só com correções. Nenhum formato muda: os
repositórios e o catálogo da rc.2 continuam como estão. Para atualizar,
basta rodar o instalador novo por cima.

### Correção: Windows sem o Visual C++ Redistributable

- Na 1.0.0-rc.1 e na rc.2, num Windows sem o "Microsoft Visual C++
  Redistributable" (comum em computador novo), o instalador terminava com
  "O serviço de backup não ficou pronto", o ícone da bandeja não abria e as
  partes da janela que usam a linha de comando falhavam. Agora tudo o que
  o programa precisa vai dentro dele. Quem já instalou a rc.2 pode
  contornar instalando o "Visual C++ Redistributable x64" da Microsoft e
  reinstalando o PANDA BACKUP.

### Correções da revisão interna da criptografia (2026-12-11)

- Um arquivo de pacote montado de propósito na pasta do repositório (ou
  numa cópia remota) podia fechar o programa ao ser conferido. Agora é
  recusado como pacote inválido.
- A limpeza do formato 4 podia apagar o único pacote com a cópia boa de um
  pedaço quando a outra cópia estava estragada. Agora a outra cópia é
  conferida com a chave antes.
- A entrega dos repositórios ao serviço só aceita pastas que sejam
  repositórios do PANDA BACKUP iguais aos registrados, e nunca pastas do
  sistema.
- A recusa de "repositório rebaixado para sem cifra" também olha objetos,
  pacotes e índices.
- A auditoria de nonces ficou mais rigorosa.

## 1.0.0-rc.2 (versão candidata)

Segunda versão candidata. Muda o jeito de guardar os dados dos
repositórios **novos**; os que já existem continuam como estão.

### Novidades

- **Formato 4 (pacotes) é o padrão dos repositórios novos**: os pedaços
  são guardados em pacotes de ~16 MiB em vez de um arquivo cada. O
  primeiro backup de uma pasta com muitos arquivos pequenos ficou muito
  mais rápido (medido na CI com 100 000 arquivos: de 25 minutos para 26
  segundos); verificação completa e backups seguintes, cerca de 2 a 3
  vezes mais rápidos. A restauração quase não muda.
- **Limpeza reempacota**: quando um pacote fica com pelo menos 1/4 sem
  uso, a limpeza copia o que ainda é usado para um pacote novo e apaga o
  antigo. O espaço liberado mostrado já desconta o pacote novo.
- **Cópias com pacotes**: pasta, disco externo, rede, SFTP e S3 (inclusive
  imutável). As cópias continuam só acrescentando: os pacotes antigos
  ficam nelas.
- **Refazer o índice**: se um arquivo do índice do repositório for
  danificado, a limpeza para e o aplicativo oferece "Refazer o índice",
  que lê cada pacote e regrava o índice.

### Compatibilidade

- Repositórios criados pela 1.0.0-rc.1 ou anteriores (formatos 1, 2 e 3)
  abrem, fazem backup, restauram e vão para destinos como antes, sem
  conversão.
- **Voltar para a 1.0.0-rc.1**: ela não abre repositórios do formato 4 e
  avisa com uma mensagem genérica ("cabeçalho com JSON inválido: unknown
  field `packing`"), não "formato não suportado". Nada é alterado no
  repositório; abra-o de novo com a versão nova.
- A criptografia continua **experimental** (sem revisão independente,
  R45).

## 1.0.0-rc.1 (versão candidata)

Primeira versão candidata. Serve para testar o programa inteiro antes da
versão 1.0.0, **não** para ser a única proteção de dados importantes.

> **Avisos antes de usar**
>
> - A criptografia ainda **não foi auditada** por especialistas
>   independentes (RISKS R45). Mantenha sempre outra cópia dos dados
>   importantes.
> - O instalador **não é assinado** (R125): o Windows mostra o aviso do
>   SmartScreen. Confira o instalador pelo SHA-256 publicado junto
>   (arquivo `.sha256` ao lado do `.exe`):
>   `Get-FileHash ".\PANDA BACKUP_1.0.0-rc.1_x64-setup.exe" -Algorithm SHA256`.
> - Ainda não testados: queda de energia de verdade (R122, só quedas do
>   processo) e as telas do instalador com interface numa máquina limpa
>   (R130, a CI cobre os modos silencioso e passivo).

### O que tem

- **Backup de pastas** com versões, pedaços por conteúdo (só o que mudou
  ocupa espaço), compressão e criptografia (XChaCha20-Poly1305, senha
  com Argon2id, chave de recuperação obrigatória).
- **Monitoramento contínuo** pelo serviço do Windows (vigia de alterações
  e USN Journal), cópia de sombra (VSS) para arquivos em uso, tarefas
  automáticas, alertas de atividade suspeita.
- **Restauração verificada**: tudo é conferido antes de aparecer no
  destino; nada existente é sobrescrito. Versões por arquivo e linha do
  tempo.
- **Cópias em outros lugares**: pasta local, disco removível, pasta de
  rede, servidor SFTP e bucket S3 (com trava de retenção). Recuperação
  num computador novo só com a cópia do servidor (13d).
- **Retenção e coleta de lixo** com período de segurança.
- **Instalador** por máquina, atualização que mantém tudo, desinstalação
  que não apaga backups.
- **Manual do usuário** em `docs/usuario/` e o guia "Perdi o computador".

### Novidades desde a 0.13.0

- Aviso na janela de que a criptografia ainda não foi auditada; pacote
  para revisores em `docs/revisao-criptografia/` (13d).
- "Abrir repositório existente" na janela, por senha ou chave de
  recuperação, de uma pasta, de um servidor SFTP ou de um bucket S3
  (13d).
- **Muitos arquivos pequenos ficaram mais rápidos** (13e, R124): nesta
  máquina de desenvolvimento, backup de 12,0 para 2,8–3,9 ms por arquivo
  e restauração de 7,6 para 2,4 ms por arquivo; no servidor da CI (disco
  mais lento), 100 000 arquivos: backup de 21 para 14 min e restauração
  de 13 para 8 min. A conferência de cada
  arquivo gravado continua; só deixou de reabrir o arquivo (o que fazia
  o antivírus do Windows examiná-lo de novo). Números da CI em
  TESTING.md §24.

### Compatibilidade

- Repositórios e catálogos de versões anteriores abrem sem migração nova
  (formato do repositório e esquema do catálogo iguais aos da 0.13.0).
- Voltar para a versão anterior: `docs/MIGRACAO_E_ROLLBACK.md`.

### Limitações conhecidas

Lista completa e atual em `docs/RISKS.md`. As principais:

- Cada arquivo pequeno ainda custa um flush no disco (R39); agrupar
  arquivos exigiria formato novo.
- O tamanho dos pedaços cifrados fica visível para quem tem acesso ao
  repositório (R43).
- Sem atualização automática: a versão nova é instalada por cima.
