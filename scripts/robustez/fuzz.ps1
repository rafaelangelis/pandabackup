# Fuzzing guiado por cobertura (Fase 13a, ADR-034): os alvos de
# crates/panda-fuzz no cargo-fuzz (libFuzzer + AddressSanitizer).
#
# Uso: scripts/robustez/fuzz.ps1 [-Segundos 300] [-Alvos codec,envelope]
#
# Precisa do Rust nightly (MSVC), do cargo-fuzz e do componente
# "C++ AddressSanitizer" do Visual Studio. Só compila e roda dentro da
# pasta do código; não toca em nada fora dela. Uma entrada que derruba um
# alvo fica em fuzz/artifacts/<alvo>/ e o script sai com código 1.
param(
    [int]$Segundos = 300,
    [string[]]$Alvos = @(),
    [string]$Toolchain = 'nightly-x86_64-pc-windows-msvc'
)
# 'Continue': no Windows PowerShell 5.1, 'Stop' trata a saída de erro do
# cargo (progresso da compilação) como falha. Os erros são conferidos
# pelo código de saída.
$ErrorActionPreference = 'Continue'
$raiz = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $raiz

# A DLL do AddressSanitizer vem com o MSVC e precisa estar no PATH.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
# Tem de ser a do MESMO conjunto de ferramentas que o linker usa (o padrão
# do Visual Studio): com várias versões instaladas (runner da CI), a DLL
# de outra versão não exporta tudo o que o executável pede.
$versao = (Get-Content (Join-Path $vs 'VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt')).Trim()
$dir = Join-Path $vs "VC\Tools\MSVC\$versao\bin\Hostx64\x64"
if (-not (Test-Path (Join-Path $dir 'clang_rt.asan_dynamic-x86_64.dll'))) {
    throw "DLL do AddressSanitizer não encontrada em $dir (componente ""C++ AddressSanitizer"" do Visual Studio)"
}
Write-Host "AddressSanitizer: MSVC $versao"
$env:PATH = "$dir;$env:PATH"

# Corpus inicial: as sementes do executor estável.
cargo test -p panda-fuzz --test alvos --locked -- --ignored exportar_sementes
if ($LASTEXITCODE -ne 0) { throw 'falha ao exportar as sementes' }

if (-not $Alvos) { $Alvos = (Get-ChildItem 'fuzz\fuzz_targets' -Filter '*.rs').BaseName }
$falhas = @()
foreach ($a in $Alvos) {
    Write-Host "== $a ($Segundos s)"
    cargo "+$Toolchain" fuzz run $a -- "-max_total_time=$Segundos" '-rss_limit_mb=2048' '-timeout=20' '-print_final_stats=1'
    if ($LASTEXITCODE -ne 0) { $falhas += $a }
}
if ($falhas) {
    Write-Host "FALHAS: $($falhas -join ', ') (entradas em fuzz\artifacts\)"
    # Na CI não há como baixar a pasta: as entradas vão para o log em
    # base64 (pequenas; o libFuzzer já as reduz).
    Get-ChildItem 'fuzz\artifacts' -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object {
        Write-Host "--- $($_.FullName) (base64)"
        Write-Host ([Convert]::ToBase64String([IO.File]::ReadAllBytes($_.FullName)))
    }
    exit 1
}
Write-Host "fuzzing ok: $($Alvos.Count) alvo(s), $Segundos s cada"
