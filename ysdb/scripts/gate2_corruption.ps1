$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $out = & cargo test --test corruption_matrix -- --nocapture 2>&1
    $code = $LASTEXITCODE
    $out | Set-Content -LiteralPath artifacts/gate2_corruption.txt -Encoding utf8
    $out | ForEach-Object { Write-Output $_ }
    exit $code
}
finally {
    Pop-Location
}
