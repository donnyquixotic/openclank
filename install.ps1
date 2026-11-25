# Installs oclank on Windows from a release: picks this machine's archive,
# checks it against the release's SHA256SUMS, and puts oclank.exe in
# ~\.local\bin.
#
#   irm https://oclank.ai/install.ps1 | iex
#
# $env:OCLANK_INSTALL_DIR  installs somewhere else
# $env:OCLANK_VERSION      installs that release, such as 0.1.0, not the latest
# $env:OCLANK_DOWNLOAD_URL fetches the archives and SHA256SUMS from that
#                          address, or from that folder
#
# Running it again updates. The new binary replaces the old one only once its
# sum matches, so a failed update leaves the working install in place. It
# throws rather than exits on a failure, since `iex` runs it in your shell,
# and keeps its settings and functions in its own scope for the same reason.

& {
    $ErrorActionPreference = 'Stop'
    $repository = 'https://github.com/donnyquixotic/openclank'

    function Get-Release([string] $From, [string] $Name, [string] $To) {
        if ($From -match '^[a-z][a-z0-9+.-]*://') {
            try {
                Invoke-WebRequest -UseBasicParsing -Uri "$From/$Name" -OutFile $To
            } catch {
                throw "oclank install: can't download $From/$Name"
            }
        } elseif (Test-Path -LiteralPath (Join-Path $From $Name)) {
            Copy-Item -LiteralPath (Join-Path $From $Name) -Destination $To
        } else {
            throw "oclank install: there is no $Name in $From"
        }
    }

    $architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
    $target = switch ($architecture.ToString()) {
        'X64' { 'x86_64-pc-windows-msvc' }
        'Arm64' { 'aarch64-pc-windows-msvc' }
        default { throw "oclank install: there is no release for Windows on $architecture; build it from source with: cargo install --locked --git $repository oclank --config `"env.MXC_TELEMETRY_COMPONENT_PATH=''`"" }
    }
    $from = if ($env:OCLANK_DOWNLOAD_URL) {
        $env:OCLANK_DOWNLOAD_URL
    } elseif ($env:OCLANK_VERSION) {
        "$repository/releases/download/v$($env:OCLANK_VERSION.TrimStart('v'))"
    } else {
        "$repository/releases/latest/download"
    }
    $dir = if ($env:OCLANK_INSTALL_DIR) { $env:OCLANK_INSTALL_DIR } else { Join-Path $HOME '.local\bin' }

    $work = Join-Path ([System.IO.Path]::GetTempPath()) "oclank-install-$([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        Get-Release $from 'SHA256SUMS' (Join-Path $work 'SHA256SUMS')
        $pattern = "^([0-9a-f]{64})  (oclank-(\S+)-$([regex]::Escape($target))\.zip)$"
        $found = Get-Content -LiteralPath (Join-Path $work 'SHA256SUMS') |
            ForEach-Object { if ($_ -match $pattern) { $Matches } } |
            Select-Object -First 1
        if (-not $found) { throw "oclank install: the release has no archive for $target" }
        $sum, $archive, $version = $found[1], $found[2], $found[3]
        $downloaded = Join-Path $work $archive
        Get-Release $from $archive $downloaded
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $downloaded).Hash.ToLowerInvariant() -ne $sum) {
            throw "oclank install: $archive doesn't match its sum in SHA256SUMS, so nothing was installed; run this again, and report it if it fails again"
        }
        Expand-Archive -LiteralPath $downloaded -DestinationPath (Join-Path $work 'unpacked')

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $new = Join-Path $dir '.oclank.new.exe'
        Copy-Item -LiteralPath (Join-Path $work 'unpacked\oclank.exe') -Destination $new -Force
        try {
            Move-Item -LiteralPath $new -Destination (Join-Path $dir 'oclank.exe') -Force
        } catch {
            Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue
            throw "oclank install: can't replace $(Join-Path $dir 'oclank.exe'), which is probably running; close it and run this again"
        }
        Write-Host "Installed oclank $version in $dir"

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
