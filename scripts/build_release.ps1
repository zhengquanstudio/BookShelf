$ErrorActionPreference = "Stop"
$version = "0.1.91"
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
if (Test-Path $nsisExe) {
    Copy-Item $nsisExe "$distDir/"
    Write-Host "已复制 NSIS 安装包到 $distDir"
} else {
    Write-Host "未找到 NSIS 安装包，构建可能失败。"
}

$portableZip = "target/release/BookShelf-portable-windows-$version.zip"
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
    Copy-Item $portableZip "$distDir/"
    Write-Host "已复制便携版 zip 到 $distDir"
}

Write-Host "v$version 发布构建完成，产物位于 $distDir"
