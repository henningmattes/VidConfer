# Runs the measurement matrix of the egui GUI spike.
#
# Each run starts the release binary borderless at 1920x1080 physical pixels, lets it warm
# up, and measures for -Seconds. The app writes frame times, process CPU time and memory for
# exactly its measurement window (results/<label>.app.json). In parallel this script samples
# Windows performance counters once per second: GPU engine utilisation of the process
# ("\GPU Engine(pid_<pid>_*)\Utilization Percentage", 3D and Copy engines), the total 3D
# utilisation of all processes, dedicated GPU memory of the process and the total CPU load of
# the machine (other agents share it). Combined results go to results/<label>.json and one
# Markdown table row per run to results/summary.md.
#
# Usage (Windows PowerShell 5.1, from native/gui-spike):
#   powershell -ExecutionPolicy Bypass -File scripts\measure.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Only gpu-100,cpu-100

param(
    [int]$Seconds = 60,
    [int]$Warmup = 8,
    [string[]]$Only = @(),
    [string]$Exe = "target\release\vidconfer-gui-spike.exe",
    [string]$OutDir = "results"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
New-Item -ItemType Directory -Force $OutDir, "$OutDir\raw" | Out-Null

$runs = @(
    @{ label = "gpu-100";        args = "--path gpu" },
    @{ label = "cpu-100";        args = "--path cpu" },
    @{ label = "gpu-150";        args = "--path gpu --scale 1.5" },
    @{ label = "cpu-150";        args = "--path cpu --scale 1.5" },
    @{ label = "off-100";        args = "--path off" },
    @{ label = "gpu-100-dx12";   args = "--path gpu --backend dx12" },
    @{ label = "cpu-100-naive";  args = "--path cpu --naive-upload" },
    @{ label = "gpu-100-a11y";   args = "--path gpu --accesskit" },
    @{ label = "gpu-100-rep";    args = "--path gpu" },
    @{ label = "cpu-100-rep";    args = "--path cpu" }
)
if ($Only.Count -gt 0) { $runs = $runs | Where-Object { $Only -contains $_.label } }

function Measure-Counters([int]$ProcessId, [int]$Samples) {
    $own = "\GPU Engine(pid_$($ProcessId)_*)\Utilization Percentage"
    $all3d = "\GPU Engine(*engtype_3D)\Utilization Percentage"
    $mem = "\GPU Process Memory(pid_$($ProcessId)_*)\Dedicated Usage"
    # The GPU counter sets are not localised; "\Processor(...)" is (German Windows: "\Prozessor"),
    # so the machine load comes from the app (GetSystemTimes) instead.
    $rows = @()
    $sets = Get-Counter -Counter $own, $all3d, $mem -SampleInterval 1 -MaxSamples $Samples -ErrorAction SilentlyContinue
    foreach ($set in $sets) {
        $s = $set.CounterSamples
        $mine = $s | Where-Object { $_.Path -like "*pid_$($ProcessId)_*utilization percentage" }
        $rows += [pscustomobject]@{
            own3d   = ($mine | Where-Object { $_.Path -like "*engtype_3d*" } | Measure-Object CookedValue -Sum).Sum
            ownCopy = ($mine | Where-Object { $_.Path -like "*engtype_copy*" } | Measure-Object CookedValue -Sum).Sum
            all3d   = ($s | Where-Object { $_.Path -like "*engtype_3d*utilization percentage" } | Measure-Object CookedValue -Sum).Sum
            gpuMemMB = (($s | Where-Object { $_.Path -like "*gpu process memory*" } | Measure-Object CookedValue -Sum).Sum) / 1MB
        }
    }
    return $rows
}

function Stat($values) {
    $v = @($values | Where-Object { $_ -ne $null } | Sort-Object)
    if ($v.Count -eq 0) { return @{ mean = $null; p95 = $null; max = $null } }
    $mean = ($v | Measure-Object -Average).Average
    $p95 = $v[[math]::Min($v.Count - 1, [math]::Round(($v.Count - 1) * 0.95))]
    return @{ mean = [math]::Round($mean, 2); p95 = [math]::Round($p95, 2); max = [math]::Round($v[-1], 2) }
}

$summary = "$OutDir\summary.md"
if (-not (Test-Path $summary)) {
    "| Lauf | Prozess-CPU (1 Kern = 100 %) | Bildzeit Mittel / p95 (ms) | UI-Bilder/s | Videobilder/s | Arbeitsspeicher WS / privat (MB) | GPU 3D / Copy (Prozess, %) | GPU 3D gesamt (%) | GPU-Speicher (MB) | System-CPU (%) |" | Out-File $summary -Encoding utf8
    "|---|---|---|---|---|---|---|---|---|---|" | Out-File $summary -Encoding utf8 -Append
}

foreach ($run in $runs) {
    $label = $run.label
    $report = "$OutDir\raw\$label.app.json"
    if (Test-Path $report) { Remove-Item $report }
    $argList = "--size 1920x1080 --borderless --bench $Seconds --warmup $Warmup --report $report --label $label $($run.args)"
    Write-Host "== $label : $argList"
    $p = Start-Process -FilePath $Exe -ArgumentList $argList -PassThru -RedirectStandardError "$OutDir\raw\$label.log"
    Start-Sleep -Seconds ($Warmup + 1)
    $t0 = $p.TotalProcessorTime
    $w0 = Get-Date
    $rows = Measure-Counters -ProcessId $p.Id -Samples ($Seconds - 3)
    $p.Refresh()
    $cpuScript = ($p.TotalProcessorTime - $t0).TotalSeconds / ((Get-Date) - $w0).TotalSeconds * 100
    $p | Wait-Process -Timeout ($Seconds + 60)
    if (-not (Test-Path $report)) { Write-Warning "no app report for $label"; continue }
    $app = Get-Content $report -Raw | ConvertFrom-Json
    $own3d = Stat ($rows | ForEach-Object { $_.own3d })
    $ownCopy = Stat ($rows | ForEach-Object { $_.ownCopy })
    $all3d = Stat ($rows | ForEach-Object { $_.all3d })
    $gpuMem = Stat ($rows | ForEach-Object { $_.gpuMemMB })
    $combined = [pscustomobject]@{
        app = $app
        counters = [pscustomobject]@{
            samples = $rows.Count
            gpu_3d_process_pct = $own3d
            gpu_copy_process_pct = $ownCopy
            gpu_3d_all_processes_pct = $all3d
            gpu_dedicated_mem_process_mb = $gpuMem
            process_cpu_pct_one_core_by_script = [math]::Round($cpuScript, 1)
        }
    }
    $combined | ConvertTo-Json -Depth 6 | Out-File "$OutDir\$label.json" -Encoding utf8
    $row = "| {0} | {1:N0} % (Skript: {2:N0} %) | {3:N2} / {4:N2} | {5:N1} | {6:N0} | {7:N0} / {8:N0} | {9:N1} / {10:N1} | {11:N1} | {12:N0} | {13:N0} |" -f `
        $label, $app.process_cpu_pct_of_one_core, $cpuScript, $app.frame_cpu_ms.mean, $app.frame_cpu_ms.p95, `
        $app.ui_fps, $app.video_frames_displayed_per_s, $app.working_set_mb.mean, $app.private_mb.mean, `
        $own3d.mean, $ownCopy.mean, $all3d.mean, $gpuMem.mean, $app.system_cpu_pct_all_processes
    $row | Out-File $summary -Encoding utf8 -Append
    Write-Host $row
    Start-Sleep -Seconds 3
}
