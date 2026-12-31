$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $summary = New-Object System.Collections.Generic.List[string]
    $summary.Add("ysdb 1.0.0 verification run")
    $summary.Add("root: $root")
    $failed = 0
    $gates = @(
        @("gate1_crash", "scripts/gate1_crash.ps1"),
        @("gate2_corruption", "scripts/gate2_corruption.ps1"),
        @("gate3_fuzz", "scripts/gate3_fuzz.ps1"),
        @("gate4_concurrency", "scripts/gate4_concurrency.ps1"),
        @("gate5_sim", "scripts/gate5_sim.ps1"),
        @("gate6_bench", "scripts/gate6_bench.ps1"),
        @("gate7_cli_sql", "scripts/gate7_cli_sql.ps1"),
        @("gate7_c_abi", "scripts/gate7_c_abi.ps1"),
        @("gate8_compat", "scripts/gate8_compat.ps1"),
        @("gate9_hardening", "scripts/gate9_hardening.ps1")
    )
    foreach ($gate in $gates) {
        $name = $gate[0]
        $script = Join-Path $root $gate[1]
        Write-Output "=== $name ==="
        $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $script 2>&1
        $code = $LASTEXITCODE
        $out | ForEach-Object { Write-Output $_ }
        $line = if ($code -eq 0) { "PASS $name" } else { "FAIL $name exit=$code" }
        $summary.Add($line)
        if ($code -ne 0) {
            $failed = $code
            break
        }
    }
    $summary | Set-Content -LiteralPath artifacts/verification-summary.txt -Encoding utf8
    $summary | ForEach-Object { Write-Output $_ }
    exit $failed
}
finally {
    Pop-Location
}

