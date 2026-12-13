$ErrorActionPreference = "Stop"
$version = "0.2.0"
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

$nsisExe = "target/release/bundle/nsis/BookShelf_${version}_x64-setup.exe"
$setupName = "BookShelf_${version}_Windows_64_setup.exe"
if (Test-Path $nsisExe) {
    Copy-Item $nsisExe (Join-Path $distDir $setupName) -Force
    Write-Host "已复制 NSIS 安装包到 $distDir/$setupName"
} else {
    Write-Host "未找到 NSIS 安装包，构建可能失败。"
}

$portableName = "BookShelf_${version}_Windows_64_portable.zip"
$portableZip = "target/release/$portableName"
if (!(Test-Path $portableZip)) {
    Write-Host "-- 生成便携版 zip"
    $stage = Join-Path $env:TEMP ("bookshelf-portable-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    Copy-Item "target/release/bookshelf-desktop.exe" (Join-Path $stage "BookShelf.exe")
    Copy-Item "target/release/ui" (Join-Path $stage "ui") -Recurse
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $portableZip -Force
    Remove-Item $stage -Recurse -Force
}
if (Test-Path $portableZip) {
    Copy-Item $portableZip (Join-Path $distDir $portableName) -Force
    Write-Host "已复制便携版 zip 到 $distDir/$portableName"
}

Write-Host "v$version 发布构建完成，产物位于 $distDir"
