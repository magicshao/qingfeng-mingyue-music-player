param(
  [Parameter(Mandatory = $true)][ValidateSet('public', 'private')][string]$Channel
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$conf = Get-Content (Join-Path $root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
$version = $conf.version
$product = $conf.productName

$features = if ($Channel -eq 'private') { '--features online-lyrics,ncm' } else { '' }
$cli = "npx tauri build $features".Trim()
Write-Host "==> $cli"
Push-Location $root
try {
  Invoke-Expression $cli
}
finally {
  Pop-Location
}

$srcDir = Join-Path $root 'src-tauri/target/release/bundle/msi'
$src = Join-Path $srcDir "${product}_${version}_x64_en-US.msi"
if (-not (Test-Path $src)) { throw "未找到安装包: $src" }

$outDir = Join-Path $root 'dist-installer'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$dest = Join-Path $outDir "${product}_${version}_x64_${Channel}.msi"
Copy-Item $src $dest -Force
Write-Host "==> 已归档: $dest"
