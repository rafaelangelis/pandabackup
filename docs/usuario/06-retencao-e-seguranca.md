# 6. Retenção e segurança

## Quanto tempo os backups ficam (retenção)

**Retenção** são as regras que dizem quais backups antigos guardar e quais
podem sair, para o repositório não crescer para sempre.

> **Sem regras, nenhum backup é removido.** O repositório só cresce. Isso
> é seguro, mas um dia o disco enche.

Tudo fica em **Configurações > Retenção e limpeza**. Se você tem mais de
um repositório, escolha qual no campo **Repositório**, no alto.

### Como funciona: nada some de uma vez

Um backup só sai do repositório depois de passar por estas etapas:

1. **Regras**: você diz o que manter.
2. **Prévia**: o programa mostra o que ficaria e o que sairia. Nada muda.
3. **Marca**: os backups que as regras não mantêm são **marcados**. Eles
   **continuam restauráveis**, e a marca pode ser desfeita.
4. **Período de segurança**: um prazo (7 dias, se você não mudar) para
   perceber um engano.
5. **Limpeza**: só depois do prazo, e só quando você pedir, os marcados
   são apagados de vez.

O **backup mais recente de cada pasta fica sempre**, qualquer que seja a
regra.

### Definir as regras

1. Clique em **Definir regras…** (ou **Mudar as regras…**).
2. Preencha só o que quiser usar; deixe o resto em branco:
   - **Os últimos** (backups)
   - **Tudo dos últimos** (dias)
   - **Um por dia, de** (dias)
   - **Um por semana, de** (semanas)
   - **Um por mês, de** (meses)
   - **Um por ano, de** (anos)
   - **Período de segurança** (dias, de 1 a 3650)
3. Se não souber o que escolher, clique em **Usar a sugestão**: um por
   dia de 7 dias, um por semana de 4 semanas, um por mês de 12 meses e um
   por ano de 2 anos.
4. Clique em **Salvar**.

Cada regra vale para cada pasta de origem, separadamente. Um backup fica
se **qualquer** regra o mantiver. Salvar não marca nem apaga nada.

### Ver a prévia e marcar

1. Clique em **Ver prévia…**.
2. A janela **Prévia da retenção** mostra uma tabela com cada backup,
   a pasta, se ele **Fica** ou **Sai** e o porquê, e quanto espaço volta
   depois da limpeza.
3. Se concordar, clique em **Marcar para remoção…** e confirme.

Os marcados aparecem no quadro **Marcados para remoção**, com a data a
partir da qual a limpeza pode apagá-los. Para salvar um deles, clique em
**Desfazer a marca**.

### Limpar

1. Clique em **Limpar agora…**.
2. A janela **Limpeza** mostra quantos backups seriam apagados e quanto
   espaço volta. Os marcados ainda dentro do período de segurança ficam.
   A limpeza também apaga sobras de backups interrompidos.
3. Clique em **Apagar…**.
4. Leia o aviso **Apagar definitivamente**. Isso **não tem volta**: os
   backups apagados deixam de poder ser restaurados deste repositório.
5. Clique em **Apagar**.

A limpeza **não mexe nas cópias** dos destinos. O que saiu do repositório
continua na cópia e pode ser restaurado de lá.

Nos repositórios criados a partir da versão 1.0.0-rc.2, os dados ficam em
pacotes. Quando parte de um pacote deixa de ser usada, a limpeza copia o
que ainda é usado para um pacote novo e apaga o antigo; o espaço que ela
mostra como liberado já desconta o pacote novo.

Se aparecer a mensagem de que o **índice do repositório** precisa ser
refeito, clique em **Refazer o índice**. O aplicativo lê cada pacote e
grava o índice de novo; nada é apagado. Depois, faça a limpeza outra vez.

### Retenção automática

Em **Configurações > Tarefas automáticas**, a tarefa **Aplicar a retenção
e limpar** faz isso sozinha, pelo serviço. Ela vem **desligada**. Para
ligar, você precisa ter regras definidas, e o Windows pede administrador
quando os backups estão entregues ao serviço. A **primeira** rodada
automática é só uma prévia: nada é marcado nem apagado.

## Avisos de possível ransomware

**Ransomware** é um programa malicioso que embaralha (cifra) os seus
arquivos e pede dinheiro para devolvê-los.

A cada backup automático das pastas monitoradas, o PANDA BACKUP olha os
arquivos que mudaram e procura sinais de ransomware: arquivos que viram
conteúdo embaralhado, extensões novas aparecendo em massa e o mesmo
"bilhete" em várias pastas. Ele também percebe quando arquivos do
**repositório** mudam ou somem por fora do programa.

> **Importante:** essa detecção é um alarme por suspeita. Ela **não** é um
> antivírus, pode dar alarme falso e pode deixar passar um ataque lento.
> Mantenha um antivírus e uma cópia fora do computador (capítulo 5).

### Onde o aviso aparece

- No **Painel**, num quadro vermelho no alto, com o link **Ver e
  decidir**, e no quadro **Alertas de segurança**.
- No ícone da bandeja (**PANDA BACKUP: ALERTA**) e numa notificação do
  Windows, se os backups estão entregues ao serviço.
- Na tela **Segurança**.

### O que o programa já fez sozinho

Quando há suspeita numa pasta:

- o backup daquele momento é **guardado** (nada se perde) e marcado como
  suspeito;
