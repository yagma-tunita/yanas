$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $log = New-Object System.Collections.Generic.List[string]
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $bench = & "$root/target/release/ysdb.exe" bench 5000
    $code = $LASTEXITCODE
    $bench | ForEach-Object { $log.Add($_) }
    $mem = & cargo test --lib memory_structures_stay_bounded -- --nocapture 2>&1
    $memCode = $LASTEXITCODE
    $mem | ForEach-Object { $log.Add($_) }
    $log | Set-Content -LiteralPath artifacts/gate6_bench.txt -Encoding utf8
    $bench | Set-Content -LiteralPath artifacts/bench-release.txt -Encoding utf8
    $log | ForEach-Object { Write-Output $_ }
    if ($code -ne 0) { exit $code }
    exit $memCode
}
finally {
    Pop-Location
}
