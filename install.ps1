# Installs openclank on Windows from a release: picks this machine's archive,
# checks it against the release's SHA256SUMS, and puts openclank.exe in
# ~\.local\bin.
#
#   irm https://openclank.ai/install.ps1 | iex
#
# $env:OPENCLANK_INSTALL_DIR  installs somewhere else
# $env:OPENCLANK_VERSION      installs that release, such as 1.0.0, not the latest
# $env:OPENCLANK_DOWNLOAD_URL fetches the archives and SHA256SUMS from that
#                          address, or from that folder
#
# Running it again updates. The new binary replaces the old one only once its
# sum matches, so a failed update leaves the working install in place. It
# throws rather than exits on a failure, since `iex` runs it in your shell,
# and keeps its settings and functions in its own scope for the same reason.

& {
    $ErrorActionPreference = 'Stop'
    # Windows PowerShell 5.1 draws its progress bar slowly enough to slow the download.
    $ProgressPreference = 'SilentlyContinue'
    $repository = 'https://github.com/donnyquixotic/openclank'

    function Get-Release([string] $From, [string] $Name, [string] $To) {
        if ($From -match '^[a-z][a-z0-9+.-]*://') {
            try {
                Invoke-WebRequest -UseBasicParsing -Uri "$From/$Name" -OutFile $To
            } catch {
                throw "openclank install: can't download $From/$Name"
            }
        } elseif (Test-Path -LiteralPath (Join-Path $From $Name)) {
            Copy-Item -LiteralPath (Join-Path $From $Name) -Destination $To
        } else {
            throw "openclank install: there is no $Name in $From"
        }
    }

    # What Windows itself runs on, also from an emulated or 32-bit PowerShell,
    # whose own PROCESSOR_ARCHITECTURE differs. RuntimeInformation.OSArchitecture
    # won't do: in a Windows PowerShell 5.1 console, PSReadLine's own type of that
    # name, which has no such property, takes its place.
    $architecture = Get-ItemPropertyValue 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' PROCESSOR_ARCHITECTURE
    $target = switch ($architecture) {
        'AMD64' { 'x86_64-pc-windows-msvc' }
        'ARM64' { 'aarch64-pc-windows-msvc' }
        default { throw "openclank install: there is no release for Windows on $architecture; build it from source with: cargo install --locked --git $repository openclank --config `"env.MXC_TELEMETRY_COMPONENT_PATH=''`"" }
    }
    $from = if ($env:OPENCLANK_DOWNLOAD_URL) {
        $env:OPENCLANK_DOWNLOAD_URL
    } elseif ($env:OPENCLANK_VERSION) {
        "$repository/releases/download/v$($env:OPENCLANK_VERSION.TrimStart('v'))"
    } else {
        "$repository/releases/latest/download"
    }
    $dir = if ($env:OPENCLANK_INSTALL_DIR) { $env:OPENCLANK_INSTALL_DIR } else { Join-Path $HOME '.local\bin' }

    $work = Join-Path ([System.IO.Path]::GetTempPath()) "openclank-install-$([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        Get-Release $from 'SHA256SUMS' (Join-Path $work 'SHA256SUMS')
        $pattern = "^([0-9a-f]{64})  (openclank-(\S+)-$([regex]::Escape($target))\.zip)$"
        $found = Get-Content -LiteralPath (Join-Path $work 'SHA256SUMS') |
            ForEach-Object { if ($_ -match $pattern) { $Matches } } |
            Select-Object -First 1
        if (-not $found) { throw "openclank install: the release has no archive for $target" }
        $sum, $archive, $version = $found[1], $found[2], $found[3]
        $downloaded = Join-Path $work $archive
        Get-Release $from $archive $downloaded
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $downloaded).Hash.ToLowerInvariant() -ne $sum) {
            throw "openclank install: $archive doesn't match its sum in SHA256SUMS, so nothing was installed; run this again, and report it if it fails again"
        }
        Expand-Archive -LiteralPath $downloaded -DestinationPath (Join-Path $work 'unpacked')

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $new = Join-Path $dir '.openclank.new.exe'
        Copy-Item -LiteralPath (Join-Path $work 'unpacked\openclank.exe') -Destination $new -Force
        try {
            Move-Item -LiteralPath $new -Destination (Join-Path $dir 'openclank.exe') -Force
        } catch {
            Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue
            throw "openclank install: can't replace $(Join-Path $dir 'openclank.exe'), which is probably running; close it and run this again"
        }
        Write-Host "Installed openclank $version in $dir"

        $path = [Environment]::GetEnvironmentVariable('Path', 'User')
        if (-not (($path -split ';') -contains $dir) -and -not (($env:Path -split ';') -contains $dir)) {
            Write-Host "$dir is not on your PATH. To add it, run:"
            $literal = $dir -replace "'", "''"
            Write-Host "  [Environment]::SetEnvironmentVariable('Path', '$literal;' + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
            Write-Host 'and open a new terminal.'
        }
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
