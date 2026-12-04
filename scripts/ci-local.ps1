# Executa localmente os mesmos passos do CI (.github/workflows/ci.yml).
# Uso: powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1 [-SkipBuild]
# Não altera nem apaga nada fora de target\ e apps\desktop\dist\.
param([switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Invoke-Step([string]$Name, [scriptblock]$Body) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    & $Body
    if ($LASTEXITCODE -ne 0) { throw "Falhou: $Name (código $LASTEXITCODE)" }
}

Invoke-Step 'Formatação Rust' { cargo fmt --all -- --check }
Invoke-Step 'Clippy' { cargo clippy --workspace --all-targets --all-features --locked -- -D warnings }
Invoke-Step 'Testes Rust' { cargo test --workspace --locked }
Invoke-Step 'Tipos gerados atualizados' {
    $changed = git status --porcelain -- apps/desktop/src/bindings
    if ($changed) { Write-Host $changed; $global:LASTEXITCODE = 1 } else { $global:LASTEXITCODE = 0 }
}
Invoke-Step 'cargo-deny' { cargo deny --all-features check }

Push-Location apps\desktop
try {
    Invoke-Step 'pnpm install' { pnpm install --frozen-lockfile }
    Invoke-Step 'Typecheck' { pnpm typecheck }
    Invoke-Step 'Lint' { pnpm lint }
    Invoke-Step 'Testes frontend' { pnpm test }
    Invoke-Step 'Auditoria npm' { pnpm audit --prod }
    if (-not $SkipBuild) {
        Invoke-Step 'Build release' { pnpm tauri build --no-bundle }
    }
} finally {
    Pop-Location
}
Write-Host 'CI local: tudo verde.' -ForegroundColor Green
