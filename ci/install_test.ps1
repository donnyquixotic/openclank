# Pins install.ps1's behavior against releases made in a temporary folder:
# this machine's archive is found and installed, a newer one replaces it, a
# mismatched sum installs nothing and leaves an install as it was, and the
# PATH line, which works for a folder with an apostrophe, is printed only
# when needed, `iex` leaves the caller's shell as it was, a session with
# PSReadLine, as every console has, installs too, and each architecture Windows
# names gets its own archive or is told there is none. Runs from the
# repository's root in the PowerShell given as -Shell, as CI runs it in Windows
# PowerShell 5.1 and in PowerShell 7.

param([string] $Shell = 'pwsh')

$ErrorActionPreference = 'Stop'
$root = (Get-Location).Path
$work = Join-Path ([System.IO.Path]::GetTempPath()) "openclank-install-test-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $work | Out-Null
$script:failures = 0
$target = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -eq 'Arm64') {
    'aarch64-pc-windows-msvc'
} else {
    'x86_64-pc-windows-msvc'
}

function Check([string] $What, $Got, $Expected) {
    if ("$Got" -eq "$Expected") {
        Write-Output "ok   $What"
    } else {
        Write-Output "FAIL $What`n  expected: $Expected`n  got:      $Got"
        $script:failures++
    }
}

# A release of version $Version in folder $Folder: an archive for $Target
# holding a stand-in openclank.exe that names its version, and SHA256SUMS.
function Release([string] $Version, [string] $Folder, [string] $Target = $script:target) {
    $staging = Join-Path $Folder 'staging'
    New-Item -ItemType Directory -Force -Path $staging | Out-Null
    Set-Content -LiteralPath (Join-Path $staging 'openclank.exe') -Value "openclank $Version" -NoNewline
    $archive = "openclank-$Version-$target.zip"
    Compress-Archive -Path (Join-Path $staging 'openclank.exe') -DestinationPath (Join-Path $Folder $archive)
    Remove-Item -LiteralPath $staging -Recurse
    $sum = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $Folder $archive)).Hash.ToLowerInvariant()
    Set-Content -LiteralPath (Join-Path $Folder 'SHA256SUMS') -Value "$sum  $archive"
}

# Runs install.ps1 from release folder $From into $Into, with $Into on the
# PATH when $OnPath says; gives its output and whether it succeeded. The
# session runs $Before first, when given.
function Install([string] $From, [string] $Into, [bool] $OnPath, [string] $Before) {
    $script = Join-Path $root 'install.ps1'
    $run = if ($Before) {
        '-Command', "$Before; & '$script'"
    } else {
        '-File', $script
    }
    $env:OPENCLANK_DOWNLOAD_URL = $From
    $env:OPENCLANK_INSTALL_DIR = $Into
    $saved = $env:Path
    if ($OnPath) { $env:Path = "$Into;$env:Path" }
    try {
        $out = & $Shell -NoProfile -ExecutionPolicy Bypass @run 2>&1 | Out-String
        [pscustomobject] @{ Output = $out.Trim(); Succeeded = ($LASTEXITCODE -eq 0) }
    } finally {
        $env:Path = $saved
        Remove-Item Env:OPENCLANK_DOWNLOAD_URL, Env:OPENCLANK_INSTALL_DIR
    }
}

# The folder that the PATH line in install.ps1's $Output adds, read as
# PowerShell reads the line, or the line's parse error.
function Added([string] $Output) {
    $line = ($Output -split "`r?`n") | Where-Object { $_ -match 'SetEnvironmentVariable' } | Select-Object -First 1
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseInput($line, [ref] $null, [ref] $errors)
    if ($errors) { return "$($errors[0].Message)" }
    $ast.FindAll({ $args[0] -is [System.Management.Automation.Language.StringConstantExpressionAst] }, $true) |
        Where-Object { $_.Value.EndsWith(';') } | ForEach-Object { $_.Value.TrimEnd(';') } | Select-Object -First 1
}

function Installed([string] $Into) {
    Get-Content -LiteralPath (Join-Path $Into 'openclank.exe') -Raw -ErrorAction SilentlyContinue
}

