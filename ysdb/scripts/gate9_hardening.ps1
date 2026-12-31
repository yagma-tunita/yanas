$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $all = New-Object System.Collections.Generic.List[string]
    $steps = @(
        @("crc32c-dispatch", @("test", "--lib", "crc32c", "--", "--nocapture")),
        @("hardening-tests", @("test", "--test", "production_hardening", "--", "--nocapture")),
        @("cli-stats-gc", @("test", "--test", "cli", "--", "--nocapture"))
    )
    $failed = 0
    foreach ($step in $steps) {
        $name = $step[0]
        $cargoArgs = $step[1]
        $all.Add("=== $name : cargo $($cargoArgs -join ' ') ===")
        $out = & cargo @cargoArgs 2>&1
        $code = $LASTEXITCODE
        $out | ForEach-Object { $all.Add($_) }
        $all.Add("")
        if ($code -ne 0) {
            $failed = $code
            break
        }
    }
    $all | Set-Content -LiteralPath artifacts/gate9_hardening.txt -Encoding utf8
    $all | ForEach-Object { Write-Output $_ }
    exit $failed
}
finally {
    Pop-Location
}

