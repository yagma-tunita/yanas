$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path artifacts | Out-Null
    $all = New-Object System.Collections.Generic.List[string]
    $failed = 0
    foreach ($argsList in @(
        @("test", "--test", "cli", "--", "--nocapture"),
        @("test", "--lib", "sql::tests", "--", "--nocapture")
    )) {
        $out = & cargo @argsList 2>&1
        $code = $LASTEXITCODE
        $out | ForEach-Object { $all.Add($_) }
        $all.Add("")
        if ($code -ne 0) { $failed = $code }
    }
    $all | Set-Content -LiteralPath artifacts/gate7_cli_sql.txt -Encoding utf8
    $all | ForEach-Object { Write-Output $_ }
    exit $failed
}
finally {
    Pop-Location
}