# Shadows the cmdlet install.ps1 reads Windows's architecture with.
function Naming([string] $Architecture) {
    "function Get-ItemPropertyValue { '$Architecture' }"
}

try {
    $bin = Join-Path $work "O'Neil\bin"
    Release '1.0.0' (Join-Path $work 'one')
    Release '2.0.0' (Join-Path $work 'two')
    $first = Install (Join-Path $work 'one') $bin $false
    Check 'this machine''s archive installs' (Installed $bin) 'openclank 1.0.0'
    Check 'a first install says what it installed' ($first.Output -split "`r?`n")[0] "Installed openclank 1.0.0 in $bin"
    Check 'a folder off PATH gets the line that adds it' (Added $first.Output) $bin
    $second = Install (Join-Path $work 'two') $bin $true
    Check 'a newer release replaces the install' (Installed $bin) 'openclank 2.0.0'
    Check 'a folder on PATH gets no line' (($second.Output -split "`r?`n").Count) 1

    $bad = Join-Path $work 'bad'
    Release '3.0.0' $bad
    # The archive changes after it was summed.
    Add-Content -LiteralPath (Join-Path $bad "openclank-3.0.0-$target.zip") -Value 'x'
    $mismatched = Install $bad $bin $false
    Check 'a mismatched sum fails' $mismatched.Succeeded $false
    Check 'a mismatched sum says so' ([bool]($mismatched.Output -match "doesn't match its sum")) $true
    Check 'a mismatched sum keeps the install as it was' (Installed $bin) 'openclank 2.0.0'
    $fresh = Join-Path $work 'fresh'
    $none = Install $bad $fresh $false
    Check 'a mismatched sum installs nothing' "$($none.Succeeded) $(@(Get-ChildItem -LiteralPath $fresh -Force -ErrorAction SilentlyContinue).Count)" 'False 0'

    $console = Join-Path $work 'console'
    $null = Install (Join-Path $work 'two') $console $true 'Import-Module PSReadLine'
    Check 'a session with PSReadLine installs' (Installed $console) 'openclank 2.0.0'

    $env:OPENCLANK_DOWNLOAD_URL = Join-Path $work 'two'
    $env:OPENCLANK_INSTALL_DIR = Join-Path $work 'piped'
    $left = & $Shell -NoProfile -Command {
        param($script)
        Import-Module PSReadLine
        Get-Content -Raw -LiteralPath $script | Invoke-Expression 6> $null
        "$ErrorActionPreference $([bool](Get-Command Get-Release -ErrorAction SilentlyContinue))"
    } -args (Join-Path $root 'install.ps1')
    Remove-Item Env:OPENCLANK_DOWNLOAD_URL, Env:OPENCLANK_INSTALL_DIR
    Check 'iex leaves the shell''s settings and functions as they were' ($left | Select-Object -Last 1) 'Continue False'
    Check 'iex installs' (Installed (Join-Path $work 'piped')) 'openclank 2.0.0'

    $empty = Join-Path $work 'empty'
    New-Item -ItemType Directory -Path $empty | Out-Null
    Set-Content -LiteralPath (Join-Path $empty 'SHA256SUMS') -Value ''
    $missing = Install $empty (Join-Path $work 'never') $false
    Check 'a release without this machine''s archive says so' ([bool]($missing.Output -match "no archive for $target")) $true

    foreach ($known in @(@('AMD64', 'x86_64-pc-windows-msvc'), @('ARM64', 'aarch64-pc-windows-msvc'))) {
        $architecture, $its = $known
        $folder = Join-Path $work $architecture
        Release '4.0.0' $folder $its
        $into = Join-Path $folder 'bin'
        $null = Install $folder $into $true (Naming $architecture)
        Check "Windows on $architecture installs the $its archive" (Installed $into) 'openclank 4.0.0'
    }
    $x86 = Install (Join-Path $work 'two') (Join-Path $work 'never') $true (Naming 'x86')
    Check 'Windows on x86 fails' $x86.Succeeded $false
    Check 'Windows on x86 is told there is no release' ([bool]($x86.Output -match 'there is no release for Windows on x86')) $true
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($script:failures -ne 0) {
    Write-Output "$($script:failures) check(s) failed"
    exit 1
}
# The last install, meant to fail, would otherwise leave its exit code.
exit 0
