$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $all = New-Object System.Collections.Generic.List[string]
    $failed = 0
    $steps = @(
        @("fmt", @("fmt", "--check")),
        @("clippy", @("clippy", "--all-targets", "--", "-D", "warnings")),
        @("test", @("test", "--all-targets")),
        @("compat", @("test", "--test", "compatibility", "--", "--nocapture")),
        @("release", @("build", "--release"))
    )
    foreach ($step in $steps) {
        $name = $step[0]
        $cargoArgs = $step[1]
        $all.Add("=== cargo $($cargoArgs -join ' ') ===")
        $out = & cargo @cargoArgs 2>&1
        $code = $LASTEXITCODE
        $out | ForEach-Object { $all.Add($_) }
        $all.Add("")
        if ($code -ne 0) {
            $failed = $code
            break
        }
    }
    $all | Set-Content -LiteralPath artifacts/gate8_compat.txt -Encoding utf8
    $all | ForEach-Object { Write-Output $_ }
    exit $failed
}
finally {
    Pop-Location
}
