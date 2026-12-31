# kite-space standalone binary installer (Windows PowerShell)
# Usage: irm https://raw.githubusercontent.com/matiasts4/kite-space/main/install.ps1 | iex
$ErrorActionPreference = 'Stop'

$Repo = if ($env:KITE_SPACE_REPO) { $env:KITE_SPACE_REPO } else { 'matiasts4/kite-space' }
$Version = if ($env:KITE_SPACE_VERSION) { $env:KITE_SPACE_VERSION } else { 'latest' }
$InstallDir = if ($env:KITE_SPACE_INSTALL_DIR) { $env:KITE_SPACE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'kite-space\bin' }

$Arch = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()) {
  'arm64' { 'aarch64' }
  default { 'x86_64' }
}

$Target = "$Arch-pc-windows-msvc"
$Archive = "kite-space-$Target.zip"
$BaseUrl = if ($Version -eq 'latest') {
  "https://github.com/$Repo/releases/latest/download"
} else {
  "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("kite-space-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
  $ArchivePath = Join-Path $TmpDir $Archive
  $ShaPath = "$ArchivePath.sha256"

  Write-Host "Downloading kite-space ($Target)..."
  Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
  Invoke-WebRequest -Uri "$BaseUrl/$Archive.sha256" -OutFile $ShaPath -UseBasicParsing

  $ExpectedSha = ((Get-Content -Raw $ShaPath).Trim() -split '\s+')[0].ToLowerInvariant()
  $ActualSha = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
  if ($ExpectedSha -ne $ActualSha) {
    throw "SHA-256 verification failed! expected=$ExpectedSha actual=$ActualSha"
  }

  Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
  New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
  $DestExe = Join-Path $InstallDir 'kite-space.exe'
  Copy-Item -Path (Join-Path $TmpDir 'kite-space.exe') -Destination $DestExe -Force

  $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  $Segments = @()
  if ($UserPath) {
    $Segments = $UserPath -split ';' | Where-Object { $_.Trim() -ne '' }
  }
  if (-not ($Segments -contains $InstallDir)) {
    $NewPath = (($Segments + $InstallDir) -join ';')
    [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
    $env:Path = "$InstallDir;$env:Path"
    Write-Host "Added $InstallDir to User PATH."
  }

  Write-Host "Installed: $DestExe"
  & $DestExe --version
  Write-Host ""
  Write-Host "Next step: run 'kite-space matrix' to inspect your coding hosts, then 'kite-space setup' to wire optimal hooks/plugins."
} finally {
  Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
}
