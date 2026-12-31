param(
    [string]$Sim = "D:\yanas\sim\ysn.exe",
    [string]$Root = ""
)
$ErrorActionPreference = "Stop"
if ($Root -eq "") {
    $Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
}
if (-not (Test-Path -LiteralPath $Sim)) {
    Write-Error "sim binary not found: $Sim"
    exit 1
}
Push-Location $Root
try {
    $out = "tests/fixtures/sim/out"
    New-Item -ItemType Directory -Force -Path $out | Out-Null
    $lines = & $Sim tests/fixtures/sim/workload.txt 2> "$out/stderr.txt"
    if ($LASTEXITCODE -ne 0) {
        Get-Content "$out/stderr.txt"
        exit $LASTEXITCODE
    }
    Set-Content -LiteralPath "$out/stdout.txt" -Value $lines -Encoding ascii
    $reportCsv = New-Object System.Collections.Generic.List[string]
    $reportIdx = 0
    $stateIdx = 0
    $expectCsvValues = $false
    foreach ($line in $lines) {
        if ($expectCsvValues) {
            $reportCsv.Add($line)
            $expectCsvValues = $false
            continue
        }
        if ($line.StartsWith("time_ns,")) {
            $reportCsv.Add($line)
            $expectCsvValues = $true
            continue
        }
        if ($line.StartsWith("{")) {
            $obj = $line | ConvertFrom-Json
            if ($null -ne $obj.udpSinkPackets) {
                Set-Content -LiteralPath "$out/report_$reportIdx.json" -Value $line -Encoding ascii
                $idx = $reportIdx
                $csvLines = @($reportCsv[$idx * 2], $reportCsv[$idx * 2 + 1])
                Set-Content -LiteralPath "$out/report_$idx.csv" -Value $csvLines -Encoding ascii
                $reportIdx++
            } elseif ($null -ne $obj.devices) {
                Set-Content -LiteralPath "$out/state_$stateIdx.json" -Value $line -Encoding ascii
                $stateIdx++
            }
        }
    }
    if ($reportIdx -lt 2 -or $stateIdx -lt 2) {
        Write-Error "expected 2 reports and 2 states, got $reportIdx / $stateIdx"
        exit 1
    }
    Copy-Item -LiteralPath "$out/workload.snap" -Destination "$out/checkpoint.snap" -Force
    Copy-Item -LiteralPath "$out/workload.journal" -Destination "$out/journal.txt" -Force
    Write-Output "sim fixture regenerated: reports=$reportIdx states=$stateIdx"
}
finally {
    Pop-Location
}
