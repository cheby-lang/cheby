# Installs the Cheby toolchain on Windows from the repository's GitHub Releases
# (D-3242), as install.sh does on macOS and Linux:
#
#   irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1 | iex
#
# With options:
#
#   & ([scriptblock]::Create((irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1))) -Nightly
#
#   -Nightly          the newest nightly instead of the newest stable release
#   -Version VERSION  that stable release, such as 0.1.0
#   -NoModifyPath     do not add the directory to the user's PATH
#
# CHEBY_HOME, by default .cheby in the user's profile, is where the toolchain
# goes, as bin\cheby.exe. CHEBY_RELEASES_URL replaces
# https://github.com/cheby-lang/cheby/releases, for tests. To uninstall,
# delete CHEBY_HOME and remove its bin from the user's PATH.
#
# It runs in Windows PowerShell 5.1 and in PowerShell 7, needs no administrator
# and changes no execution policy. It holds ASCII only, since Windows
# PowerShell reads a file without a byte-order mark in the system's code page.

[CmdletBinding(PositionalBinding = $false)]
param(
  [switch] $Nightly,
  [string] $Version = '',
  [switch] $NoModifyPath,
  [switch] $Help
)

# A block of its own, so that nothing of it stays in the caller's session.
& {
  param([bool] $Nightly, [string] $Version, [bool] $ModifyPath, [bool] $Help)

  $ErrorActionPreference = 'Stop'

  function Say([string] $text) {
    Write-Host $text
  }

  # Not exit, which would close the window of an "irm | iex".
  function Fail([string] $text) {
    throw "error: $text"
  }

  if ($Help) {
    Say 'Installs the Cheby toolchain into $env:CHEBY_HOME\bin, by default $env:USERPROFILE\.cheby\bin.'
    Say ''
    Say '  -Nightly          the newest nightly instead of the newest stable release'
    Say '  -Version VERSION  that stable release, such as 0.1.0'
    Say "  -NoModifyPath     do not add the directory to the user's PATH"
    return
  }
  $Version = $Version -replace '^v', ''
  if ($Nightly -and $Version) {
    Fail '-Nightly and -Version cannot be used together'
  }

  # The archive for this machine (D-2114). The registry has the machine's own
  # architecture. The environment of a 32-bit PowerShell, or of one for x64 on
  # arm64, has the emulated one.
  $machine = [Microsoft.Win32.Registry]::GetValue(
    'HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Session Manager\Environment',
    'PROCESSOR_ARCHITECTURE', '')
  $arch = switch ($machine) {
    'ARM64' { 'aarch64' }
    'AMD64' { 'x86_64' }
    default { Fail "there is no release for Windows on '$machine': releases are for x64 and arm64" }
  }
  $asset = "cheby-$arch-pc-windows-msvc.tar.gz"

  $releases = 'https://github.com/cheby-lang/cheby/releases'
  if ($env:CHEBY_RELEASES_URL) { $releases = $env:CHEBY_RELEASES_URL }
  $base = if ($Version) { "$releases/download/v$Version" }
  elseif ($Nightly) { "$releases/download/nightly" }
  else { "$releases/latest/download" }

  # Windows's own tools, and not Git's, whose tar takes D:\ for a host. A
  # 32-bit PowerShell sees the system's directory under another name.
  $system = Join-Path $env:SystemRoot 'System32'
  if (-not [Environment]::Is64BitProcess) { $system = Join-Path $env:SystemRoot 'Sysnative' }
  $curl = Join-Path $system 'curl.exe'
  $tar = Join-Path $system 'tar.exe'
  foreach ($tool in $curl, $tar) {
    if (-not [IO.File]::Exists($tool)) {
      Fail "$tool is missing: the installer needs Windows 10 version 1803 or newer"
    }
  }

  $root = Join-Path $env:USERPROFILE '.cheby'
  if ($env:CHEBY_HOME) { $root = $env:CHEBY_HOME }
  $root = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($root)
  $bin = Join-Path $root 'bin'
  $exe = Join-Path $bin 'cheby.exe'
  $id = "$PID-$([Guid]::NewGuid().ToString('N'))"
  # Beside the executable, so that the last step is a rename.
  $work = Join-Path $bin ".cheby-update-$id"
  [void] [IO.Directory]::CreateDirectory($work)

  function Get-Asset([string] $name) {
    & $curl --fail --silent --show-error --location --retry 2 --output $name "$base/$name"
    if ($LASTEXITCODE -ne 0) { Fail "cannot download $base/$name" }
  }

  # A file that was just written or run may be open in a virus scanner.
  function Move-File([string] $from, [string] $to) {
    for ($tries = 1; ; $tries++) {
      try {
        [IO.File]::Move($from, $to)
        return
      } catch {
        if ($tries -ge 50) { throw }
        Start-Sleep -Milliseconds 100
      }
    }
  }

  Push-Location -LiteralPath $work
  try {
    Say "downloading $base/$asset"
    Get-Asset $asset
    Get-Asset 'SHA256SUMS'
    $expected = ''
    foreach ($line in [IO.File]::ReadAllLines((Join-Path $work 'SHA256SUMS'))) {
      $sum, $name = $line -split ' [ *]', 2
      if ($name -ceq $asset) { $expected = $sum }
    }
    if (-not $expected) { Fail "the release's SHA256SUMS has no line for $asset" }
    $sha256 = [Security.Cryptography.SHA256]::Create()
    $file = [IO.File]::OpenRead((Join-Path $work $asset))
    try { $actual = [BitConverter]::ToString($sha256.ComputeHash($file)) -replace '-', '' }
    finally { $file.Dispose() }
    if ($actual -ne $expected) {
      Fail "the downloaded $asset does not match its sum in the release's SHA256SUMS"
    }

    [void] [IO.Directory]::CreateDirectory((Join-Path $work 'unpacked'))
    & $tar -xzf $asset -C unpacked
    if ($LASTEXITCODE -ne 0) { Fail "cannot unpack $asset" }
    $new = ''
    foreach ($dir in [IO.Directory]::GetDirectories((Join-Path $work 'unpacked'), 'cheby-*')) {
      $new = Join-Path (Join-Path $dir 'bin') 'cheby.exe'
    }
    if (-not $new -or -not [IO.File]::Exists($new)) {
      Fail "the release's archive holds no bin\cheby.exe"
    }
    $installed = & $new --version
    if ($LASTEXITCODE -ne 0) { Fail 'the downloaded cheby does not run on this system' }

    # Windows does not replace a running program, but it renames one. The names
    # and the lock are those of "cheby self update" (D-3243), which waits for
    # this file, and the next cheby deletes the old one.
    $lock = $null
    for ($tries = 1; -not $lock; $tries++) {
      try {
        $lock = [IO.File]::Open((Join-Path $bin '.cheby-update.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
      } catch {
        if ($tries -ge 600) { Fail "another update of $exe does not end" }
        Start-Sleep -Milliseconds 100
      }
    }
    try {
      $old = Join-Path $bin ".cheby-old-$id.exe"
      $replaces = [IO.File]::Exists($exe)
      if ($replaces) { Move-File $exe $old }
      try {
        Move-File $new $exe
      } catch {
        if ($replaces) { Move-File $old $exe }
        throw
      }
      foreach ($left in [IO.Directory]::GetFiles($bin, '.cheby-old-*.exe')) {
        # One that still runs stays.
        try { [IO.File]::Delete($left) } catch { continue }
      }
    } finally {
      $lock.Dispose()
    }
    Say "installed $installed as $exe"
  } finally {
    Pop-Location
    # What a virus scanner still holds, "cheby self update" deletes later.
    try { [IO.Directory]::Delete($work, $true) } catch { $null = $_ }
  }

  function Test-OnPath([string] $path) {
    foreach ($entry in $path -split ';') {
      $entry = [Environment]::ExpandEnvironmentVariables($entry).Trim('"', ' ').TrimEnd('\')
      if ($entry -eq $bin) { return $true }
    }
    return $false
  }

  if (-not (Test-OnPath $env:Path)) {
    if ($ModifyPath) {
      # The registry's text as it is, so that %NAME% in another entry stays.
      $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
      try {
        $path = [string] $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (Test-OnPath $path) {
          Say "your user PATH already has $bin; open a new terminal to use cheby"
        } else {
          $kind = 'ExpandString'
          if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
          $key.SetValue('Path', ("$bin;$path").TrimEnd(';'), $kind)
          # .NET tells the desktop that the environment changed, so that new
          # terminals see it.
          $signal = "CHEBY_INSTALL_$PID"
          [Environment]::SetEnvironmentVariable($signal, '1', 'User')
          [Environment]::SetEnvironmentVariable($signal, [NullString]::Value, 'User')
          Say "added $bin to your user PATH; open a new terminal, or run: `$env:Path = '$bin;' + `$env:Path"
        }
      } finally {
        $key.Dispose()
      }
    } else {
      Say "$bin is not on PATH; add it to use cheby"
    }
  }

  Say 'run "cheby new hello" to start a package, and "cheby guide" for what differs from other languages'
} $Nightly.IsPresent $Version (-not $NoModifyPath) $Help.IsPresent
