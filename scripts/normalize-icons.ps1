# BookShelf - icon normalization (read-only source, write to app dirs)
# Usage: powershell -ExecutionPolicy Bypass -File scripts\normalize-icons.ps1
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Src = Join-Path $Root "icons"

if (-not (Test-Path -LiteralPath $Src)) { throw "icons source dir missing: $Src" }

Add-Type -AssemblyName System.Drawing

# Format tiers (must match assoc.rs)
$Recommended = @("epub","kepub","mobi","azw3","azw","fb2")
$Optional    = @("pdf","docx","txt","html","htm","md","cbz","cbr","cb7","rtf","odt")
$Reserved    = @("azw4","cbc","cbt","chm","djvu","doc","fbz","htmlz","kfx","lit","lrf","pdb","pml","prc","rb","snb","tcr","txtz","oeb","opml")

$AppIcons    = Join-Path $Root "apps\desktop\icons"
$ResApp      = Join-Path $Root "apps\desktop\resources\icons\app"
$ResFormats  = Join-Path $Root "apps\desktop\resources\icons\formats"
$ResReserved = Join-Path $Root "apps\desktop\resources\icons\formats-reserved"

# Required sizes
$AppSizes = @(16,24,32,48,64,128,256)
$FmtSizes = @(16,24,32,48,64,256)

function Get-IcoSizes([string]$Path) {
  $b = [System.IO.File]::ReadAllBytes($Path)
  if ($b.Length -lt 6) { return @() }
  $count = [BitConverter]::ToUInt16($b, 4)
  $sizes = New-Object System.Collections.Generic.List[int]
  for ($i = 0; $i -lt $count; $i++) {
    $off = 6 + $i * 16
    if ($off + 16 -gt $b.Length) { break }
    $w = [int]$b[$off]; $h = [int]$b[$off + 1]
    if ($w -eq 0) { $w = 256 }
    if ($h -eq 0) { $h = 256 }
    $sizes.Add($w)
  }
  return @($sizes | Sort-Object -Unique)
}

function Get-PngSize([string]$Path) {
  $img = [System.Drawing.Image]::FromFile($Path)
  try { return @($img.Width, $img.Height) } finally { $img.Dispose() }
}

function New-ResizedPng([string]$SrcPath, [int]$Size) {
  $src = [System.Drawing.Image]::FromFile($SrcPath)
  try {
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
      $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
      $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
      $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
      $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
      $g.DrawImage($src, 0, 0, $Size, $Size)
    } finally { $g.Dispose() }
    $ms = New-Object System.IO.MemoryStream
    try {
      $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
      return ,$ms.ToArray()
    } finally { $ms.Dispose(); $bmp.Dispose() }
  } finally { $src.Dispose() }
}

function New-IcoFromPng([string]$SrcPng, [int[]]$Sizes, [string]$OutPath) {
  $ms = New-Object System.IO.MemoryStream
  $bw = New-Object System.IO.BinaryWriter($ms)
  try {
    $bw.Write([UInt16]0); $bw.Write([UInt16]1); $bw.Write([UInt16]$Sizes.Count)
    $pngs = @()
    foreach ($s in $Sizes) { $pngs += ,(New-ResizedPng $SrcPng $s) }
    $offset = 6 + 16 * $Sizes.Count
    for ($i = 0; $i -lt $Sizes.Count; $i++) {
      $s = $Sizes[$i]; $len = $pngs[$i].Length
      $byteW = if ($s -ge 256) { 0 } else { $s }
      $bw.Write([byte]$byteW); $bw.Write([byte]$byteW)
      $bw.Write([byte]0); $bw.Write([byte]0)
      $bw.Write([UInt16]1); $bw.Write([UInt16]32)
      $bw.Write([UInt32]$len); $bw.Write([UInt32]$offset)
      $offset += $len
    }
    foreach ($p in $pngs) { $bw.Write($p) }
    $bw.Flush()
    [System.IO.File]::WriteAllBytes($OutPath, $ms.ToArray())
  } finally { $bw.Dispose(); $ms.Dispose() }
}

