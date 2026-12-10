# 1. Instalar

## O que você precisa

- **Windows 10 ou Windows 11.**
- **WebView2**, um componente da Microsoft que desenha a janela do
  programa. O Windows 10 e o 11 atualizados já têm. Se faltar, o
  instalador baixa e instala sozinho (nesse caso, o computador precisa
  estar conectado à internet durante a instalação).
- Uma conta do Windows que possa **instalar programas** (administrador).
  O Windows vai pedir a sua confirmação.
- Um lugar para guardar os backups, de preferência **outro disco** (um
  disco externo, por exemplo). Veja o capítulo
  [O primeiro backup](02-primeiro-backup.md).

O instalador vem em dois arquivos:

- o instalador, com nome terminado em `-setup.exe`;
- um arquivo com o mesmo nome e `.sha256` no fim. Ele traz a "impressão
  digital" do instalador, para você conferir que o arquivo é o original.

## O aviso do Windows (SmartScreen)

Nesta versão, o instalador **ainda não tem certificado de assinatura
digital**. Por isso, ao abrir o instalador, o Windows pode mostrar uma tela
azul dizendo que protegeu o computador ou que o aplicativo é de um
fornecedor desconhecido.

> **Importante:** esse aviso é esperado nesta versão. Ele não quer dizer
> que o arquivo tem vírus. Quer dizer apenas que o Windows não tem como
> saber, sozinho, quem fez o arquivo. Por isso, **antes** de mandar
> executar, confira a impressão digital (passo seguinte). Se ela não bater,
> não instale.

## Conferir o instalador (SHA-256)

A conferência compara a impressão digital do arquivo que você baixou com
a que veio no arquivo `.sha256`. Se forem iguais, o instalador não foi
trocado nem estragado no caminho.

1. Deixe os dois arquivos na mesma pasta (por exemplo, `Downloads`).
2. Abra o menu Iniciar, digite **PowerShell** e abra o **Windows
   PowerShell**.
3. Digite a linha abaixo, trocando o nome pelo nome exato do seu
   instalador, e aperte Enter:

   ```powershell
   $arquivo = "$env:USERPROFILE\Downloads\NOME-DO-INSTALADOR-setup.exe"
   ```

4. Agora digite esta linha e aperte Enter:

   ```powershell
   (Get-FileHash $arquivo -Algorithm SHA256).Hash -eq (Get-Content "$arquivo.sha256").Split(' ')[0]
   ```

5. Veja a resposta:
   - **True**: as impressões digitais são iguais. Pode instalar.
   - **False**: são diferentes. **Não instale.** Apague o arquivo e baixe
     de novo, de um lugar de confiança.

Se preferir olhar com os próprios olhos, estes dois comandos mostram as
duas impressões digitais, uma embaixo da outra (letras maiúsculas e
minúsculas não fazem diferença):

```powershell
(Get-FileHash $arquivo -Algorithm SHA256).Hash
Get-Content "$arquivo.sha256"
```

## Instalar

1. Dê dois cliques no instalador.
2. Se aparecer o aviso do SmartScreen e a impressão digital conferiu,
   clique em **Mais informações** e depois em **Executar assim mesmo**.
3. O Windows pergunta se o programa pode fazer alterações no computador.
   Clique em **Sim**.
4. Siga as telas do instalador. O programa é instalado para todos os
   usuários do computador, na pasta `C:\Program Files\PANDA BACKUP`.
5. No fim da cópia dos arquivos, o instalador pergunta:

   > Instalar também o serviço de backup em segundo plano? (recomendado)

   - **Sim** (recomendado): o serviço é instalado. Com ele, o
     acompanhamento das pastas e os backups automáticos podem continuar
     com a janela do programa fechada e sem ninguém conectado no Windows.
     O serviço roda numa conta própria do Windows, que **não** é
     administradora.
   - **Não**: o programa funciona sem o serviço. Você pode instalar o
     serviço depois, em **Configurações > Serviço**.

   O serviço sozinho ainda não faz os seus backups: depois de criar o
   repositório, você "entrega" os backups a ele. Veja
   [O serviço do Windows](04-servico.md).

6. Se o serviço não ficar pronto, o instalador avisa que o aplicativo
   funciona sem ele. Você pode tentar de novo depois, em
   **Configurações > Serviço**.

## Primeira vez que você abre o programa

Na primeira vez, aparece a tela **Bem-vindo ao PANDA BACKUP**. Ela explica
que o programa vai preparar o **catálogo**: um banco de dados cifrado, no
seu usuário do Windows, que lembra os repositórios, as pastas e os
destinos. Nada é enviado para fora do computador.

1. Clique em **Preparar**.
2. Pronto: aparece o menu do lado esquerdo, com **Painel**, **Meus
   backups**, **Restaurar**, **Destinos**, **Segurança**, **Atividade**,
   **Configurações** e **Aparência**.

O próximo passo é criar o repositório: veja
[O primeiro backup](02-primeiro-backup.md).

## Instalação sem perguntas (para técnicos)

O instalador aceita as opções `/S` (silenciosa) e `/P` (passiva). Nesses
modos o serviço é instalado sem perguntar, a não ser que você acrescente
`/SEMSERVICO`.
