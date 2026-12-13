# Roteiro de teste manual da versão candidata (Fase 13c)

O que a CI não consegue fazer sozinha. Rodar numa **máquina virtual
descartável** (Hyper-V, VirtualBox ou VMware) com Windows 10 ou 11
atualizado, nunca no computador de trabalho. Anote o resultado de cada
item (ok / falhou + o que apareceu) e a versão testada.

Instalador da versão candidata: gerado por `scripts\instalador\gerar.ps1`
(`target\release\bundle\nsis\PANDA BACKUP_<versão>_x64-setup.exe`, com
o `.sha256` ao lado). Sem certificado de assinatura, o SmartScreen avisa:
"Mais informações" > "Executar assim mesmo".

## A. Instalador com interface (R130)

Automatizado numa VM Hyper-V por
`scripts\instalador\interface\executar-r130.ps1` (elevado; cria a VM,
roda os itens abaixo com um piloto na área de trabalho dela e confere o
estado). Última execução: 1.0.0-rc.3, 2026-12-12, todos OK (TESTING §30).

1. **Instalação nova.** Rode o instalador com dois cliques.
   - [ ] Textos em português, sem caracteres trocados.
   - [ ] Pede administrador (UAC).
   - [ ] Pergunta se instala o serviço; responda **Sim**.
   - [ ] Termina sem erro; o atalho "PANDA BACKUP" aparece no menu Iniciar.
   - [ ] O app abre; Configurações > Serviço mostra o serviço rodando.
2. **Primeiro uso.** Crie um repositório numa pasta (ex.: `C:\Backups`),
   anote a chave de recuperação, escolha uma pasta com alguns arquivos e
   faça um backup. Entregue os backups ao serviço (Configurações >
   Serviço).
3. **Desinstalar com os backups entregues.** Configurações do Windows >
   Aplicativos > PANDA BACKUP > Desinstalar.
   - [ ] Aparece uma janela dizendo que a desinstalação foi cancelada e
     que é preciso devolver os backups antes.
   - [ ] Nada foi removido: o app abre, o serviço continua rodando.
4. **Atualizar com interface.** Rode o instalador de uma versão **mais
   nova** (para o teste, gere uma com outra versão, ex. pela CI).
   - [ ] A página "já instalado" aparece; aceite a opção padrão
     ("Desinstalar antes de instalar").
   - [ ] **Não** aparece a janela de desinstalação cancelada (é uma
     atualização).
   - [ ] Termina sem erro; o app mostra a versão nova (`pandabackup-cli
     --version` em `C:\Program Files\PANDA BACKUP`).
   - [ ] O serviço continua rodando, os backups continuam entregues e os
     snapshots aparecem.
5. **Versão anterior por cima.** Rode o instalador da versão anterior.
   - [ ] Janela dizendo que já há uma versão mais nova; o instalador
     fecha sem mudar nada.
6. **Instalar sem o serviço.** Numa VM limpa, rode o instalador e
   responda **Não** à pergunta do serviço.
   - [ ] Termina sem erro; o app funciona; Configurações > Serviço
     oferece instalar.
7. **Desinstalar.** Devolva os backups (Configurações > Serviço >
   Devolver ao meu usuário) e desinstale.
   - [ ] A caixa "Apagar também o cache da janela..." diz que backups,
     catálogo, chaves e configurações nunca são apagados.
   - [ ] No fim, uma janela diz onde os dados ficaram.
   - [ ] `%LOCALAPPDATA%\PandaBackup` e o repositório continuam lá.
   - [ ] Reinstalar e abrir: o repositório e os snapshots voltam.
8. **App aberto durante a instalação/desinstalação.**
   - [ ] O instalador pede para fechar o app (ou oferece fechar).

## B. Rollback com migração de catálogo

Só quando existir uma versão publicada com esquema de catálogo anterior
ao da candidata (até a 1.0 não existe). Seguir
`docs/MIGRACAO_E_ROLLBACK.md` §3 com os passos 3 e 4:
- [ ] Depois de instalar a anterior e copiar a cópia prévia, `catalog
  verify` passa e `catalog sync` traz os snapshots.

## C. Queda de energia de verdade (R122)

`scripts\robustez\queda-de-energia-vm.ps1`, no computador com Hyper-V,
com uma VM preparada (instruções no cabeçalho do script).
- [ ] 20 rodadas ou mais sem falha (`queda-de-energia.log`).

## D. Destino S3 imutável na AWS (Fase 11b)

Bucket próprio com versionamento e Object Lock, chave do app sem
permissão de apagar (STORAGE_PROVIDERS.md, seção do S3 imutável).
- [ ] Cadastro prova a trava.
- [ ] Envio, histórico (`destino historico`) e restauração numa data
  (`--em`) funcionam.
- [ ] Com a chave do app, apagar ou sobrescrever um objeto travado é
  recusado pela AWS.
- [ ] Depois de "perder" o repositório local, restaurar a partir da AWS
  (guia `docs/usuario/perdi-o-computador.md`).

## E. Assinatura (R125)

Quando houver certificado: gerar com `gerar.ps1 -Assinar` e conferir em
Propriedades > Assinaturas Digitais do instalador e dos executáveis
instalados; o SmartScreen deixa de avisar depois que o certificado ganha
reputação.
