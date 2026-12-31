param(
    [string]$Sim = "D:\yanas\sim\ysn.exe"
)
$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $log = New-Object System.Collections.Generic.List[string]
    if (Test-Path -LiteralPath $Sim) {
        $regen = & "$root/tests/fixtures/sim/reproduce.ps1" -Sim $Sim -Root $root 2>&1
        $regenCode = $LASTEXITCODE
        $regen | ForEach-Object { $log.Add($_) }
        if ($regenCode -ne 0) {
            $log | Set-Content -LiteralPath artifacts/gate5_sim.txt -Encoding utf8
            $log | ForEach-Object { Write-Output $_ }
            exit $regenCode
        }
    } else {
        $log.Add("sim binary not present; using committed fixtures under tests/fixtures/sim/out")
    }
    $out = & cargo test --test sim_joint -- --nocapture 2>&1
    $code = $LASTEXITCODE
    $out | ForEach-Object { $log.Add($_) }
    $log | Set-Content -LiteralPath artifacts/gate5_sim.txt -Encoding utf8
    $log | ForEach-Object { Write-Output $_ }
    exit $code
}
finally {
    Pop-Location
}
