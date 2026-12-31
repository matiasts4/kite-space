param(
    [string]$RustExe  = "C:\Users\PC\Desktop\Proyectos\kite\src-tauri\target\release\kite-space.exe",
    [string]$BloodExe = "C:\Users\PC\Desktop\Proyectos\kite-space\.kite\blood-wt\experiments\kite-space-blood\bin\kite-space-blood.exe",
    [int]$Trials = 7
)

$ErrorActionPreference = "Stop"

function Invoke-Timed([string]$Exe, [string[]]$CliArgs, [string]$StdinData = "") {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = ($CliArgs | ForEach-Object {
        if ($_ -match '\s|"') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }) -join ' '
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = [System.Diagnostics.Process]::Start($psi)
    if ($StdinData.Length -gt 0) {
        $p.StandardInput.Write($StdinData)
    }
    $p.StandardInput.Close()
    $stdout = $p.StandardOutput.ReadToEnd()
    $stderr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    $sw.Stop()

    return [pscustomobject]@{
        Ms       = [Math]::Round($sw.Elapsed.TotalMilliseconds, 2)
        ExitCode = $p.ExitCode
        Stdout   = $stdout.Trim()
        Stderr   = $stderr.Trim()
    }
}

function Get-Stats([double[]]$Values) {
    $sorted = $Values | Sort-Object
    $n = $sorted.Count
    $median = if ($n % 2 -eq 1) {
        $sorted[[int]($n / 2)]
    } else {
        ($sorted[$n / 2 - 1] + $sorted[$n / 2]) / 2.0
    }
    return [pscustomobject]@{
        N      = $n
        Median = [Math]::Round($median, 2)
        Min    = [Math]::Round($sorted[0], 2)
        Max    = [Math]::Round($sorted[$n - 1], 2)
    }
}

function New-BenchRepo([string]$Path) {
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
    git -C $Path init -b main | Out-Null
    git -C $Path config user.name "Bench Runner"
    git -C $Path config user.email "bench@kitespace.local"
    New-Item -ItemType Directory -Force -Path (Join-Path $Path "src") | Out-Null
    Set-Content -Path (Join-Path $Path "src\auth.rs") -Value "pub fn verify(token: &str) -> bool { !token.is_empty() }`n"
    Set-Content -Path (Join-Path $Path "src\api.rs") -Value "use crate::auth::verify;`npub fn handle(t: &str) -> bool { verify(t) }`n"
    git -C $Path add -A | Out-Null
    git -C $Path commit -m "chore: init bench repo" | Out-Null
}

