# 2. O primeiro backup

São quatro passos: criar o repositório, guardar a chave de recuperação,
escolher as pastas e fazer o primeiro backup.

## Antes de começar: onde guardar o repositório

O **repositório** é a pasta cifrada onde os backups ficam. Escolha bem o
lugar:

- **Use outro disco**, diferente do que tem os seus arquivos. Um disco
  externo é uma boa escolha. Se o repositório ficar no mesmo disco dos
  originais e esse disco estragar, você perde os dois de uma vez.
- A pasta precisa estar **vazia** (ou ainda não existir).
- Prefira um disco ligado ao computador. Se você pretende entregar os
  backups ao serviço (capítulo 4), o repositório **não pode** ficar numa
  pasta de rede.

Para ter uma cópia fora do computador também, cadastre depois um
**destino** (capítulo 5).

## Passo 1: criar o repositório

A janela **Novo repositório** começa com o aviso de que a criptografia
ainda não foi auditada por especialistas independentes: mantenha sempre
outra cópia dos seus dados importantes.

1. No menu da esquerda, clique em **Meus backups**.
2. Clique em **Novo repositório** (na primeira vez, o botão também
   aparece como **Criar o primeiro**).
3. Em **Pasta do repositório (vazia)**, clique em **Escolher…** e escolha
   a pasta.
4. Em **Senha**, digite uma senha com **pelo menos 10 caracteres**.
5. Em **Repita a senha**, digite a mesma senha.
6. Veja a caixa **Lembrar a chave neste computador**. Ela já vem marcada.
   - **Marcada:** o computador guarda a chave, protegida pelo Windows na
     sua conta. Os backups automáticos funcionam sem pedir a senha.
   - **Desmarcada:** a senha é pedida em cada operação, e os backups
     automáticos não conseguem rodar.

   Para o backup automático, deixe marcada.
7. Clique em **Criar repositório** e espere.

> **Importante:** guarde a senha num lugar seguro. Sem a senha (ou sem a
> chave de recuperação do passo 2), **ninguém** consegue abrir os backups,
> nem você, nem o suporte.

## Passo 2: guardar a chave de recuperação

Logo depois, aparece a janela **Chave de recuperação**, com um código
longo.

- Se você esquecer a senha, **só esta chave** abre o repositório.
- Ela aparece **uma única vez**. Depois que você fechar a janela, o
  programa não mostra de novo.

Faça assim:

1. Anote a chave no papel, com calma, conferindo letra por letra. Ou
   guarde num gerenciador de senhas.
2. Guarde o papel **longe deste computador** (por exemplo, junto com
   documentos importantes). Se o computador for roubado ou queimar, a
   chave precisa continuar com você.
3. Marque **Guardei a chave de recuperação em lugar seguro**.
4. Clique em **Concluir**.

> **Importante:** não guarde a chave de recuperação num arquivo dentro do
> próprio computador nem dentro do disco do repositório. Se perder esse
> computador ou esse disco, você perde a chave junto.

## Passo 3: escolher as pastas

Agora o repositório aparece em **Meus backups**. Há dois jeitos de fazer
backup de uma pasta:

- **Monitorar pasta:** a pasta fica cadastrada para backup a cada
  alteração (o "monitor contínuo"). É o jeito recomendado para as pastas
  do dia a dia.
- **Backup de uma pasta…:** faz um backup só uma vez, de uma pasta
  qualquer, sem cadastrar.

Para cadastrar uma pasta:

1. No quadro do repositório, clique em **Monitorar pasta**.
2. Escolha a pasta (tudo o que estiver dentro dela entra no backup).
3. A pasta aparece na lista, com um destes estados:
   - **Monitorando**: tudo certo.
   - **Pausada**: o backup automático dessa pasta está parado. As
     alterações continuam sendo anotadas numa fila e entram no backup
     quando você retomar.
   - **Parada**: a pasta não está sendo acompanhada.
   - **Indisponível**: o programa não encontra a pasta (por exemplo, o
     disco foi desligado).
   - **Disco trocado**: no lugar da pasta há outro disco, diferente do
     que foi cadastrado.

Repita para cada pasta que você quer proteger.

### Como o backup a cada alteração funciona

O monitor contínuo é feito pelo **serviço do Windows**, depois que você
entrega os backups a ele (capítulo 4: **Configurações > Serviço >
Entregar os backups ao serviço…**). A partir daí, cada alteração nas
pastas cadastradas vira um backup novo, mesmo com a janela fechada.

Enquanto os backups não forem entregues ao serviço, faça os backups com o
botão **Backup agora** (passo 4).

> **Para técnicos:** sem o serviço, o monitor também pode rodar pela
> linha de comando, enquanto a janela do terminal estiver aberta (Ctrl+C
> para parar):
>
> ```powershell
> & "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" monitor run
> ```

## Passo 4: fazer o primeiro backup

1. Em **Meus backups**, na linha da pasta, clique em **Backup agora**.
2. A barra de progresso mostra o andamento. No primeiro backup, tudo é
   copiado, então ele demora mais. Os seguintes guardam só o que mudou.
3. Se a senha não estiver lembrada neste computador, aparece a janela
   **Senha do repositório**. Digite a senha e clique em **Continuar**.
4. No fim aparece a mensagem **Backup concluído e confirmado**. Só
   aparece essa mensagem quando o backup foi gravado por inteiro.

## Conferir no Painel

Clique em **Painel**. Os quadros mostram:

- **Serviço**: se o serviço está rodando, parado ou não instalado.
- **Pastas monitoradas**: quantas pastas estão cadastradas.
- **Último backup confirmado**: há quanto tempo foi o último backup
  completo.
- **Versões guardadas**: quantos backups existem.
- **Fila local**: alterações que o programa já viu e que ainda não
  entraram num backup.
- **Cópias desatualizadas**: destinos que ainda não receberam os backups
  mais novos.
- **Alertas de segurança**: suspeitas de ransomware (capítulo 6).

Passe o mouse sobre um quadro para ver como ele é calculado.

Em **Tamanho e economia**, o botão **Medir economia** calcula quanto
espaço os backups ocupam e quanto foi economizado com a deduplicação e a
compressão (mostradas separadas). A medição pode levar alguns segundos.

## Pausar, retomar e parar de monitorar

Em **Meus backups**, na linha de cada pasta:

- **Pausar**: para o backup automático dessa pasta. As alterações ficam
  na fila.
- **Retomar**: volta a fazer backup. As alterações da fila entram no
  próximo backup.
- Ícone da **lixeira**: **Parar de monitorar**. A pasta deixa de ter
  backup automático. **Nenhum backup já feito é apagado.**

## Arquivos que não entram no backup

Alguns arquivos podem ficar de fora de um backup, por exemplo arquivos
que outro programa está usando naquele momento. O programa não esconde
isso: ao explorar um backup (capítulo 3), cada pasta mostra os itens que
**não** foram copiados e o motivo. Para copiar arquivos em uso, veja a
**cópia de sombra** no capítulo 4.
