# 书格 BookShelf · 发布构建脚本（Windows / NSIS）
#
# 约定（见 docs/03-阶段实施方案/AI指令-v0.1.83-目录统一与左侧精简.md）：
#   - 所有产物只输出到 dist/v<版本号>/
#   - 固定四个文件：
#       BookShelf-Windows-v<版本>-Setup.exe
#       BookShelf-Windows-v<版本>-Portable.zip
#       SHA256SUMS
#       BUILD-MANIFEST.json
#   - 发布前必须把安装包解包，逐项比对实际打入的前端文件与源码哈希。
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1 -Version 0.1.84
#   powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1 -SevenZip "C:\Program Files\7-Zip\7z.exe"
#
# 说明：-SevenZip 不传时依次尝试 PATH、Program Files、Program Files (x86)。
param(
  [string]$Version,
  [string]$SevenZip
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $Version) {
  # 版本号单一来源：apps/desktop/Cargo.toml 的 [package].version（tauri.conf.json 不再写 version）
  $desktopCargo = Get-Content "apps/desktop/Cargo.toml" -Raw
  $versionMatch = [regex]::Match($desktopCargo, '(?m)^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"')
  if (-not $versionMatch.Success) { throw "无法从 apps/desktop/Cargo.toml 读取版本号" }
  $Version = $versionMatch.Groups[1].Value
}
Write-Host "== 书格发布构建 v$Version =="

function Find-SevenZip {
  param([string]$Hint)
  $candidates = @()
  if ($Hint) { $candidates += $Hint }
  $cmd = Get-Command 7z.exe -ErrorAction SilentlyContinue
  if ($cmd) { $candidates += $cmd.Source }
  $candidates += @(
    "C:\Program Files\7-Zip\7z.exe",
    "C:\Program Files (x86)\7-Zip\7z.exe"
  )
  foreach ($p in $candidates) {
    if ($p -and (Test-Path -LiteralPath $p)) { return $p }
  }
  throw "未找到 7z.exe。请安装 7-Zip，或用 -SevenZip 指定路径（发布前必须解包比对前端哈希）。"
}

# ---------- 1. 清理前端缓存 ----------
Write-Host "-- 清理前端缓存"
$distDir = "apps/desktop/ui/dist"
if (Test-Path -LiteralPath $distDir) { Remove-Item -LiteralPath $distDir -Recurse -Force }
$releaseUi = "target/release/ui"
if (Test-Path -LiteralPath $releaseUi) { Remove-Item -LiteralPath $releaseUi -Recurse -Force }

# ---------- 2. 前端 + Tauri 构建 ----------
Write-Host "-- 重建前端"
Push-Location "apps/desktop"
try {
  node ui/build.mjs
  if ($LASTEXITCODE -ne 0) { throw "前端构建失败" }

  Write-Host "-- tauri build (nsis)"
  & ".\node_modules\.bin\tauri.cmd" build --bundles nsis
  if ($LASTEXITCODE -ne 0) { throw "Tauri 构建失败" }
} finally {
  Pop-Location
}

$installerSrc = "target/release/bundle/nsis/BookShelf_${Version}_x64-setup.exe"
if (-not (Test-Path -LiteralPath $installerSrc)) {
  throw "安装包不存在：$installerSrc"
}

# ---------- 3. 产物目录 ----------
$outDir = "dist/v$Version"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
# 0.2.11 起产物命名带 Windows 平台标识：BookShelf-Windows-v<版本>-Setup.exe / BookShelf-Windows-v<版本>-Portable.zip
$setupName = "BookShelf-Windows-v$Version-Setup.exe"
$portableName = "BookShelf-Windows-v$Version-Portable.zip"
$setupPath = Join-Path $outDir $setupName
$portablePath = Join-Path $outDir $portableName
Copy-Item -LiteralPath $installerSrc -Destination $setupPath -Force

# ---------- 4. 绿色便携包：exe + ui 资源 ----------
Write-Host "-- 生成绿色便携包"
$stage = Join-Path $env:TEMP ("bookshelf-portable-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -LiteralPath "target/release/bookshelf-desktop.exe" -Destination (Join-Path $stage "BookShelf.exe")
Copy-Item -LiteralPath "target/release/ui" -Destination (Join-Path $stage "ui") -Recurse
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $portablePath -Force

# ---------- 5. 解包安装包，逐项比对前端哈希 ----------
Write-Host "-- 解包安装包并比对前端哈希"
$seven = Find-SevenZip -Hint $SevenZip
$unpack = Join-Path $env:TEMP ("bookshelf-unpack-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $unpack | Out-Null
& $seven x $setupPath "-o$unpack" -y | Out-Null
if ($LASTEXITCODE -ne 0) { throw "安装包解包失败" }

$distRoot = (Resolve-Path -LiteralPath "apps/desktop/ui/dist").Path
$unpackUi = Join-Path $unpack "ui"
if (-not (Test-Path -LiteralPath $unpackUi)) { throw "安装包内没有 ui 目录，无法比对" }

$frontHashes = @()
foreach ($f in Get-ChildItem -LiteralPath $distRoot -Recurse -File) {
  $rel = [System.IO.Path]::GetRelativePath($distRoot, $f.FullName) -replace '/', '\'
  $packed = Join-Path $unpackUi $rel
  if (-not (Test-Path -LiteralPath $packed)) { throw "安装包缺少前端文件：$rel" }
  $a = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
  $b = (Get-FileHash -LiteralPath $packed -Algorithm SHA256).Hash
  if ($a -ne $b) { throw "前端哈希不一致：$rel" }
  $frontHashes += [ordered]@{ path = $rel; sha256 = $a }
}
Write-Host "   已比对 $($frontHashes.Count) 个前端文件，全部一致"

# ---------- 6. 源码哈希 + 清单 ----------
$sourceHashes = @()
foreach ($f in Get-ChildItem -LiteralPath "apps/desktop/ui" -Recurse -File) {
  if ($f.FullName.StartsWith($distRoot, [System.StringComparison]::OrdinalIgnoreCase)) { continue }
  $rel = [System.IO.Path]::GetRelativePath((Resolve-Path -LiteralPath "apps/desktop/ui").Path, $f.FullName) -replace '/', '\'
  $sourceHashes += [ordered]@{
    path = $rel
    sha256 = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
  }
}

$manifest = [ordered]@{
  app = "BookShelf"
  version = $Version
  built_at = (Get-Date).ToString("o")
  installer = $setupName
  portable = $portableName
  installer_sha256 = (Get-FileHash -LiteralPath $setupPath -Algorithm SHA256).Hash
  portable_sha256 = (Get-FileHash -LiteralPath $portablePath -Algorithm SHA256).Hash
  frontend_verified_from_installer = $true
  frontend_files = $frontHashes
  frontend_source_files = $sourceHashes
}
$manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $outDir "BUILD-MANIFEST.json") -Encoding utf8

# ---------- 7. SHA256SUMS ----------
$lines = @(
  ("{0} *{1}" -f (Get-FileHash -LiteralPath $setupPath -Algorithm SHA256).Hash, $setupName),
  ("{0} *{1}" -f (Get-FileHash -LiteralPath $portablePath -Algorithm SHA256).Hash, $portableName)
)
Set-Content -LiteralPath (Join-Path $outDir "SHA256SUMS") -Value $lines -Encoding ascii

Write-Host "== 完成：dist/v$Version =="
Get-ChildItem -LiteralPath $outDir | Select-Object Name,Length