# Emit one .ico to $OutPath: prefer the source base .ico when it covers $Required,
# otherwise synthesize from the matching .png.
function Emit-Ico([string]$BaseName, [int[]]$Required, [string]$OutPath) {
  $srcIco = Join-Path $Src "$BaseName.ico"
  $srcPng = Join-Path $Src "$BaseName.png"
  if (Test-Path -LiteralPath $srcIco) {
    $sizes = Get-IcoSizes $srcIco
    $missing = @($Required | Where-Object { $sizes -notcontains $_ })
    if ($missing.Count -eq 0) {
      Copy-Item -LiteralPath $srcIco -Destination $OutPath -Force
      return
    }
  }
  if (-not (Test-Path -LiteralPath $srcPng)) { throw "no source icon for base '$BaseName'" }
  New-IcoFromPng $srcPng $Required $OutPath
}

function Reset-Dir([string]$Path) {
  if (Test-Path -LiteralPath $Path) { Remove-Item -LiteralPath $Path -Recurse -Force }
  New-Item -ItemType Directory -Force -Path $Path | Out-Null
}

Write-Host "== normalize icons (source: $Src) =="

# ---- app icons ----
New-Item -ItemType Directory -Force -Path $AppIcons | Out-Null
Copy-Item -LiteralPath (Join-Path $Src "app-icon-512.ico") -Destination (Join-Path $AppIcons "icon.ico") -Force
Copy-Item -LiteralPath (Join-Path $Src "app-icon-512.png") -Destination (Join-Path $AppIcons "icon.png") -Force
New-ResizedPng (Join-Path $Src "app-icon-512.png") 32  | ForEach-Object { [System.IO.File]::WriteAllBytes((Join-Path $AppIcons "32x32.png"), $_) }
New-ResizedPng (Join-Path $Src "app-icon-512.png") 128 | ForEach-Object { [System.IO.File]::WriteAllBytes((Join-Path $AppIcons "128x128.png"), $_) }
New-ResizedPng (Join-Path $Src "app-icon-512.png") 256 | ForEach-Object { [System.IO.File]::WriteAllBytes((Join-Path $AppIcons "128x128@2x.png"), $_) }

# ---- transparent app icon ----
Reset-Dir $ResApp
Copy-Item -LiteralPath (Join-Path $Src "app-icon-transparent-512.ico") -Destination (Join-Path $ResApp "app-icon-transparent.ico") -Force
Copy-Item -LiteralPath (Join-Path $Src "app-icon-transparent-512.png") -Destination (Join-Path $ResApp "app-icon-transparent-512.png") -Force

# ---- format icons ----
Reset-Dir $ResFormats
Reset-Dir $ResReserved

$FmtBase = @{}
foreach ($ext in ($Recommended + $Optional)) {
  $upper = $ext.ToUpperInvariant()
  $srcBase = if ($ext -eq "htm") { "HTML" } else { $upper }
  Emit-Ico $srcBase $FmtSizes (Join-Path $ResFormats "$upper.ico")
  $FmtBase[$ext] = $srcBase
}
foreach ($ext in $Reserved) {
  $upper = $ext.ToUpperInvariant()
  Emit-Ico $upper $FmtSizes (Join-Path $ResReserved "$upper.ico")
}

Write-Host "== verification =="
function Report-Ico([string]$Path) {
  $s = Get-IcoSizes $Path
  "{0,-58} {1,8} bytes  sizes=[{2}]" -f (Split-Path -Leaf $Path), (Get-Item -LiteralPath $Path).Length, ($s -join ',')
}
function Report-Png([string]$Path) {
  $d = Get-PngSize $Path
  "{0,-58} {1,8} bytes  {2}x{3}" -f (Split-Path -Leaf $Path), (Get-Item -LiteralPath $Path).Length, $d[0], $d[1]
}

Write-Host "-- apps/desktop/icons --"
foreach ($f in (Get-ChildItem -LiteralPath $AppIcons -File | Sort-Object Name)) {
  if ($f.Extension -eq '.ico') { Report-Ico $f.FullName } else { Report-Png $f.FullName }
}
Write-Host "-- resources/icons/app --"
foreach ($f in (Get-ChildItem -LiteralPath $ResApp -File | Sort-Object Name)) {
  if ($f.Extension -eq '.ico') { Report-Ico $f.FullName } else { Report-Png $f.FullName }
}
Write-Host "-- resources/icons/formats --"
foreach ($f in (Get-ChildItem -LiteralPath $ResFormats -File | Sort-Object Name)) { Report-Ico $f.FullName }
Write-Host "-- resources/icons/formats-reserved --"
foreach ($f in (Get-ChildItem -LiteralPath $ResReserved -File | Sort-Object Name)) { Report-Ico $f.FullName }

Write-Host "== done =="
