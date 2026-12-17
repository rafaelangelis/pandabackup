; Ganchos do instalador NSIS do PANDA BACKUP (Fase 13b, ADR-035).
;
; O modelo do Tauri (tauri-cli 2.13.0) inclui este arquivo ANTES das suas
; definições, variáveis e páginas: aqui em cima só definições; o resto vai
; nas macros NSIS_HOOK_*, inseridas depois.
;
; - Instalar: copia o app, a CLI e o ícone da bandeja; depois
;   `agente pos-instalacao` atualiza o serviço (se existe) ou o instala
;   (silencioso: sempre, menos com /SEMSERVICO; com interface: pergunta).
; - Atualizar por cima: o mesmo; dados nunca mudam.
; - Versão mais antiga por cima de uma mais nova: recusada (modo
;   silencioso: o próprio modelo, allowDowngrades = false; com interface:
;   PandaAoAbrir).
; - Desinstalar: `agente pre-desinstalacao` remove o serviço antes; se ele
;   ainda guarda os repositórios (adoção) ou falha, a desinstalação é
;   cancelada sem remover nada. Catálogo, chaves, configurações e
;   repositórios nunca são apagados.
; - Na atualização com interface, o modelo roda o desinstalador da versão
;   anterior: a variável PANDA_BACKUP_ATUALIZANDO (herdada por ele) diz que
;   não é para remover o serviço.

!define MUI_CUSTOMFUNCTION_GUIINIT PandaAoAbrir

; O modelo usa ${GetSize} (FileFunc.nsh) só para somar o tamanho do
; uninstall.exe ao EstimatedSize do registro; o GetSize do NSIS escreve na
; tela, em inglês, "Size:101 Kb Files:1 Folders:". Troca pelo mesmo cálculo
; sem escrever nada (tamanho do uninstall.exe em KiB, 1 arquivo, 0 pastas).
; Se o modelo passar a chamar com outras opções, a geração para aqui.
!macro PandaTamanhoDoDesinstalador _PATH _OPTIONS _RESULT1 _RESULT2 _RESULT3
  !if `${_OPTIONS}` != `/M=uninstall.exe /S=0K /G=0`
    !error "ganchos.nsh: o modelo chama GetSize com '${_OPTIONS}'; revisar PandaTamanhoDoDesinstalador"
  !endif
  StrCpy ${_RESULT1} 0
  ClearErrors
  FileOpen ${_RESULT2} "${_PATH}\uninstall.exe" r
  IfErrors +3
    FileSeek ${_RESULT2} 0 END ${_RESULT1}
    FileClose ${_RESULT2}
  IntOp ${_RESULT1} ${_RESULT1} / 1024
  StrCpy ${_RESULT2} 1
  StrCpy ${_RESULT3} 0
!macroend
!undef GetSize
!define GetSize `!insertmacro PandaTamanhoDoDesinstalador`

; Inserida no nível de cima, depois das definições e variáveis do modelo:
; lugar para as funções.
!macro NSIS_HOOK_PREFINISHPAGE
  Function PandaAoAbrir
    ReadRegStr $R0 SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $R0 != ""
      nsis_tauri_utils::SemverCompare "${VERSION}" $R0
      Pop $R1
      ${If} $R1 = -1
        MessageBox MB_ICONSTOP "Já está instalada uma versão mais nova do ${PRODUCTNAME} ($R0) do que esta (${VERSION}).$\n$\nInstalar uma versão anterior por cima não é permitido: o catálogo pode já ter sido atualizado para a versão nova."
        Quit
      ${ElseIf} $R1 = 1
        System::Call 'kernel32::SetEnvironmentVariable(t "PANDA_BACKUP_ATUALIZANDO", t "1")'
      ${EndIf}
    ${EndIf}
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  StrCpy $R5 ""
  nsExec::Exec '"$SYSDIR\sc.exe" query PandaBackup'
  Pop $R6
  ${If} $R6 != 0
    ; Serviço ainda não instalado.
    ClearErrors
    ${GetOptions} $CMDLINE "/SEMSERVICO" $R7
    ${If} ${Errors}
      ${If} ${Silent}
      ${OrIf} $PassiveMode = 1
        StrCpy $R5 "--instalar-servico"
      ${Else}
        MessageBox MB_YESNO|MB_ICONQUESTION "Instalar também o serviço de backup em segundo plano? (recomendado)$\n$\nCom ele, o monitor das pastas e os backups automáticos continuam rodando com o aplicativo fechado e sem ninguém conectado, numa conta própria do Windows que não é administradora. Dá para instalar ou remover depois em Configurações > Serviço." /SD IDYES IDNO panda_sem_servico
        StrCpy $R5 "--instalar-servico"
        panda_sem_servico:
      ${EndIf}
    ${EndIf}
  ${EndIf}
  StrCpy $R8 "--janela"
  ${If} ${Silent}
    StrCpy $R8 ""
  ${EndIf}
  DetailPrint "Serviço de backup: preparando..."
  nsExec::ExecToLog '"$INSTDIR\pandabackup-cli.exe" agente pos-instalacao $R5 $R8'
  Pop $R6
  ${If} $R6 != 0
    DetailPrint "O serviço de backup não ficou pronto (código $R6); o aplicativo funciona sem ele."
    SetErrorLevel 3
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ReadEnvStr $R0 PANDA_BACKUP_ATUALIZANDO
  ${If} $R0 != "1"
  ${AndIf} $UpdateMode <> 1
  ${AndIf} ${FileExists} "$INSTDIR\pandabackup-cli.exe"
    StrCpy $R1 "--janela"
    ${If} ${Silent}
      StrCpy $R1 ""
    ${EndIf}
    DetailPrint "Removendo o serviço de backup..."
    nsExec::ExecToLog '"$INSTDIR\pandabackup-cli.exe" agente pre-desinstalacao $R1'
    Pop $R2
    ${If} $R2 != 0
      DetailPrint "Desinstalação cancelada (código $R2): nada foi removido."
      SetErrorLevel 4
      Abort "Desinstalação cancelada: nada foi removido."
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ReadEnvStr $R0 PANDA_BACKUP_ATUALIZANDO
  ${If} $R0 != "1"
  ${AndIf} $UpdateMode <> 1
    DetailPrint "Nada dos seus dados foi apagado: catálogo e chaves em %LOCALAPPDATA%\PandaBackup, dados do serviço em %ProgramData%\PandaBackup e os repositórios onde você os criou."
    ${IfNot} ${Silent}
      MessageBox MB_ICONINFORMATION "O ${PRODUCTNAME} foi removido.$\n$\nNada dos seus dados foi apagado: o catálogo e as chaves continuam em %LOCALAPPDATA%\PandaBackup, os dados do serviço em %ProgramData%\PandaBackup e os backups (repositórios) onde você os criou. Instalar de novo retoma de onde parou."
    ${EndIf}
  ${EndIf}
!macroend
