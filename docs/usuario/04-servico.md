# 4. O serviço do Windows

## Para que serve

O **serviço** é a parte do PANDA BACKUP que roda em segundo plano no
Windows. Com ele:

- o backup a cada alteração (monitor contínuo) continua com a janela do
  programa fechada e até sem ninguém conectado no Windows;
- as **tarefas automáticas** rodam sozinhas: enviar às cópias, conferir
  as cópias, verificar o repositório e, se você ligar, aplicar a
  retenção (capítulo 6);
- os repositórios ficam **protegidos**: só o serviço grava neles. Um
  programa malicioso rodando com o seu usuário não consegue apagá-los.

O serviço roda numa conta própria do Windows, que **não** é
administradora.

Tudo sobre o serviço fica em **Configurações > Serviço**. A aba mostra o
estado: **Rodando**, **Parado** ou **Não instalado**.

## Ações que pedem administrador

As ações desta aba reduzem ou mudam a proteção dos backups. Por isso:

1. A tela explica o que vai acontecer e pergunta antes.
2. O Windows pede a confirmação de um administrador.
3. Se você recusar no Windows, nada é feito.

Outras ações que deixam os backups menos protegidos também pedem
administrador depois que eles foram entregues ao serviço (por exemplo,
trocar a senha, mudar a retenção ou deixar uma tarefa automática menos
frequente). A tela avisa com a janela **Precisa de administrador**.

## Instalar o serviço

Se você respondeu **Sim** na instalação, o serviço já está instalado.
Senão:

1. Abra **Configurações > Serviço**.
2. Clique em **Instalar o serviço…**.
3. Leia a explicação e clique em **Instalar (pede administrador)**.
4. Confirme no Windows.
5. Aparece: "Serviço instalado e rodando. Próximo passo: entregar os seus
   backups a ele."

Instalar não mexe nos seus backups.

## Entregar os backups ao serviço

Este é o passo que liga o backup automático e a proteção. O programa
chama isso de **entregar os backups ao serviço**.

Antes de entregar, confira:

- o serviço está **Rodando**;
- você já criou o repositório e cadastrou as pastas (capítulo 2);
- os discos dos repositórios estão ligados;
- os repositórios **não** estão em pasta de rede;
- nas pastas monitoradas, a chave do repositório está **lembrada neste
  computador** (a caixa que vem marcada ao criar o repositório; também
  em **Configurações > Senha > Lembrar neste computador**);
- nenhum monitor está rodando pela linha de comando.

Para entregar:

1. Abra **Configurações > Serviço**.
2. Clique em **Entregar os backups ao serviço…**.
3. Leia a explicação e clique em **Entregar (pede administrador)**.
4. Confirme no Windows. **O administrador que confirma precisa ser você**
   (o seu próprio usuário do Windows).
5. Aparece: "Pronto: os repositórios agora são do serviço."

Depois disso:

- só o serviço grava nos repositórios;
- você continua vendo, explorando e restaurando tudo pela janela, como
  antes;
- a aba **Serviço** mostra desde quando os backups são do serviço.

## Devolver os backups ao seu usuário

Devolver desfaz a entrega. Use, por exemplo, antes de desinstalar o
programa.

1. Abra **Configurações > Serviço**.
2. Clique em **Devolver ao meu usuário…**.
3. Leia o aviso e clique em **Devolver (pede administrador)**.
4. Confirme no Windows.

> **Importante:** devolver **tira a proteção** contra programas que rodam
> com o seu usuário, e o backup automático para. Nada é apagado: os
> backups feitos pelo serviço continuam no repositório. Eles aparecem na
> janela depois da próxima operação que abrir o repositório (por exemplo,
> explorar um backup ou fazer um backup).

## Desinstalar o serviço

1. Se os backups estão entregues ao serviço, **devolva antes** (seção
   anterior). Enquanto estiverem entregues, o botão **Desinstalar…** fica
   desligado.
2. Clique em **Desinstalar…** e depois em **Desinstalar (pede
   administrador)**.
3. Confirme no Windows.

O serviço é parado e removido. **Nada é apagado**: catálogo, chaves e
repositórios ficam. As tarefas automáticas param.

## Cópia de sombra (arquivos em uso)

Alguns programas deixam os arquivos abertos o tempo todo (por exemplo, o
Outlook e programas com banco de dados). Sem ajuda, esses arquivos não
entram no backup e aparecem como "não copiados".

A **cópia de sombra** é um recurso do Windows que deixa o backup ler esses
arquivos, todos do mesmo instante. Ela vem **desligada**.

1. Abra **Configurações > Serviço**. O quadro **Cópia de sombra (arquivos
   em uso)** aparece quando o serviço está instalado.
2. Clique em **Ligar…** e depois em **Ligar (pede administrador)**.
3. Confirme no Windows. O serviço reinicia.

Ao ligar, a conta do serviço entra no grupo "Operadores de Backup" do
Windows, só o que a cópia de sombra exige. Ela continua sem poder gravar
por cima dos seus arquivos. Para desligar, use **Desligar…** no mesmo
quadro.

## Tarefas automáticas

Em **Configurações > Tarefas automáticas** você vê cada tarefa, de quanto
em quanto tempo ela roda e como foi a última vez:

- **Enviar às cópias**: leva os backups novos para cada destino. Também
  roda logo depois de cada backup.
- **Conferir as cópias**: relê cada arquivo das cópias e confere se estão
  inteiros, sem precisar da senha.
- **Conferência completa das cópias**: abre as cópias em pasta e decifra
  tudo (precisa da chave lembrada).
- **Verificar o repositório**: confere se o repositório está inteiro e
  restaurável.
- **Aplicar a retenção e limpar**: veja o capítulo 6. Vem desligada.

Em cada tarefa:

- **Mudar…** troca o intervalo (de 1 minuto até 366 dias), liga ou
  desliga a tarefa.
- **Rodar agora** roda na hora, com barra de progresso.

O resultado da última vez aparece como **Tudo certo**, **Encontrou
problema**, **Não conseguiu rodar**, **Esperando** ou **Só prévia**.

As tarefas só rodam sozinhas pelo serviço, depois da entrega. Sem ele,
use **Rodar agora**.

## O ícone da bandeja

Depois que os backups são entregues ao serviço, um ícone do PANDA BACKUP
aparece na **bandeja** do Windows (a área perto do relógio) quando você
entra no Windows.

- Passe o mouse sobre o ícone para ver o estado: **PANDA BACKUP: tudo
  certo**, **PANDA BACKUP: precisa de atenção** ou **PANDA BACKUP:
  ALERTA**.
- Quando surge uma situação nova (por exemplo, uma cópia sem envio há
  dias ou um alerta de segurança), o Windows mostra uma notificação, uma
  vez.
- Dê dois cliques no ícone, ou clique com o botão direito e escolha
  **Status**, para ver o resumo.
- **Sair** fecha o ícone. Ele volta no próximo login.

O ícone só informa: ele não tem nenhuma ação que mexa nos backups. Para
ver detalhes e decidir, abra o programa.

O ícone também ajuda o serviço: as cópias em pasta (disco externo,
pendrive) e em servidor SFTP com chave SSH são gravadas **como você**, e o
serviço só consegue fazer isso se você esteve conectado no Windows nos
últimos minutos. Sem isso, o envio automático para esses destinos espera.

## Pela linha de comando (alternativa avançada)

Num PowerShell aberto **como administrador**:

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" agente status
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" agente adotar
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" agente devolver
```

`agente adotar` entrega os backups ao serviço; `agente devolver` devolve.
