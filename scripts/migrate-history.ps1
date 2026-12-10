# 书格 BookShelf · 历史产物归位（一次性）
#
# 把仓库根目录、releases/、target/release/bundle/nsis、audit/_audit 里散落的
# 历史 EXE / ZIP 移入 dist/<版本>/，并按发布规范重命名：
#   BookShelf-Setup-Windows-<版本>.exe
#   BookShelf-Portable-Windows-<版本>.zip
# 同一版本存在多份时保留全部，依次加 -copy2 / -copy3 后缀。
# 只移动安装包与压缩包，不删除任何书稿、截图、脚本或参考代码。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$sources = @("audit\_audit", "target\release\bundle\nsis", "releases\_release")
$moved = 0
$copies = 0
$current = (Get-Content "apps/desktop/tauri.conf.json" -Raw | ConvertFrom-Json).version

foreach ($src in $sources) {
  if (-not (Test-Path -LiteralPath $src)) { continue }
  $files = Get-ChildItem -LiteralPath $src -File | Where-Object { $_.Extension -in ".exe", ".zip" }
  foreach ($f in $files) {
    if ($f.Name -match "(\d+\.\d+\.\d+)") {
      $version = $Matches[1]
    } else {
      continue
    }
    # 当前版本已由 build-release.ps1 生成，避免历史回填再造一份 -copy2
    if ($version -eq $current) { continue }
    $kind = if ($f.Extension -eq ".zip" -or $f.Name -match "Portable|portable|绿色") {
      "portable"
    } else {
      "setup"
    }
    $outDir = Join-Path "dist" $version
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    if ($kind -eq "setup") {
      $base = "BookShelf-Setup-Windows-$version"
      $ext = ".exe"
    } else {
      $base = "BookShelf-Portable-Windows-$version"
      $ext = ".zip"
    }
    $dest = Join-Path $outDir ($base + $ext)
    $n = 2
    while (Test-Path -LiteralPath $dest) {
      $dest = Join-Path $outDir ("$base-copy$n$ext")
      $n++
      $copies++
    }
    Move-Item -LiteralPath $f.FullName -Destination $dest
    $moved++
  }
}

# 根目录遗留的裸 exe（非安装包）移到 archive，保留不删
$archive = "archive\_loose"
New-Item -ItemType Directory -Force -Path $archive | Out-Null
foreach ($name in @("bookshelf-desktop.exe", "uninstall.exe")) {
  $p = Join-Path $root $name
  if (Test-Path -LiteralPath $p) {
    Move-Item -LiteralPath $p -Destination (Join-Path $archive $name) -Force
  }
}

Write-Host "已归位 $moved 个安装包 / 压缩包；重复副本 $copies 个。"
