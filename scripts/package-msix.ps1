[CmdletBinding()]
param(
    [switch]$Sparse,
    [switch]$SkipBuild,
    [switch]$DebugBuild,
    [switch]$Install,
    [string]$Publisher = "CN=Vivian",
    [string]$CertPath = "",
    [string]$CertPassword = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TauriDir = Join-Path $RepoRoot "src-tauri"
$ManifestTemplate = Join-Path $TauriDir "msix\AppxManifest.xml"
$IconsDir = Join-Path $TauriDir "icons"
$RemoteFrontendDir = Join-Path $TauriDir "src\remote\frontend"
$StageDir = Join-Path $RepoRoot "tmp\msix-stage"
$ReleaseDir = Join-Path $RepoRoot "release"
$DevCertDir = Join-Path $TauriDir "msix\.dev-cert"
if ($Sparse) {
    if ($Install -or $DebugBuild) { throw 'Use the EXE installer for sparse packages.' }
    $ManifestTemplate = Join-Path $TauriDir 'msix\SparseManifest.xml'
    $StageDir = Join-Path $RepoRoot 'tmp\sparse-stage'
    $ReleaseDir = Join-Path $RepoRoot 'tmp\sparse'
    if ($env:VIVIAN_SPARSE_PFX) { $CertPath = $env:VIVIAN_SPARSE_PFX }
    if ($env:VIVIAN_SPARSE_PASSWORD) { $CertPassword = $env:VIVIAN_SPARSE_PASSWORD }
    if ($env:VIVIAN_SPARSE_PUBLISHER) { $Publisher = $env:VIVIAN_SPARSE_PUBLISHER }
}

function Find-WindowsSdkTool {
    param([Parameter(Mandatory)][string]$ToolName)
    $kitsRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
    if (-not (Test-Path $kitsRoot)) {
        throw "未找到 Windows SDK 目录 ($kitsRoot)，请安装 Windows 10/11 SDK。"
    }
    $candidates = Get-ChildItem -Path $kitsRoot -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName "x64\$ToolName" } |
        Where-Object { Test-Path $_ }
    $found = $candidates | Select-Object -First 1
    if (-not $found) {
        throw "在 Windows SDK 中未找到 x64\$ToolName，请检查 SDK 安装。"
    }
    return $found
}

function New-DevPfx {
    param([string]$Path, [string]$Subject, [string]$Password)

    # 仅在内存中创建密钥，不向 CurrentUser 或 LocalMachine 写入证书。
    $rsa = [Security.Cryptography.RSA]::Create(2048)
    try {
        $request = [Security.Cryptography.X509Certificates.CertificateRequest]::new(
            $Subject, $rsa, [Security.Cryptography.HashAlgorithmName]::SHA256,
            [Security.Cryptography.RSASignaturePadding]::Pkcs1)
        $usage = [Security.Cryptography.OidCollection]::new()
        [void]$usage.Add([Security.Cryptography.Oid]::new("1.3.6.1.5.5.7.3.3"))
        $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($usage, $false))
        $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new("DigitalSignature", $true))
        $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true))
        $now = [DateTimeOffset]::UtcNow
        $cert = $request.CreateSelfSigned($now.AddMinutes(-5), $now.AddYears(1))
        try {
            if ($cert.Subject -cne $Subject) {
                throw "请使用规范格式的 -Publisher '$($cert.Subject)'"
            }
            $bytes = $cert.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $Password)
            $stream = [IO.File]::Open($Path, [IO.FileMode]::CreateNew)
            try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
        } finally { $cert.Dispose() }
    } finally { $rsa.Dispose() }
}

function Read-SigningCertificate {
    param([string]$Path, [string]$Password, [string]$Subject, [switch]$Development)

    try {
        $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
            $Path, $Password, [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::EphemeralKeySet)
    } catch {
        throw "无法读取 PFX '$Path'，请检查文件和 -CertPassword。$($_.Exception.Message)"
    }
    try {
        $hint = if ($Development) {
            "如需重新生成，请先将旧 PFX 安全移出 .dev-cert，再重新运行。"
        } else { "请提供有效的 -CertPath。" }
        if (-not $cert.HasPrivateKey) { throw "证书缺少签名私钥。$hint" }
        if ($cert.Subject -cne $Subject) {
            throw "PFX Subject '$($cert.Subject)' 与 Publisher '$Subject' 不匹配，请核对 -Publisher。$hint"
        }
        $now = Get-Date
        if ($now -ge $cert.NotAfter) { throw "证书已过期 ($($cert.NotAfter))。$hint" }
        if ($now -lt $cert.NotBefore) { throw "证书尚未生效 ($($cert.NotBefore))，请检查系统时间。$hint" }
        return [pscustomobject]@{ Thumbprint = $cert.Thumbprint; PublicBytes = $cert.RawData }
    } finally { $cert.Dispose() }
}

