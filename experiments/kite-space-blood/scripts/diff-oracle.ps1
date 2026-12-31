param(
    [string]$BloodExe = "C:\Users\PC\Desktop\Proyectos\kite-space\.kite\blood-wt\experiments\kite-space-blood\bin\kite-space-blood.exe",
    [string]$RustExe  = "C:\Users\PC\Desktop\Proyectos\kite\src-tauri\target\release\kite-space.exe"
)

$ErrorActionPreference = "Continue"
$results = @()

function Invoke-Cli([string]$Exe, [string[]]$CliArgs, [string]$StdinData = "") {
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
    $p = [System.Diagnostics.Process]::Start($psi)
    if (-not [string]::IsNullOrEmpty($StdinData)) {
        $p.StandardInput.Write($StdinData)
    }
    $p.StandardInput.Close()
    $stdout = $p.StandardOutput.ReadToEnd()
    $stderr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    return [pscustomobject]@{
        ExitCode = $p.ExitCode
        Stdout   = $stdout.Trim()
        Stderr   = $stderr.Trim()
    }
}

function Add-Check([string]$Name, [bool]$Pass, [string]$BloodInfo, [string]$RustInfo) {
    $script:results += [pscustomobject]@{
        Check  = $Name
        Pass   = $Pass
        Blood  = $BloodInfo
        Rust   = $RustInfo
    }
    $tag = if ($Pass) { "PASS" } else { "FAIL" }
    Write-Output "[$tag] $Name | Blood: $BloodInfo | Rust: $RustInfo"
}

