# Fails when a Windows openclank binary would route MXC's events to Windows's
# diagnostic data: when it holds the provider group that MXC's signed
# telemetry component names, which a routed build writes into its event
# providers. The group is read from the component in the locked mxc-sdk, so
# a new group is still found. Runs from the repository's root, as the
# release workflow and CI run it.

param([Parameter(Mandatory)] [string] $Binary)

$ErrorActionPreference = 'Stop'

$metadata = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$sdk = $metadata.packages | Where-Object { $_.name -eq 'mxc-sdk' } | Select-Object -First 1
if (-not $sdk) { throw 'mxc-sdk is not in the dependency graph' }
$components = Get-ChildItem -Path (Join-Path (Split-Path $sdk.manifest_path) 'resources\telemetry-component') -Recurse -Filter 'mxc_telemetry.dll'
if (-not $components) { throw "mxc-sdk $($sdk.version) bundles no telemetry component to read its group from" }

# Bytes as Latin-1 text, one character a byte, so a search finds bytes.
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$binaryText = $latin1.GetString([System.IO.File]::ReadAllBytes((Resolve-Path $Binary)))
foreach ($component in $components) {
    $componentText = $latin1.GetString([System.IO.File]::ReadAllBytes($component.FullName))
    $group = [regex]::Match($componentText, '1;([0-9a-fA-F-]{36});').Groups[1].Value
    if (-not $group) { throw "no provider group in $($component.FullName)" }
    $asBytes = $latin1.GetString(([guid] $group).ToByteArray())
    if ($binaryText.Contains($asBytes) -or $binaryText.IndexOf($group, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "$Binary is routed: it holds MXC's provider group $group, so its events would reach Windows's diagnostic data"
    }
}
Write-Output "$Binary is unrouted: it holds no provider group of MXC's telemetry component"