$makeAppx = Find-WindowsSdkTool -ToolName "makeappx.exe"
$signTool = Find-WindowsSdkTool -ToolName "signtool.exe"
Write-Host "[MSIX] makeappx: $makeAppx"
Write-Host "[MSIX] signtool: $signTool"

# 读取版本号（MSIX 要求四段式 X.Y.Z.0）
$tauriConf = Get-Content (Join-Path $TauriDir "tauri.conf.json") -Raw -Encoding UTF8 | ConvertFrom-Json
$rawVersion = [string]$tauriConf.version
$msixVersion = if ($rawVersion -match '^\d+\.\d+\.\d+$') { "$rawVersion.0" } else { $rawVersion }

$development = [string]::IsNullOrWhiteSpace($CertPath)
if ($development) {
    $CertPath = Join-Path $DevCertDir "vivian-dev.pfx"
    $cerPath = Join-Path $DevCertDir "vivian-dev.cer"
    if ([string]::IsNullOrWhiteSpace($CertPassword)) { $CertPassword = "vivian-dev-msix" }
    if (-not (Test-Path -LiteralPath $CertPath)) {
        New-Item -ItemType Directory -Path $DevCertDir -Force | Out-Null
        New-DevPfx -Path $CertPath -Subject $Publisher -Password $CertPassword
    }
} else {
    $CertPath = (Resolve-Path -LiteralPath $CertPath).ProviderPath
    if ($CertPath.StartsWith("$StageDir\", [StringComparison]::OrdinalIgnoreCase)) {
        throw "暂存目录将在打包前清空，请将 PFX 移到安全位置。"
    }
}
$signer = Read-SigningCertificate -Path $CertPath -Password $CertPassword -Subject $Publisher -Development:$development

# 1. 构建应用（除非指定 -SkipBuild）
if (-not $Sparse -and -not $SkipBuild) {
    Push-Location $RepoRoot
    try {
        if ($DebugBuild) {
            Write-Host "[MSIX] 构建前端与 Debug 可执行文件..."
            npm run build
            if ($LASTEXITCODE -ne 0) { throw "前端构建失败" }
            cargo build --manifest-path src-tauri/Cargo.toml --bin vivian
            if ($LASTEXITCODE -ne 0) { throw "Cargo Debug 构建失败" }
        } else {
            Write-Host "[MSIX] 构建前端与 Release 可执行文件..."
            npm run tauri:build -- --no-bundle
            if ($LASTEXITCODE -ne 0) { throw "Tauri Release 构建失败" }
        }
    } finally {
        Pop-Location
    }
}

$profileDir = if ($DebugBuild) { "debug" } else { "release" }
$exePath = Join-Path $TauriDir "target\$profileDir\vivian.exe"
if (-not $Sparse -and -not (Test-Path $exePath)) {
    throw "未找到可执行文件: $exePath（请先构建或去掉 -SkipBuild）"
}

# 2. 准备 MSIX 暂存目录
if (Test-Path $StageDir) {
    Remove-Item -Path $StageDir -Recurse -Force
}
New-Item -ItemType Directory -Path (Join-Path $StageDir "Assets") -Force | Out-Null

# 渲染 AppxManifest.xml
$manifestXml = Get-Content $ManifestTemplate -Raw -Encoding UTF8
$manifestXml = $manifestXml.Replace("{{VERSION}}", $msixVersion).Replace("{{PUBLISHER}}", [Security.SecurityElement]::Escape($Publisher))
[System.IO.File]::WriteAllText((Join-Path $StageDir "AppxManifest.xml"), $manifestXml, [System.Text.UTF8Encoding]::new($false))

# 复制主程序与运行时依赖
if (-not $Sparse) {
Copy-Item -Path $exePath -Destination (Join-Path $StageDir "vivian.exe") -Force
$webviewLoader = Join-Path $TauriDir "target\$profileDir\WebView2Loader.dll"
if (Test-Path $webviewLoader) {
    Copy-Item -Path $webviewLoader -Destination (Join-Path $StageDir "WebView2Loader.dll") -Force
}

# 复制 Tauri bundle.resources (remote/frontend)
if (Test-Path $RemoteFrontendDir) {
    $remoteTarget = Join-Path $StageDir "remote\frontend"
    New-Item -ItemType Directory -Path $remoteTarget -Force | Out-Null
    Copy-Item -Path (Join-Path $RemoteFrontendDir "*") -Destination $remoteTarget -Recurse -Force -Exclude "*.pfx","*.p12"
}

}
# 复制 MSIX 图标资产
$logoFiles = @(
    "StoreLogo.png",
    "Square44x44Logo.png",
    "Square71x71Logo.png",
    "Square150x150Logo.png"
)
foreach ($logo in $logoFiles) {
    $src = Join-Path $IconsDir $logo
    if (-not (Test-Path $src)) {
        throw "缺少 MSIX 图标文件: $src"
    }
    Copy-Item -Path $src -Destination (Join-Path $StageDir "Assets\$logo") -Force
}

# 3. 打包 .msix
New-Item -ItemType Directory -Path $ReleaseDir -Force | Out-Null
$suffix = if ($DebugBuild) { "debug" } else { "x64" }
$msixPath = Join-Path $ReleaseDir "Vivian_${rawVersion}_${suffix}.msix"

if ($Sparse) {
    $msixPath = Join-Path $ReleaseDir 'identity.msix'
    & $makeAppx pack /o /nv /d $StageDir /p $msixPath
} else {
    & $makeAppx pack /o /d $StageDir /p $msixPath
}
if ($LASTEXITCODE -ne 0) {
    throw "makeappx 打包失败 (exit $LASTEXITCODE)"
}

# 4. 锁定已检查的签名证书，避免多证书 PFX 导出错误的公钥。
$signArgs = @("sign", "/fd", "SHA256", "/f", $CertPath, "/sha1", $signer.Thumbprint)
if ($CertPassword.Length -gt 0) { $signArgs += @("/p", $CertPassword) }
& $signTool @signArgs $msixPath
if ($LASTEXITCODE -ne 0) { throw "signtool 签名失败 (exit $LASTEXITCODE)" }

if (-not $development) {
    $cerPath = [IO.Path]::ChangeExtension($msixPath, ".cer")
}
if ($cerPath -eq $CertPath) { throw "公钥输出路径与 PFX 冲突，请移走外部 PFX。" }
[IO.File]::WriteAllBytes($cerPath, $signer.PublicBytes)
Write-Host "[MSIX] 打包并签名成功: $msixPath" -ForegroundColor Green
Write-Host "[MSIX] 公钥证书: $cerPath (指纹 $($signer.Thumbprint))"

# 5. 仅检查信任，管理员运行时也不自动导入证书。
$trusted = Test-Path -LiteralPath "Cert:\LocalMachine\TrustedPeople\$($signer.Thumbprint)"
if (-not $trusted -and -not $development) {
    # Windows PowerShell 5.1 会将重定向的 stderr 转为错误记录。
    $trusted = & {
        $ErrorActionPreference = "Continue"
        & $signTool verify /pa /q $msixPath 2>&1 | Out-Null
        return $LASTEXITCODE -eq 0
    }
}
if ($Sparse) {
    if (-not $development -and -not $trusted) { throw 'Untrusted signing certificate.' }
    # Pin the actual package signer in the bootstrapper only for local test builds.
    $publicDer = if ($development) { $signer.PublicBytes } else { @() }
    [IO.File]::WriteAllBytes((Join-Path $ReleaseDir 'setup.cer'), [byte[]]@($publicDer))
    return
}
if (-not $trusted) {
    Write-Warning "未确认本机信任。请先核对来源和指纹。仅对可信的自签名证书，在管理员 PowerShell 手动执行以下命令。CA 签发的证书请检查证书链。"
    Write-Host "Import-Certificate -FilePath '$($cerPath.Replace("'", "''"))' -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
    if ($Install) { throw "未安装。确认信任后请重新运行 -Install。" }
}
if ($Install) {
    Add-AppxPackage -Path $msixPath -ForceApplicationShutdown
    Write-Host "[MSIX] 安装完成！请从 Windows 开始菜单启动 Vivian 以启用 Package Identity。" -ForegroundColor Green
} else {
    Write-Host "[MSIX] 确认信任后可双击安装，或运行以下命令"
    Write-Host "Add-AppxPackage -Path '$($msixPath.Replace("'", "''"))' -ForceApplicationShutdown"
}
