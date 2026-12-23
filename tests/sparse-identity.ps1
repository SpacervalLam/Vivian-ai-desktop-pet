# Run after package:sparse. Use the real signed artifact, mock all deployment and registry changes.
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
$work = Join-Path $repo 'tmp\sparse'
$scriptPath = Join-Path $work 'identity-test.ps1'
Copy-Item (Join-Path $repo 'src-tauri\windows\sparse-identity.ps1') $scriptPath
$rootPath = Join-Path $repo 'src-tauri\target\release'
$mt = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\mt.exe' |
    Sort-Object FullName -Descending | Select-Object -First 1
$embedded = Join-Path $work 'embedded.xml'
& $mt.FullName -nologo "-inputresource:$rootPath\vivian.exe;#1" "-out:$embedded"
if ($LASTEXITCODE) { throw 'Cannot extract EXE manifest' }
$desktop = ([xml](Get-Content $embedded -Raw -Encoding UTF8)).assembly.msix
Add-Type -AssemblyName System.IO.Compression.FileSystem
$package = [IO.Compression.ZipFile]::OpenRead((Join-Path $work 'identity.msix'))
try {
    if (!$package.GetEntry('AppxSignature.p7x') -or $package.GetEntry('vivian.exe')) {
        throw 'Expected signed sparse MSIX'
    }
    $reader = [IO.StreamReader]::new($package.GetEntry('AppxManifest.xml').Open())
    try { $manifest = ([xml]$reader.ReadToEnd()).Package } finally { $reader.Dispose() }
} finally { $package.Dispose() }
if (!$desktop -or $desktop.publisher -cne $manifest.Identity.Publisher -or
    $desktop.packageName -cne $manifest.Identity.Name -or
    $desktop.applicationId -cne $manifest.Applications.Application.Id -or
    $manifest.Properties.AllowExternalContent -ne 'true' -or
    'microphone' -notin $manifest.Capabilities.DeviceCapability.Name) {
    throw 'Sparse identity mismatch or missing microphone capability'
}
'EXE and signed identity package manifests match'
$env:LOCALAPPDATA = $work
$global:registration = $null
$global:owner = $null
$global:adds = 0
$global:removes = 0
function Get-AppxPackage($Name) {
    if ($Name -ne 'com.vivian.desktop.identity') { throw 'Unexpected package name' }
    $global:registration
}
function Add-AppxPackage($Path, $ExternalLocation) {
    if ($ExternalLocation -ne $rootPath -or !(Test-Path $Path)) { throw 'Invalid registration parameters' }
    $global:adds++
    $global:registration = [pscustomobject]@{
        Version=$identity.Version; Publisher=$identity.Publisher; Status='Ok'; PackageFullName="test_$($identity.Version)"
    }
}
function Remove-AppxPackage($Package) {
    if ($Package -ne $global:registration.PackageFullName) { throw 'Wrong package' }
    $global:removes++
    $global:registration = $null
}
function Get-ItemProperty($LiteralPath) { $global:owner }
function New-Item($Path, [switch]$Force) { $global:owner = @{} }
function Set-ItemProperty($LiteralPath, $Name, $Value) { $global:owner[$Name] = $Value }
function Remove-Item($LiteralPath) { $global:owner = $null }
function Invoke-Identity($operation, $folder = $rootPath) {
    & $scriptPath -Action $operation -Root $folder
    if ($LASTEXITCODE -eq 1) { throw (Get-Content "$work\Vivian-identity.log" -Tail 1) }
}
Invoke-Identity Register
Invoke-Identity Register
if ($adds -ne 1 -or $owner.Root -ne $rootPath) { throw 'Reinstall failed' }
$registration.Version = '0.0.0.1'
Invoke-Identity Register
if ($adds -ne 2 -or $removes) { throw 'Upgrade failed' }
Invoke-Identity Unregister 'C:\another-installation'
if ($removes) { throw 'Removed another installation' }
Invoke-Identity Unregister
Invoke-Identity Unregister
if ($removes -ne 1 -or $owner -or $registration) { throw 'Uninstall failed' }
'Identity lifecycle checks passed'