$tmpRoot = Join-Path $env:TEMP ("ks-oracle-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tmpRoot | Out-Null

try {
    # 1. Non-git repo -> exit 4
    $nonGit = Join-Path $tmpRoot "not-a-repo"
    New-Item -ItemType Directory -Force -Path $nonGit | Out-Null
    $b1 = Invoke-Cli $BloodExe @("--repo", $nonGit, "--json", "probe")
    $r1 = Invoke-Cli $RustExe  @("--repo", $nonGit, "--json", "probe")
    Add-Check "non-git-exit-4" ($b1.ExitCode -eq 4 -and $r1.ExitCode -eq 4) "exit=$($b1.ExitCode)" "exit=$($r1.ExitCode)"

    # Setup separate clean git repos for Blood and Rust
    function New-TestRepo([string]$Name) {
        $dir = Join-Path $tmpRoot $Name
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        git -C $dir init -b main | Out-Null
        git -C $dir config user.name "Oracle Test"
        git -C $dir config user.email "oracle@kite.local"
        Set-Content -Path (Join-Path $dir "src.rs") -Value "pub fn hello() -> i32 { 1 }`n"
        Set-Content -Path (Join-Path $dir "conflict.rs") -Value "pub fn shared() -> i32 { 0 }`n"
        git -C $dir add -A | Out-Null
        git -C $dir commit -m "init" | Out-Null
        return $dir
    }

    $bRepo = New-TestRepo "repo-blood"
    $rRepo = New-TestRepo "repo-rust"

    # 2. probe --json
    $bp = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "probe")
    $rp = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "probe")
    $bpObj = $bp.Stdout | ConvertFrom-Json
    $rpObj = $rp.Stdout | ConvertFrom-Json
    $bpOk = ($bp.ExitCode -eq 0) -and ($bpObj.schemaVersion -eq "1.0") -and ($bpObj.ok -eq $true)
    $rpOk = ($rp.ExitCode -eq 0) -and ($rpObj.schemaVersion -eq "1.0") -and ($rpObj.ok -eq $true)
    Add-Check "probe-json-envelope" ($bpOk -and $rpOk) "exit=$($bp.ExitCode)" "exit=$($rp.ExitCode)"

    # 3. begin
    $bb = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "begin", "--agent", "oracle-a", "--intent", "add feature", "--strategy", "plain")
    $rb = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "begin", "--agent", "oracle-a", "--intent", "add feature", "--strategy", "plain")
    $bbObj = $bb.Stdout | ConvertFrom-Json
    $rbObj = $rb.Stdout | ConvertFrom-Json
    $bTx = $bbObj.data.tx.txId
    $bWt = $bbObj.data.workspacePath
    $rTx = $rbObj.data.tx.txId
    $rWt = $rbObj.data.workspacePath
    Add-Check "begin" ($bb.ExitCode -eq 0 -and $rb.ExitCode -eq 0 -and $bTx -and $rTx) "tx=$bTx" "tx=$rTx"

    # Edit a file in each slot
    Set-Content -Path (Join-Path $bWt "src.rs") -Value "pub fn hello(x: i32) -> i32 { x + 1 }`n"
    Set-Content -Path (Join-Path $rWt "src.rs") -Value "pub fn hello(x: i32) -> i32 { x + 1 }`n"

    # 4. claim
    $bc = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "claim", $bTx, "--path", "src.rs", "--mode", "write")
    $rc = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "claim", $rTx, "--path", "src.rs", "--mode", "write")
    Add-Check "claim" ($bc.ExitCode -eq 0 -and $rc.ExitCode -eq 0) "exit=$($bc.ExitCode)" "exit=$($rc.ExitCode)"

    # 5. sync
    $bs = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "sync", $bTx)
    $rs = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "sync", $rTx)
    Add-Check "sync" ($bs.ExitCode -eq 0 -and $rs.ExitCode -eq 0) "exit=$($bs.ExitCode)" "exit=$($rs.ExitCode)"

    # 6. radar
    $br = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "radar", "--format", "json")
    $rr = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "radar", "--format", "json")
    Add-Check "radar" ($br.ExitCode -eq 0 -and $rr.ExitCode -eq 0 -and $br.Stdout -match $bTx -and $rr.Stdout -match $rTx) "exit=$($br.ExitCode)" "exit=$($rr.ExitCode)"

    # 7. inspect traversal rejection -> exit 2
    $bi = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "inspect", $bTx, "--file", "../escape")
    $ri = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "inspect", $rTx, "--file", "../escape")
    Add-Check "inspect-traversal-exit-2" ($bi.ExitCode -eq 2 -and $ri.ExitCode -eq 2) "exit=$($bi.ExitCode)" "exit=$($ri.ExitCode)"

    # 8. check-overlap
    $bo = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "check-overlap", $bTx)
    $ro = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "check-overlap", $rTx)
    Add-Check "check-overlap" ($bo.ExitCode -eq 0 -and $ro.ExitCode -eq 0) "exit=$($bo.ExitCode)" "exit=$($ro.ExitCode)"

    # 9. verify
    $bv = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "verify", $bTx, "--check", "unit", "--exit-code", "0")
    $rv = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "verify", $rTx, "--check", "unit", "--exit-code", "0")
    Add-Check "verify" ($bv.ExitCode -eq 0 -and $rv.ExitCode -eq 0) "exit=$($bv.ExitCode)" "exit=$($rv.ExitCode)"

    # 10. land (clean commit on target ref)
    $bl = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "land", $bTx, "--target", "refs/heads/kite-space/integration", "--require-evidence")
    $rl = Invoke-Cli $RustExe  @("--repo", $rRepo, "--json", "land", $rTx, "--target", "refs/heads/kite-space/integration", "--require-evidence")
    $bRef = (git -C $bRepo show-ref --verify refs/heads/kite-space/integration 2>$null)
    $rRef = (git -C $rRepo show-ref --verify refs/heads/kite-space/integration 2>$null)
    Add-Check "land-clean-ref" ($bl.ExitCode -eq 0 -and $rl.ExitCode -eq 0 -and [bool]$bRef -and [bool]$rRef) "exit=$($bl.ExitCode)" "exit=$($rl.ExitCode)"

    # 11. conflict scenario -> exit 3, slot preserved
    $bc1 = (Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "begin", "--agent", "c1", "--intent", "edit1", "--strategy", "plain")).Stdout | ConvertFrom-Json
    $bc2 = (Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "begin", "--agent", "c2", "--intent", "edit2", "--strategy", "plain")).Stdout | ConvertFrom-Json
    Set-Content -Path (Join-Path $bc1.data.workspacePath "conflict.rs") -Value "pub fn shared() -> i32 { 100 }`n"
    Set-Content -Path (Join-Path $bc2.data.workspacePath "conflict.rs") -Value "pub fn shared() -> i32 { 200 }`n"
    $bl1 = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "land", $bc1.data.tx.txId, "--target", "refs/heads/kite-space/conflict-test")
    $bl2 = Invoke-Cli $BloodExe @("--repo", $bRepo, "--json", "land", $bc2.data.tx.txId, "--target", "refs/heads/kite-space/conflict-test")
    $bPreserved = Test-Path $bc2.data.workspacePath

    $rc1 = (Invoke-Cli $RustExe @("--repo", $rRepo, "--json", "begin", "--agent", "c1", "--intent", "edit1", "--strategy", "plain")).Stdout | ConvertFrom-Json
    $rc2 = (Invoke-Cli $RustExe @("--repo", $rRepo, "--json", "begin", "--agent", "c2", "--intent", "edit2", "--strategy", "plain")).Stdout | ConvertFrom-Json
    Set-Content -Path (Join-Path $rc1.data.workspacePath "conflict.rs") -Value "pub fn shared() -> i32 { 100 }`n"
    Set-Content -Path (Join-Path $rc2.data.workspacePath "conflict.rs") -Value "pub fn shared() -> i32 { 200 }`n"
    $rl1 = Invoke-Cli $RustExe @("--repo", $rRepo, "--json", "land", $rc1.data.tx.txId, "--target", "refs/heads/kite-space/conflict-test")
    $rl2 = Invoke-Cli $RustExe @("--repo", $rRepo, "--json", "land", $rc2.data.tx.txId, "--target", "refs/heads/kite-space/conflict-test")
    $rPreserved = Test-Path $rc2.data.workspacePath

    Add-Check "land-conflict-exit-3-preserved" ($bl1.ExitCode -eq 0 -and $bl2.ExitCode -eq 3 -and $bPreserved -and $rl1.ExitCode -eq 0 -and $rl2.ExitCode -eq 3 -and $rPreserved) "l1=$($bl1.ExitCode),l2=$($bl2.ExitCode),kept=$bPreserved" "l1=$($rl1.ExitCode),l2=$($rl2.ExitCode),kept=$rPreserved"

    # 12. hook claude-worktree-create -> stdin JSON per Claude Code WorktreeCreate spec, raw path ONLY on stdout
    $bHookIn = (@{ cwd = $bRepo; name = "wt-check" } | ConvertTo-Json -Compress)
    $rHookIn = (@{ cwd = $rRepo; name = "wt-check" } | ConvertTo-Json -Compress)
    $bh = Invoke-Cli $BloodExe @("hook", "claude-worktree-create") $bHookIn
    $rh = Invoke-Cli $RustExe  @("hook", "claude-worktree-create") $rHookIn
    $bhExists = if ([string]::IsNullOrWhiteSpace($bh.Stdout)) { $false } else { Test-Path $bh.Stdout }
    $rhExists = if ([string]::IsNullOrWhiteSpace($rh.Stdout)) { $false } else { Test-Path $rh.Stdout }
    $bhOk = ($bh.ExitCode -eq 0) -and (-not $bh.Stdout.StartsWith("{")) -and $bhExists
    $rhOk = ($rh.ExitCode -eq 0) -and (-not $rh.Stdout.StartsWith("{")) -and $rhExists
    Add-Check "hook-claude-raw-path" ($bhOk -and $rhOk) "exit=$($bh.ExitCode),exists=$bhExists" "exit=$($rh.ExitCode),exists=$rhExists"

    $failed = @($results | Where-Object { -not $_.Pass }).Count
    Write-Output "SUMMARY: $($results.Count - $failed)/$($results.Count) PASS"
    if ($failed -gt 0) { exit 1 }
} finally {
    Remove-Item -Recurse -Force -Path $tmpRoot -ErrorAction SilentlyContinue
}