$tmpRoot = Join-Path $env:TEMP ("ks-ab-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tmpRoot | Out-Null

$rustSize  = (Get-Item $RustExe).Length
$bloodSize = (Get-Item $BloodExe).Length

Write-Output "=== KiteSpace 7-Check Alternating A/B Benchmark (Rust v0.2.0 --release vs Blood v0.0.28 --release) ==="
Write-Output "Trials per workload: $Trials (alternating A, B, A, B...)"
Write-Output "Rust binary : $RustExe ($rustSize bytes)"
Write-Output "Blood binary: $BloodExe ($bloodSize bytes)"
Write-Output ""

try {
    # Warmup 1 run each (unreported) to warm OS file cache identically for both binaries
    $null = Invoke-Timed $RustExe  @("--version")
    $null = Invoke-Timed $BloodExe @("--version")

    # 1. Cold start (--version)
    $rVer = @(); $bVer = @(); $rErr = 0; $bErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        $r = Invoke-Timed $RustExe  @("--version")
        if ($r.ExitCode -ne 0 -or -not $r.Stdout) { $rErr++ } else { $rVer += $r.Ms }
        $b = Invoke-Timed $BloodExe @("--version")
        if ($b.ExitCode -ne 0 -or -not $b.Stdout) { $bErr++ } else { $bVer += $b.Ms }
    }

    # 2. probe --json (real repo + SQLite WAL open + OS/Git detection)
    $probeRepoR = Join-Path $tmpRoot "probe-r"
    $probeRepoB = Join-Path $tmpRoot "probe-b"
    New-BenchRepo $probeRepoR
    New-BenchRepo $probeRepoB
    $null = Invoke-Timed $RustExe  @("--repo", $probeRepoR, "--json", "probe")
    $null = Invoke-Timed $BloodExe @("--repo", $probeRepoB, "--json", "probe")

    $rProbe = @(); $bProbe = @(); $rProbeErr = 0; $bProbeErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        $r = Invoke-Timed $RustExe  @("--repo", $probeRepoR, "--json", "probe")
        if ($r.ExitCode -ne 0 -or $r.Stdout -notmatch '"ok"\s*:\s*true') { $rProbeErr++ } else { $rProbe += $r.Ms }
        $b = Invoke-Timed $BloodExe @("--repo", $probeRepoB, "--json", "probe")
        if ($b.ExitCode -ne 0 -or $b.Stdout -notmatch '"ok"\s*:\s*true') { $bProbeErr++ } else { $bProbe += $b.Ms }
    }

    # 3. Warm-pool begin --json (pre-warmed pool of $Trials slots on each repo)
    $warmRepoR = Join-Path $tmpRoot "warm-r"
    $warmRepoB = Join-Path $tmpRoot "warm-b"
    New-BenchRepo $warmRepoR
    New-BenchRepo $warmRepoB
    $wr = Invoke-Timed $RustExe  @("--repo", $warmRepoR, "--json", "pool", "warm", "--count", "$Trials")
    $wb = Invoke-Timed $BloodExe @("--repo", $warmRepoB, "--json", "pool", "warm", "--count", "$Trials")
    if ($wr.ExitCode -ne 0) { throw "Rust pool warm failed: $($wr.Stderr) $($wr.Stdout)" }
    if ($wb.ExitCode -ne 0) { throw "Blood pool warm failed: $($wb.Stderr) $($wb.Stdout)" }

    $rBegin = @(); $bBegin = @(); $rBeginErr = 0; $bBeginErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        $r = Invoke-Timed $RustExe  @("--repo", $warmRepoR, "--json", "begin", "--agent", "bench-r-$i", "--intent", "task $i", "--strategy", "warm-pool", "--deps", "none")
        if ($r.ExitCode -ne 0 -or $r.Stdout -notmatch '"reusedWarmSlot"\s*:\s*true') { $rBeginErr++ } else { $rBegin += $r.Ms }
        $b = Invoke-Timed $BloodExe @("--repo", $warmRepoB, "--json", "begin", "--agent", "bench-b-$i", "--intent", "task $i", "--strategy", "warm-pool", "--deps", "none")
        if ($b.ExitCode -ne 0 -or $b.Stdout -notmatch '"reusedWarmSlot"\s*:\s*true') { $bBeginErr++ } else { $bBegin += $b.Ms }
    }

    # 4. Radar --format compact (with $Trials live sibling transactions in state.db!)
    $rRadar = @(); $bRadar = @(); $rRadarErr = 0; $bRadarErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        $r = Invoke-Timed $RustExe  @("--repo", $warmRepoR, "radar", "--format", "compact")
        if ($r.ExitCode -ne 0 -or $r.Stdout -notmatch 'kite-space radar') { $rRadarErr++ } else { $rRadar += $r.Ms }
        $b = Invoke-Timed $BloodExe @("--repo", $warmRepoB, "radar", "--format", "compact")
        if ($b.ExitCode -ne 0 -or $b.Stdout -notmatch 'kite-space radar') { $bRadarErr++ } else { $bRadar += $b.Ms }
    }

    # 5. Full transactional cycle (begin warm-pool -> edit -> claim -> sync -> check-overlap -> verify -> land)
    $cycRepoR = Join-Path $tmpRoot "cyc-r"
    $cycRepoB = Join-Path $tmpRoot "cyc-b"
    New-BenchRepo $cycRepoR
    New-BenchRepo $cycRepoB
    $null = Invoke-Timed $RustExe  @("--repo", $cycRepoR, "--json", "pool", "warm", "--count", "1")
    $null = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "pool", "warm", "--count", "1")

    $rCycle = @(); $bCycle = @(); $rCycleErr = 0; $bCycleErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        # Rust trial
        $swR = [System.Diagnostics.Stopwatch]::StartNew()
        $rb1 = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "begin", "--agent", "cyc-r", "--intent", "iter $i", "--strategy", "warm-pool", "--deps", "none")
        $okR = ($rb1.ExitCode -eq 0)
        if ($okR) {
            $rObj = $rb1.Stdout | ConvertFrom-Json
            $rTx = $rObj.data.tx.txId; $rWt = $rObj.data.workspacePath
            Set-Content -Path (Join-Path $rWt "src\auth.rs") -Value "pub fn verify(token: &str, iter: i32) -> bool { !token.is_empty() && iter >= $i }`n"
            $rc = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "claim", $rTx, "--path", "src/auth.rs", "--mode", "write")
            $rs = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "sync", $rTx)
            $ro = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "check-overlap", $rTx, "--pre-land")
            $rv = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "verify", $rTx, "--check", "unit", "--exit-code", "0")
            $rl = Invoke-Timed $RustExe @("--repo", $cycRepoR, "--json", "land", $rTx, "--target", "refs/heads/kite-space/bench-$i", "--require-evidence")
            $okR = ($rc.ExitCode -eq 0 -and $rs.ExitCode -eq 0 -and $ro.ExitCode -eq 0 -and $rv.ExitCode -eq 0 -and $rl.ExitCode -eq 0)
        }
        $swR.Stop()
        if ($okR) { $rCycle += [Math]::Round($swR.Elapsed.TotalMilliseconds, 2) } else { $rCycleErr++ }

        # Blood trial
        $swB = [System.Diagnostics.Stopwatch]::StartNew()
        $bb1 = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "begin", "--agent", "cyc-b", "--intent", "iter $i", "--strategy", "warm-pool", "--deps", "none")
        $okB = ($bb1.ExitCode -eq 0)
        if ($okB) {
            $bObj = $bb1.Stdout | ConvertFrom-Json
            $bTx = $bObj.data.tx.txId; $bWt = $bObj.data.workspacePath
            Set-Content -Path (Join-Path $bWt "src\auth.rs") -Value "pub fn verify(token: &str, iter: i32) -> bool { !token.is_empty() && iter >= $i }`n"
            $bc = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "claim", $bTx, "--path", "src/auth.rs", "--mode", "write")
            $bs = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "sync", $bTx)
            $bo = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "check-overlap", $bTx, "--pre-land")
            $bv = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "verify", $bTx, "--check", "unit", "--exit-code", "0")
            $bl = Invoke-Timed $BloodExe @("--repo", $cycRepoB, "--json", "land", $bTx, "--target", "refs/heads/kite-space/bench-$i", "--require-evidence")
            $okB = ($bc.ExitCode -eq 0 -and $bs.ExitCode -eq 0 -and $bo.ExitCode -eq 0 -and $bv.ExitCode -eq 0 -and $bl.ExitCode -eq 0)
        }
        $swB.Stop()
        if ($okB) { $bCycle += [Math]::Round($swB.Elapsed.TotalMilliseconds, 2) } else { $bCycleErr++ }
    }

    # 6. Claude WorktreeCreate hook latency (pre-warmed pool)
    $hookRepoR = Join-Path $tmpRoot "hook-r"
    $hookRepoB = Join-Path $tmpRoot "hook-b"
    New-BenchRepo $hookRepoR
    New-BenchRepo $hookRepoB
    $null = Invoke-Timed $RustExe  @("--repo", $hookRepoR, "--json", "pool", "warm", "--count", "$Trials")
    $null = Invoke-Timed $BloodExe @("--repo", $hookRepoB, "--json", "pool", "warm", "--count", "$Trials")

    $rHook = @(); $bHook = @(); $rHookErr = 0; $bHookErr = 0
    for ($i = 0; $i -lt $Trials; $i++) {
        $inR = (@{ cwd = $hookRepoR; name = "hk-$i" } | ConvertTo-Json -Compress)
        $r = Invoke-Timed $RustExe  @("hook", "claude-worktree-create") $inR
        if ($r.ExitCode -ne 0 -or -not (Test-Path $r.Stdout)) { $rHookErr++ } else { $rHook += $r.Ms }

        $inB = (@{ cwd = $hookRepoB; name = "hk-$i" } | ConvertTo-Json -Compress)
        $b = Invoke-Timed $BloodExe @("hook", "claude-worktree-create") $inB
        if ($b.ExitCode -ne 0 -or -not (Test-Path $b.Stdout)) { $bHookErr++ } else { $bHook += $b.Ms }
    }

    $rows = @(
        @{ Name = "Cold start (--version)";          R = (Get-Stats $rVer);   RErr = $rErr;      B = (Get-Stats $bVer);   BErr = $bErr }
        @{ Name = "probe --json (SQLite WAL)";       R = (Get-Stats $rProbe); RErr = $rProbeErr; B = (Get-Stats $bProbe); BErr = $bProbeErr }
        @{ Name = "Warm-pool begin --json";          R = (Get-Stats $rBegin); RErr = $rBeginErr; B = (Get-Stats $bBegin); BErr = $bBeginErr }
        @{ Name = "radar --format compact (7 txs)";  R = (Get-Stats $rRadar); RErr = $rRadarErr; B = (Get-Stats $bRadar); BErr = $bRadarErr }
        @{ Name = "Claude WorktreeCreate hook";      R = (Get-Stats $rHook);  RErr = $rHookErr;  B = (Get-Stats $bHook);  BErr = $bHookErr }
        @{ Name = "Full cycle (begin..land, 7 ops)"; R = (Get-Stats $rCycle); RErr = $rCycleErr; B = (Get-Stats $bCycle); BErr = $bCycleErr }
    )

    Write-Output "| Workload | Rust Median (min-max) | Blood Median (min-max) | Ratio (Rust/Blood) | Errors (R/B) |"
    Write-Output "| :--- | ---: | ---: | ---: | :---: |"
    foreach ($row in $rows) {
        $ratio = if ($row.B.Median -gt 0) { [Math]::Round($row.R.Median / $row.B.Median, 2) } else { 0 }
        Write-Output ("| {0} | {1} ms ({2}-{3}) | {4} ms ({5}-{6}) | {7}x | {8}/{9} |" -f `
            $row.Name, $row.R.Median, $row.R.Min, $row.R.Max, `
            $row.B.Median, $row.B.Min, $row.B.Max, $ratio, $row.RErr, $row.BErr)
    }

    Write-Output ""
    Write-Output "=== Blood In-Process CPU Microbenchmark (bench-cpu --iters 500) ==="
    $bCpu = Invoke-Timed $BloodExe @("bench-cpu", "--iters", "500")
    Write-Output $bCpu.Stdout
} finally {
    Remove-Item -Recurse -Force -Path $tmpRoot -ErrorAction SilentlyContinue
}
