[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Register','Unregister')][string]$Action,
    [Parameter(Mandatory)][string]$Root
)
$ErrorActionPreference = 'Stop'
$name = 'com.vivian.desktop.identity'
$key = 'HKCU:\Software\Vivian\SparseIdentity'
$log = Join-Path $env:LOCALAPPDATA 'Vivian-identity.log'

try {
    $state = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
    if ($Action -eq 'Unregister') {
        if (!$state -or $state.Root -ne $Root) { return }
        $owned = Get-AppxPackage -Name $name | Where-Object PackageFullName -eq $state.FullName
        if ($owned) { Remove-AppxPackage -Package $owned.PackageFullName }
        Remove-Item -LiteralPath $key
        return
    }
    if ([Environment]::OSVersion.Version.Build -lt 19041) { throw 'Windows build 19041 or newer required.' }
    if (!(Test-Path -LiteralPath (Join-Path $Root 'vivian.exe') -PathType Leaf)) { throw 'Missing vivian.exe' }
    $path = Join-Path $PSScriptRoot 'identity.msix'
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    # Windows deployment validates package trust, including TrustedPeople test certificates.
    if (!$signature.SignerCertificate) { throw 'Missing package signature.' }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($path)
    try {
        $reader = [IO.StreamReader]::new($zip.GetEntry('AppxManifest.xml').Open())
        try { $identity = ([xml]$reader.ReadToEnd()).Package.Identity } finally { $reader.Dispose() }
    } finally { $zip.Dispose() }
    if ($identity.Name -ne $name) { throw 'Unexpected identity package.' }
    function Get-VivianIdentity {
        Get-AppxPackage -Name $name | Where-Object Publisher -eq $identity.Publisher
    }
    $existing = Get-VivianIdentity
    if ($existing -and $state.FullName -ne $existing.PackageFullName) { throw 'Identity owned by another installation.' }
    if ($existing -and [version]$existing.Version -gt [version]$identity.Version) { throw 'Newer identity already registered.' }
    if ($existing -and $existing.Version -eq $identity.Version) {

        if ($state.Root -eq $Root -and $existing.Status -eq 'Ok') { return }
        Remove-AppxPackage -Package $existing.PackageFullName
    }
    Add-AppxPackage -Path $path -ExternalLocation $Root
    $installed = Get-VivianIdentity
    if (!$installed -or $installed.Version -ne $identity.Version -or $installed.Status -ne 'Ok') {
        throw 'Package registration verification failed.'
    }
    if (!$state) { New-Item -Path $key -Force | Out-Null }
    Set-ItemProperty -LiteralPath $key -Name Root -Value $Root
    Set-ItemProperty -LiteralPath $key -Name FullName -Value $installed.PackageFullName
    Add-Content -LiteralPath $log -Value "$(Get-Date -Format o) Registered $($installed.PackageFullName) at $Root"
} catch {
    Add-Content -LiteralPath $log -Value "$(Get-Date -Format o) $Action failed: $_"
    exit 1
}
