$ErrorActionPreference = "Stop"
# 版本号单一来源：apps/desktop/Cargo.toml 的 [package].version（tauri.conf.json 不再写 version）
$desktopCargo = Get-Content "apps/desktop/Cargo.toml" -Raw
$versionMatch = [regex]::Match($desktopCargo, '(?m)^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { throw "无法从 apps/desktop/Cargo.toml 读取版本号" }
$version = $versionMatch.Groups[1].Value
$distDir = "dist/v$version"

Write-Host "1. 开始构建前端..."
Set-Location apps/desktop
node ui/build.mjs
if ($LASTEXITCODE -ne 0) { throw "前端构建失败" }

Write-Host "2. 开始构建 Tauri 应用 (NSIS)..."
if (Get-Command tauri -ErrorAction SilentlyContinue) {
    tauri build --bundles nsis
} else {
    & ".\node_modules\.bin\tauri.cmd" build --bundles nsis
}
if ($LASTEXITCODE -ne 0) { throw "Tauri 构建失败" }

Write-Host "3. 归档产物到 $distDir..."
Set-Location ../..
if (!(Test-Path $distDir)) { New-Item -ItemType Directory -Path $distDir | Out-Null }

# 0.2.11 起 Release 产物统一带 Windows 平台标识：BookShelf-Windows-v<版本>-Setup.exe / BookShelf-Windows-v<版本>-Portable.zip
$nsisExe = "target/release/bundle/nsis/BookShelf_${version}_x64-setup.exe"
$setupName = "BookShelf-Windows-v$version-Setup.exe"
if (Test-Path $nsisExe) {
    Copy-Item $nsisExe (Join-Path $distDir $setupName) -Force
    Write-Host "已复制 NSIS 安装包到 $distDir/$setupName"
} else {
    Write-Host "未找到 NSIS 安装包，构建可能失败。"
}

$portableName = "BookShelf-Windows-v$version-Portable.zip"
$portableZip = "target/release/$portableName"
# 每次都重新打包，避免复用上一次构建的旧 zip
if (Test-Path $portableZip) { Remove-Item $portableZip -Force }
Write-Host "-- 生成便携版 zip"
$stage = Join-Path $env:TEMP ("bookshelf-portable-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item "target/release/bookshelf-desktop.exe" (Join-Path $stage "bookshelf-desktop.exe")
Copy-Item "target/release/ui" (Join-Path $stage "ui") -Recurse -Force
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $portableZip -Force
Remove-Item $stage -Recurse -Force
if (Test-Path $portableZip) {
    Copy-Item $portableZip (Join-Path $distDir $portableName) -Force
    Write-Host "已复制便携版 zip 到 $distDir/$portableName"
}

Write-Host "v$version 发布构建完成，产物位于 $distDir"

# 4. SHA256SUMS + BUILD-MANIFEST.json（版本号与文件名必须与当前版本一致）
function Get-Sha256([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $hash = $sha.ComputeHash([System.IO.File]::ReadAllBytes($Path))
    return ([BitConverter]::ToString($hash)).Replace('-', '')
}
$setupPath = Join-Path $distDir $setupName
$portablePath = Join-Path $distDir $portableName
$setupHash = Get-Sha256 $setupPath
$portableHash = Get-Sha256 $portablePath
$sums = @(
    ("{0} *{1}" -f $setupHash, $setupName),
    ("{0} *{1}" -f $portableHash, $portableName)
)
Set-Content -LiteralPath (Join-Path $distDir "SHA256SUMS") -Value $sums -Encoding ascii

$frontRoot = (Resolve-Path "apps/desktop/ui/dist").Path
$frontHashes = @()
foreach ($f in Get-ChildItem -LiteralPath $frontRoot -Recurse -File) {
    $rel = $f.FullName.Substring($frontRoot.Length).TrimStart('\', '/') -replace '/', '\'
    $frontHashes += [ordered]@{ path = $rel; sha256 = (Get-Sha256 $f.FullName) }
}

# 用便携包里的 ui/ 逐项复核前端文件，确认打包内容与源码构建一致
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path $portablePath).Path)
$sha = [System.Security.Cryptography.SHA256]::Create()
foreach ($item in $frontHashes) {
    $entryName = "ui/" + ($item.path -replace '\\', '/')
    $entry = $zip.GetEntry($entryName)
    if (-not $entry) { $zip.Dispose(); throw "便携包缺少前端文件：$entryName" }
    $stream = $entry.Open()
    $hash = ([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-', '')
    $stream.Close()
    if ($hash -ne $item.sha256) { $zip.Dispose(); throw "便携包前端哈希不一致：$entryName" }
}
$zip.Dispose()
Write-Host "已复核 $($frontHashes.Count) 个前端文件（便携包）"
$manifest = [ordered]@{
    app = "BookShelf"
    version = $version
    built_at = (Get-Date).ToString("o")
    installer = $setupName
    portable = $portableName
    installer_sha256 = $setupHash
    portable_sha256 = $portableHash
    frontend_verified_from_installer = $false
    frontend_verified_from_portable = $true
    frontend_files = $frontHashes
}
$manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $distDir "BUILD-MANIFEST.json") -Encoding utf8
Write-Host "已更新 SHA256SUMS 与 BUILD-MANIFEST.json"
