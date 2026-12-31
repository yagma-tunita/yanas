param(
    [string]$Root = ""
)
$ErrorActionPreference = "Continue"
if ($Root -eq "") {
    $Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
}
Push-Location $Root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $dll = Join-Path $Root "target/release/ysdb.dll"
    if (-not (Test-Path -LiteralPath $dll)) {
        Write-Error "missing built library: $dll"
        exit 1
    }
    $env:PATH = (Join-Path $Root "target/release") + ";" + $env:PATH
    $out = Join-Path $Root "target/release"
    & gcc -std=c11 -Wall -Wextra -Werror -Iinclude examples/c/abi_full.c $dll -o "$out/abi_full.exe"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & gcc -std=c11 -Wall -Wextra -Werror -Iinclude examples/c/demo.c $dll -o "$out/demo_c.exe"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & g++ -std=c++17 -Wall -Wextra -Werror -Iinclude examples/cpp/demo.cpp $dll -o "$out/demo_cpp.exe"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $tmp = Join-Path $Root "target/c_abi_tmp"
    if (Test-Path -LiteralPath $tmp) { Remove-Item -Recurse -Force -LiteralPath $tmp }
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    try {
        $r1 = & "$out/abi_full.exe" "$tmp/abi.yb"
        if ($LASTEXITCODE -ne 0) { Write-Error "abi_full failed"; exit $LASTEXITCODE }
        if (-not ($r1 -match "abi_full ok rows=2 saw_null=1")) { Write-Error "unexpected abi output: $r1"; exit 1 }
        $r2 = & "$out/demo_c.exe" "$tmp/demo_c.yb"
        if ($LASTEXITCODE -ne 0) { Write-Error "demo_c failed"; exit $LASTEXITCODE }
        if (-not ($r2 -match "dev-01")) { Write-Error "unexpected demo_c output: $r2"; exit 1 }
        $r3 = & "$out/demo_cpp.exe" "$tmp/demo_cpp.yb"
        if ($LASTEXITCODE -ne 0) { Write-Error "demo_cpp failed"; exit $LASTEXITCODE }
        if (-not ($r3 -match "bolt")) { Write-Error "unexpected demo_cpp output: $r3"; exit 1 }
        $lines = @(
            "C ABI link/run checks passed",
            "  abi_full: $($r1 | Out-String)".TrimEnd(),
            "  demo_c: $($r2 | Out-String)".TrimEnd(),
            "  demo_cpp: $($r3 | Out-String)".TrimEnd()
        )
        New-Item -ItemType Directory -Force -Path (Join-Path $Root "artifacts") | Out-Null
        $lines | Set-Content -LiteralPath (Join-Path $Root "artifacts/gate7_c_abi.txt") -Encoding utf8
        $lines | ForEach-Object { Write-Output $_ }
    }
    finally {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -Recurse -Force -LiteralPath $tmp }
    }
}
finally {
    Pop-Location
}
