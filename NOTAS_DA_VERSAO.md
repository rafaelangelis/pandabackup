# PANDA BACKUP — notas da versão

## Próxima versão (em desenvolvimento)

- **Formato 4 (em teste)**: pedaços guardados em pacotes de ~16 MiB,
  muito mais rápido para gravar pastas com muitos arquivos pequenos. Por
  enquanto só pela opção escondida `repo init --formato 4`, e um
  repositório nesse formato ainda não pode ser copiado para destinos. O
  aplicativo continua criando repositórios no formato 3.
- **Volta para a 1.0.0-rc.1**: ela não abre repositórios do formato 4 e
  avisa com uma mensagem genérica ("cabeçalho com JSON inválido: unknown
  field `packing`"), não "formato não suportado". Nada é alterado no
  repositório; abra-o de novo com a versão nova.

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
