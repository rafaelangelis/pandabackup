# 3. Restaurar

Restaurar é trazer de volta arquivos guardados num backup.

> **Importante:** restaurar **sempre cria uma pasta nova**. O programa
> nunca grava por cima dos seus arquivos atuais nem de uma pasta que já
> existe. Depois de conferir os arquivos restaurados, você mesmo copia o
> que quiser para o lugar original.

## A tela Restaurar

No menu da esquerda, clique em **Restaurar**. Se você tem mais de um
repositório, escolha qual no campo **Repositório**, no alto.

A tela tem três abas:

- **Linha do tempo**: a lista dos backups de uma pasta, do mais novo para
  o mais antigo, com um resumo do que mudou em cada um (por exemplo,
  "3 novos · 1 alterado").
- **Explorar um backup**: abre um backup como se fosse uma pasta do
  Windows, para você escolher o que restaurar.
- **Arquivos excluídos**: arquivos que existiam e foram apagados, com a
  última versão guardada de cada um.

Se o repositório não tiver a senha lembrada neste computador, a senha é
pedida uma vez e fica na memória só enquanto a tela está aberta.

## Restaurar um arquivo

1. Abra a aba **Explorar um backup**.
2. Em **Backup de**, escolha a data do backup.
3. Clique nas pastas para entrar nelas. A trilha no alto (por exemplo,
   `Documentos › Contratos`) mostra onde você está; clique num nome da
   trilha para voltar.
4. Na linha do arquivo, clique em **Restaurar**.
5. Siga a [janela Restaurar](#a-janela-restaurar).

### Restaurar uma versão anterior de um arquivo

1. Na aba **Explorar um backup**, na linha do arquivo, clique em
   **Versões**.
2. A janela **Versões do arquivo** mostra cada versão guardada, com
   número, data e tamanho. Uma versão marcada como "não restaurável" tem
   problema e não pode ser restaurada.
3. Clique em **Restaurar esta versão** na versão desejada.
4. Siga a [janela Restaurar](#a-janela-restaurar).

## Restaurar uma pasta

1. Abra a aba **Explorar um backup** e escolha o backup em **Backup de**.
2. Entre na pasta que quer restaurar.
3. Clique em **Restaurar esta pasta**, no alto.
4. Siga a [janela Restaurar](#a-janela-restaurar).

## Restaurar tudo

Há dois caminhos:

- Na aba **Linha do tempo**, escolha o backup na lista e clique em
  **Restaurar tudo** na linha dele. (O botão **Explorar** abre esse mesmo
  backup na outra aba.)
- Na aba **Explorar um backup**, sem entrar em nenhuma pasta, clique em
  **Restaurar tudo**.

## Restaurar um arquivo apagado

1. Abra a aba **Arquivos excluídos**.
2. Os arquivos aparecem agrupados pela pasta de origem, com a data em que
   sumiram e a última versão guardada.
3. Clique em **Restaurar** na linha do arquivo.
4. Siga a [janela Restaurar](#a-janela-restaurar).

Quando são muitos arquivos, a lista mostra só os 500 primeiros. Para
trazer todos de uma vez, explore o backup de **antes** da exclusão e
restaure a pasta inteira.

## A janela Restaurar

A janela é a mesma para tudo. Ela diz, no alto, o que vai ser restaurado.

1. **Onde criar a pasta nova**: clique em **Escolher…** e escolha onde a
   pasta restaurada vai ser criada (é aqui que você "restaura em outro
   lugar").
2. **Nome da pasta nova**: o programa sugere algo como
   `Restaurado 2026-12-09 14h05`. Você pode trocar. Se o nome tiver um
   caractere que o Windows não aceita (`\ / : * ? " < > |`) ou terminar
   com ponto ou espaço, a janela avisa na hora.
3. **Restaurar de** (só aparece se você tem destinos): deixe em
   **Repositório original**. Escolha uma **Cópia** só quando o
   repositório original se perdeu ou está danificado. O conteúdo é
   conferido do mesmo jeito.
   - Se a cópia estiver num **servidor SFTP** ou num **bucket S3**,
     escolha também a **Pasta local para baixar a cópia do servidor**
     (uma pasta vazia, com espaço para a cópia inteira). A cópia é
     baixada inteira e conferida antes de restaurar.
4. **Restaurar também as permissões**: veja a seção seguinte. O
   recomendado é deixar **desmarcado**.
5. Confira o caminho final mostrado embaixo ("Vai criar …"). Se essa
   pasta já existir, nada é feito.
6. Clique em **Restaurar**.

Durante a restauração, a barra mostra o progresso. No fim aparece
**Pronto**, com quantos arquivos e pastas foram restaurados e conferidos,
e onde eles estão.

## O que acontece com as permissões

"Permissões" são as regras do Windows sobre quem pode abrir e alterar
cada arquivo.

- **Caixa desmarcada (recomendado):** os arquivos restaurados ficam com
  as permissões da pasta onde foram criados. Você consegue abri-los
  normalmente.
- **Caixa marcada:** cada arquivo volta com as permissões que tinha no
  backup. **Cuidado:** se o backup veio de outro computador ou de outro
  usuário, você pode ficar **sem acesso** aos arquivos restaurados.

A caixa só aparece ao restaurar de um backup (arquivo, pasta ou tudo). Ao
restaurar uma versão pela janela **Versões do arquivo**, as permissões não
são aplicadas.

Mesmo com a caixa marcada, o "dono" do arquivo só é trocado quando o
Windows deixa; senão, o dono fica sendo você. O resultado avisa quando
isso acontece.

## Conferir o resultado

Cada arquivo é conferido pelo programa depois de gravado. Mesmo assim,
olhe a mensagem final com atenção:

- **Pronto: N arquivo(s) e N pasta(s) restaurados e conferidos**: deu
  tudo certo.
- Informações extras que também voltaram: por exemplo, a marca
  "baixado da internet" de alguns arquivos, ou arquivos que tinham dois
  nomes (hard link).
- Um quadro **Atenção** aparece quando:
  - algum item **não estava neste backup** (não foi copiado na época);
  - algum item **veio de uma versão anterior**;
  - algum item voltou **sem as datas, atributos, permissões ou
    informações extras** originais (o conteúdo está certo).

Depois:

1. Abra a pasta restaurada no Explorador de Arquivos.
2. Abra alguns arquivos importantes para ver se estão bons.
3. Só então copie o que precisar para o lugar original.

## Pela linha de comando (alternativa avançada)

Listar os backups de um repositório:

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" snapshot list E:\MeuRepositorio
```

Restaurar um backup inteiro numa pasta nova (troque `<snapshot>` pelo
identificador mostrado na lista):

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" restore E:\MeuRepositorio <snapshot> --to D:\Restaurado
```

Opções úteis do `restore`: `--path "Fotos\2024"` (só esse item),
`--permissoes` (aplica as permissões), `--copia <destino>` (restaura de
uma cópia), `--file <arquivo> --versao <N>` (uma versão de um arquivo).

Restaurar de uma cópia SFTP ou S3, baixando-a antes para uma pasta local
vazia (`<destino>` é o identificador mostrado em `destino listar`):

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" restore E:\MeuRepositorio <snapshot> --to D:\Restaurado --copia <destino> --baixar-em D:\CopiaBaixada
```

Numa cópia S3 com versões, `--em "AAAA-MM-DD HH:MM"` restaura a cópia
como ela era naquela data (por exemplo, antes de um ataque).
