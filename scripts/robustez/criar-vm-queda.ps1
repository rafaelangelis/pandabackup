# Cria a máquina virtual Hyper-V do teste de queda de energia (R122) a
# partir de uma imagem oficial do Windows, sem telas de instalação: aplica
# a imagem num disco virtual novo, grava um unattend.xml com uma conta de
# administrador local só de teste e liga a VM. Sem placa de rede ligada
# (o PowerShell Direct não precisa de rede; nada de atualização no meio).
#
# Uso (PowerShell como ADMINISTRADOR, no computador hospedeiro):
#   scripts/robustez/criar-vm-queda.ps1 -Iso F:\panda-r122\win11.iso -Pasta F:\panda-r122 -Confirmo
#
# Só CRIA coisas novas dentro de -Pasta e a VM -VM; recusa se a VM ou o
# disco já existem. A senha da conta da VM é sorteada e gravada em
# <Pasta>\vm-senha.txt (VM descartável, sem rede). Depois de pronta, rode
# queda-de-energia-vm.ps1 com -Credencial (ver executar-r122.ps1).
#
# -LoginAutomatico (R130, teste do instalador com interface): a conta de
# teste entra sozinha a cada inicialização e a tela nunca bloqueia, para
# existir uma área de trabalho onde as janelas aparecem.
param(
    [Parameter(Mandatory = $true)][string]$Iso,
    [Parameter(Mandatory = $true)][string]$Pasta,
    [string]$VM = 'PandaQueda',
    [int]$MemoriaGB = 4,
    [int]$Processadores = 4,
    [string]$NomeComputador = 'PANDAQUEDA',
    [switch]$LoginAutomatico,
    [switch]$Confirmo
)
$ErrorActionPreference = 'Stop'
if (-not $Confirmo) { throw "Cria a VM '$VM' e um disco de até 64 GB em '$Pasta'. Rode de novo com -Confirmo." }
$log = Join-Path $Pasta 'criar-vm.log'
function Log([string]$m) {
    $linha = "$(Get-Date -Format s) $m"
    Write-Host $linha
    Add-Content -Path $log -Value $linha -Encoding utf8
}
if (Get-VM -Name $VM -ErrorAction SilentlyContinue) { throw "a VM '$VM' já existe" }
$vhdx = Join-Path $Pasta "$VM.vhdx"
if (Test-Path $vhdx) { throw "o disco '$vhdx' já existe" }

# Senha sorteada (letras e números, 20 caracteres).
$alfabeto = [char[]]'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789'
$bytes = New-Object byte[] 20
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$senha = 'Pq9-' + (-join ($bytes | ForEach-Object { $alfabeto[$_ % $alfabeto.Length] }))
Set-Content -Path (Join-Path $Pasta 'vm-senha.txt') -Value "usuario: panda`r`nsenha: $senha" -Encoding utf8

