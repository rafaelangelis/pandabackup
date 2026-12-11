# Confere que nenhum executável do instalador depende do Visual C++
# Redistributable (R130). Num Windows limpo não existe vcruntime140.dll nem
# msvcp140.dll: a CLI (que também é o serviço) e a bandeja não abriam
# (0xC0000135, visto na VM do R122). O runtime vai dentro dos executáveis
# (.cargo/config.toml, +crt-static; o app Tauri pelo tauri-build). O UCRT
# (api-ms-win-crt-*) faz parte do Windows 10 e 11 e pode ser importado.
#
#   powershell -File scripts\instalador\conferir-dll.ps1 <exe> [<exe> ...]
#
# Usa o dumpbin do Visual Studio (achado pelo vswhere). Sai com 1 se algum
# executável importar uma DLL proibida, ou se não conseguir conferir.
param([Parameter(Mandatory, ValueFromRemainingArguments)][string[]]$Exe)

$ErrorActionPreference = 'Stop'
$proibidas = '^(vcruntime\d+(_\d+)?|msvcp\d+(_\w+)?|vcomp\d+|concrt\d+|ucrtbased|vcruntime\d+d)\.dll$'

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { Write-Error 'vswhere.exe não encontrado: sem Visual Studio para conferir'; exit 1 }
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { Write-Error 'Visual Studio com as ferramentas C++ não encontrado'; exit 1 }
$dumpbin = Get-ChildItem (Join-Path $vs 'VC\Tools\MSVC') -Recurse -Filter dumpbin.exe |
    Where-Object { $_.FullName -match '\\bin\\Hostx64\\x64\\' } | Select-Object -First 1
if (-not $dumpbin) { Write-Error 'dumpbin.exe (x64) não encontrado'; exit 1 }

$ruim = $false
foreach ($e in $Exe) {
    if (-not (Test-Path $e)) { Write-Host "FALTA   $e"; $ruim = $true; continue }
    $saida = & $dumpbin.FullName /nologo /dependents $e
    if ($LASTEXITCODE -ne 0) { Write-Host "ERRO    dumpbin falhou em $e"; $ruim = $true; continue }
    $dlls = $saida | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '\.dll$' }
    if (-not $dlls) { Write-Host "ERRO    nenhuma DLL listada em $e (saída inesperada do dumpbin)"; $ruim = $true; continue }
    $achadas = @($dlls | Where-Object { $_ -match $proibidas })
    if ($achadas.Count) {
        Write-Host "PROIBIDA $(Split-Path $e -Leaf): $($achadas -join ', ')"
        $ruim = $true
    } else {
        Write-Host "ok      $(Split-Path $e -Leaf) ($($dlls.Count) DLLs, nenhuma do Visual C++ Redistributable)"
    }
}
if ($ruim) { exit 1 }
