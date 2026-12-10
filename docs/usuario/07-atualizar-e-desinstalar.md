# 7. Atualizar e desinstalar

## Que versão eu tenho?

Abra **Aparência**. No quadro **Sobre**, aparece a **Versão**. A versão
também aparece embaixo do menu da esquerda.

## Atualizar

O programa **não se atualiza sozinho** e não consulta nenhum servidor pela
internet. Para atualizar:

1. Baixe o instalador da versão nova e o arquivo `.sha256` dele.
2. **Confira a impressão digital** do instalador, como no capítulo
   [Instalar](01-instalar.md#conferir-o-instalador-sha-256).
3. Feche a janela do PANDA BACKUP.
4. Rode o instalador novo e siga as telas, como na primeira instalação.
   O Windows pede administrador.

O que acontece:

- os seus dados **não mudam**: backups, catálogo, chaves e configurações
  continuam onde estão;
- se o serviço está instalado, ele é atualizado também: o instalador para
  o serviço, troca os arquivos e o inicia de novo. Se o serviço novo não
  voltar a rodar, a versão anterior do serviço é devolvida
  automaticamente;
- o ícone da bandeja que estiver aberto continua na versão anterior até
  você sair e entrar de novo no Windows.

Na primeira vez que a versão nova abre, o catálogo pode ser atualizado
para o formato novo. Antes disso, o programa guarda uma cópia do catálogo
antigo.

### Versão mais antiga por cima: recusada

Se você rodar o instalador de uma versão **mais antiga** do que a
instalada, ele mostra:

> Já está instalada uma versão mais nova do PANDA BACKUP (…) do que esta
> (…). Instalar uma versão anterior por cima não é permitido: o catálogo
> pode já ter sido atualizado para a versão nova.

Isso protege o seu catálogo. Use sempre a versão mais nova.

## Desinstalar

Desinstale pelo Windows: **Configurações do Windows > Aplicativos**,
procure **PANDA BACKUP** e clique em **Desinstalar**.

> **Importante:** desinstalar **nunca apaga** os seus backups, o
> catálogo, as chaves nem as configurações.

### Se os backups estão entregues ao serviço

Enquanto os backups estiverem entregues ao serviço, a desinstalação é
**cancelada sem remover nada**, e uma janela explica o que fazer. Isso
evita que os repositórios fiquem presos a uma conta do Windows que deixou
de existir.

Faça assim:

1. Abra o PANDA BACKUP.
2. Vá em **Configurações > Serviço** e clique em **Devolver ao meu
   usuário…** (capítulo 4).
3. Confirme no Windows.
4. Agora desinstale normalmente.

### A caixa "Apagar também o cache da janela"

O desinstalador pode mostrar a caixa **Apagar também o cache da janela do
aplicativo**. Ela apaga só arquivos temporários da janela do programa.
Backups, catálogo, chaves e configurações **nunca** são apagados, com ou
sem a caixa marcada.

### No fim

Uma janela avisa que nada dos seus dados foi apagado e diz onde eles
ficaram. **Instalar de novo retoma de onde parou.**

## Onde os dados ficam

| O quê | Onde |
|---|---|
| O programa | `C:\Program Files\PANDA BACKUP` |
| A cópia do programa usada pelo serviço | `C:\Program Files\PandaBackup` |
| Catálogo, chaves lembradas, configurações e registros (logs) do seu usuário | `%LOCALAPPDATA%\PandaBackup` |
| Dados do serviço (depois da entrega dos backups) | `%ProgramData%\PandaBackup` |
| Os backups (repositórios) | nas pastas que **você** escolheu ao criar cada repositório |
| As cópias | nos destinos que você cadastrou |

Para abrir uma pasta com `%` no nome, cole o caminho na barra de endereço
do Explorador de Arquivos (por exemplo, `%LOCALAPPDATA%\PandaBackup`) e
aperte Enter. A tela **Aparência > Sobre** também mostra o caminho dos
dados e dos registros.

> **Importante:** não apague essas pastas à mão. O catálogo e as chaves
> lembradas só funcionam neste computador e neste usuário do Windows; os
> backups de verdade estão nos repositórios. Se um dia o catálogo se
> perder, os backups continuam no repositório e podem ser trazidos de
> volta (veja [Perdi o computador](perdi-o-computador.md)).