Log "== criando a VM $VM a partir de $Iso"
$img = Mount-DiskImage -ImagePath (Resolve-Path $Iso).Path -PassThru
try {
    $letraIso = ($img | Get-Volume).DriveLetter
    $wim = "${letraIso}:\sources\install.wim"
    if (-not (Test-Path $wim)) { $wim = "${letraIso}:\sources\install.esd" }
    $imagens = Get-WindowsImage -ImagePath $wim
    $escolhida = $imagens | Where-Object { $_.ImageName -match 'Enterprise' } | Select-Object -First 1
    if (-not $escolhida) { $escolhida = $imagens | Select-Object -First 1 }
    # Idioma da imagem: o unattend usa o mesmo (uma imagem pt-BR não tem o
    # pacote en-US) e o nome local do grupo de administradores muda.
    $idioma = @((Get-WindowsImage -ImagePath $wim -Index $escolhida.ImageIndex).Languages)[0]
    if (-not $idioma) { $idioma = 'en-US' }
    $grupoAdm = if ($idioma -eq 'pt-BR') { 'Administradores' } else { 'Administrators' }
    Log "imagem: $($escolhida.ImageName) (índice $($escolhida.ImageIndex), idioma $idioma)"

    New-VHD -Path $vhdx -SizeBytes 64GB -Dynamic | Out-Null
    $disco = Mount-VHD -Path $vhdx -Passthru | Get-Disk
    try {
        Initialize-Disk -Number $disco.Number -PartitionStyle GPT
        $efi = New-Partition -DiskNumber $disco.Number -Size 260MB -GptType '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}'
        $efi | Format-Volume -FileSystem FAT32 -NewFileSystemLabel 'EFI' -Confirm:$false | Out-Null
        $efi | Add-PartitionAccessPath -AssignDriveLetter
        New-Partition -DiskNumber $disco.Number -Size 16MB -GptType '{e3c9e316-0b5c-4db8-817d-f92df00215ae}' | Out-Null
        $win = New-Partition -DiskNumber $disco.Number -UseMaximumSize -AssignDriveLetter
        $win | Format-Volume -FileSystem NTFS -NewFileSystemLabel 'Windows' -Confirm:$false | Out-Null
        $S = (Get-Partition -DiskNumber $disco.Number -PartitionNumber $efi.PartitionNumber).DriveLetter
        $W = (Get-Partition -DiskNumber $disco.Number -PartitionNumber $win.PartitionNumber).DriveLetter
        Log "aplicando a imagem em ${W}: (alguns minutos)"
        Expand-WindowsImage -ImagePath $wim -Index $escolhida.ImageIndex -ApplyPath "${W}:\" | Out-Null
        & "$env:SystemRoot\System32\bcdboot.exe" "${W}:\Windows" /s "${S}:" /f UEFI | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "bcdboot falhou ($LASTEXITCODE)" }

        $autoLogon = ''
        if ($LoginAutomatico) {
            $autoLogon = @"
      <AutoLogon>
        <Enabled>true</Enabled>
        <LogonCount>9999</LogonCount>
        <Username>panda</Username>
        <Password><Value>$senha</Value><PlainText>true</PlainText></Password>
      </AutoLogon>
"@
        }
        $xml = @"
<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <ComputerName>$NomeComputador</ComputerName>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-International-Core" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <InputLocale>0416:00010416</InputLocale>
      <SystemLocale>$idioma</SystemLocale>
      <UILanguage>$idioma</UILanguage>
      <UserLocale>pt-BR</UserLocale>
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <OOBE>
        <HideEULAPage>true</HideEULAPage>
        <HideLocalAccountScreen>true</HideLocalAccountScreen>
        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>
        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>
        <ProtectYourPC>3</ProtectYourPC>
      </OOBE>
      <UserAccounts>
        <LocalAccounts>
          <LocalAccount wcm:action="add">
            <Name>panda</Name>
            <Group>$grupoAdm</Group>
            <Password><Value>$senha</Value><PlainText>true</PlainText></Password>
          </LocalAccount>
        </LocalAccounts>
      </UserAccounts>
$autoLogon      <TimeZone>E. South America Standard Time</TimeZone>
    </component>
  </settings>
</unattend>
"@
        New-Item -ItemType Directory -Force "${W}:\Windows\Panther" | Out-Null
        Set-Content -Path "${W}:\Windows\Panther\unattend.xml" -Value $xml -Encoding utf8
    } finally {
        Dismount-VHD -Path $vhdx
    }
} finally {
    Dismount-DiskImage -ImagePath (Resolve-Path $Iso).Path | Out-Null
}

New-VM -Name $VM -Generation 2 -MemoryStartupBytes ($MemoriaGB * 1GB) -VHDPath $vhdx -Path $Pasta | Out-Null
Set-VMMemory -VMName $VM -DynamicMemoryEnabled $false
Set-VMProcessor -VMName $VM -Count $Processadores
Set-VM -Name $VM -CheckpointType Disabled -AutomaticStopAction TurnOff
try { Set-VM -Name $VM -AutomaticCheckpointsEnabled $false } catch {}
Get-VMNetworkAdapter -VMName $VM | Remove-VMNetworkAdapter
Start-VM -Name $VM
Log "VM ligada; esperando o Windows terminar a primeira inicialização"

$cred = [pscredential]::new('panda', (ConvertTo-SecureString $senha -AsPlainText -Force))
$s = $null
for ($i = 0; $i -lt 240 -and -not $s; $i++) {
    try { $s = New-PSSession -VMName $VM -Credential $cred -ErrorAction Stop } catch { Start-Sleep -Seconds 10 }
}
if (-not $s) { throw "a VM não respondeu ao PowerShell Direct em 40 minutos" }
$info = Invoke-Command -Session $s {
    # A VM nunca deve dormir no meio do teste.
    powercfg /change standby-timeout-ac 0 | Out-Null
    powercfg /change hibernate-timeout-ac 0 | Out-Null
    powercfg /hibernate off | Out-Null
    if ($using:LoginAutomatico) {
        # Tela sempre ligada e sem bloqueio: as janelas do teste precisam
        # de uma área de trabalho ativa.
        powercfg /change monitor-timeout-ac 0 | Out-Null
        $p = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization'
        New-Item -Path $p -Force | Out-Null
        Set-ItemProperty -Path $p -Name NoLockScreen -Value 1 -Type DWord
        Set-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name InactivityTimeoutSecs -Value 0 -Type DWord
    }
    $os = Get-CimInstance Win32_OperatingSystem
    [pscustomobject]@{
        Windows    = "$($os.Caption) $($os.Version)"
        VcRuntime  = Test-Path "$env:SystemRoot\System32\vcruntime140.dll"
        Disco      = (Get-PhysicalDisk | Select-Object -First 1).MediaType
    }
}
Remove-PSSession $s
Log "pronta: $($info.Windows); vcruntime140.dll no System32: $($info.VcRuntime)"