- a pasta é **pausada**: as alterações vão para a fila, sem virar backup;
- as **exclusões do repositório são congeladas**: nenhuma retenção, marca
  ou limpeza roda, para nenhum backup antigo sumir;
- **nada é apagado**. Os backups de antes continuam guardados.

### O que fazer

1. Abra a tela **Segurança**. O cartão vermelho mostra o título
   ("Atividade suspeita em …" ou "Repositório alterado: …"), quando foi,
   os motivos e quantos arquivos pareciam suspeitos.
2. Clique em **Ver os exemplos** para ver quais arquivos chamaram a
   atenção. Abra alguns deles no computador.
3. Decida:

   **Foi você** (por exemplo, você compactou, cifrou ou converteu muitos
   arquivos de propósito):

   1. Clique em **Foi eu…** e depois em **Sim, foi eu**.
   2. Digite a senha do repositório, se pedida.
   3. A pasta volta a ser monitorada e as exclusões descongelam (se não
      houver outro alerta).

   **É ataque** (os arquivos estão estragados, ou você não sabe o que
   aconteceu):

   1. Se possível, peça ajuda a um técnico de confiança para limpar o
      computador antes de continuar.
   2. Clique em **É ataque…**, digite o nome da pasta para confirmar e
      clique em **Confirmar o ataque**. Os backups suspeitos ficam
      guardados para sempre, como prova, e a pasta continua pausada.
   3. Clique em **Restaurar a versão de antes…**. A tela **Restaurar**
      abre no último backup bom antes do alerta (a data aparece no
      cartão). Restaure numa **pasta nova** e confira os arquivos
      (capítulo 3).
   4. Só depois de restaurar e conferir, volte à tela **Segurança** e, em
      **Pastas pausadas**, clique em **Retomar…**. Se retomar antes, os
      arquivos estragados viram o backup mais novo.

   **Repositório alterado** (arquivos do repositório mudaram ou sumiram
   por fora do programa): ao confirmar o ataque, o programa registra que
   o repositório foi danificado. Depois, restaure o que precisar a partir
   de uma **cópia** (destino), escolhendo-a em **Restaurar de**.

### Outras opções da tela Segurança

- **Exclusões dos repositórios**: **Congelar…** impede qualquer retenção,
  marca ou limpeza de apagar backups, até você **Descongelar…**. Use se
  suspeitar de algo e quiser tempo para olhar com calma. Os backups novos
  continuam.
- **Detecção por pasta > Sensibilidade e exceções…**:
  - **Baixa**: só avisa quando muitos arquivos mudam de jeito suspeito.
    Menos alarmes falsos.
  - **Média**: o equilíbrio recomendado.
  - **Alta**: avisa com poucos arquivos suspeitos. Mais alarmes falsos.
  - Exceções: extensões e subpastas que a detecção ignora (por exemplo,
    arquivos que já são cifrados ou compactados por natureza). Elas
    continuam tendo backup normalmente.
- **Alertas já decididos**: o histórico.

A tela **Atividade** mostra tudo o que o programa fez neste computador
(backups, restaurações, envios, alertas, mudanças de configuração) e
permite **exportar** a lista para mandar ao suporte. Por padrão, nomes de
pastas e endereços saem trocados por marcadores.

## Senha e chave de recuperação

O repositório abre com a **senha** ou com a **chave de recuperação**.

> **Importante:** se você perder **as duas**, os backups ficam
> **impossíveis de abrir**, para sempre. Ninguém consegue recuperar: nem
> você, nem o suporte, nem o fabricante.

Tudo fica em **Configurações > Senha**:

- **Trocar a senha** (**Trocar…**): pede a senha atual e a nova. A chave
  de recuperação continua a mesma. Cópias antigas do repositório
  continuam abrindo com a senha antiga.
- **Esqueci a senha** (**Redefinir…**): use a chave de recuperação para
  definir uma senha nova.
- **Lembrar neste computador** (**Lembrar…**): guarda a chave protegida
  pelo Windows, só para o seu usuário. Backups e tarefas deixam de pedir
  a senha. Qualquer programa rodando com o seu usuário também consegue
  usá-la.
- **Esquecer neste computador** (**Esquecer…**): apaga a chave lembrada
  aqui. O repositório não muda; a senha volta a ser pedida, e as tarefas
  automáticas que precisam dela ficam esperando.

Com os backups entregues ao serviço, trocar ou redefinir a senha pede
administrador.

Se a sua chave de recuperação ficou exposta (alguém viu o papel, por
exemplo), gere uma nova pela linha de comando. A anterior deixa de abrir
este repositório. Anote a nova com o mesmo cuidado:

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" repo senha nova-recuperacao E:\MeuRepositorio
```

## O que nunca fazer

- **Nunca** guarde a chave de recuperação só dentro do computador ou do
  disco do repositório.
- **Nunca** apague, mova ou edite arquivos **dentro** da pasta do
  repositório ou da pasta de uma cópia. Use sempre o programa. Mexer por
  fora pode estragar backups e dispara o alerta "Repositório alterado".
- **Nunca** deixe o repositório como única proteção no mesmo disco dos
  originais.
- **Nunca** retome uma pasta atacada antes de restaurar e conferir a
  versão de antes do alerta.
- **Nunca** use **Limpar agora…** com pressa. Leia a lista do que sai:
  depois de apagar, não tem volta.
- **Nunca** instale uma versão mais antiga do programa por cima de uma
  mais nova (o instalador recusa, de qualquer forma).
- **Nunca** conte com um alarme de ransomware no lugar de um antivírus.
