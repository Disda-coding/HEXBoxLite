# 一键构建并整理发布目录：dist/HexLite/
#
#   .\build.ps1                                   # 只出绿色包目录
#   .\build.ps1 -Release                          # 再把目录压成 zip、签名、生成 latest.json
#   .\build.ps1 -Release -Publish                 # 顺手 gh release create（需要 gh 已登录）
#
# -Release 产出的东西（都在 dist/ 下）：
#   HexLite_<版本>_x64.zip          发布包（zip 根就是 exe，解包不带一层目录）
#   HexLite_<版本>_x64.zip.minisig  minisign 签名
#   latest.json                     更新清单，客户端就认它
param(
  [string]$Version = "",
  [switch]$Release,
  [switch]$Publish,
  [string]$Key = "",
  [string]$BaseUrl = ""
)

$ErrorActionPreference = "Stop"

# 原生命令（cargo / gh）会把进度写到 stderr，配合 $ErrorActionPreference=Stop 会被当成
# 致命错误（PS 5.1 的老毛病）。统一走这个包装：照常显示输出，只看退出码。
function Invoke-Native {
  param([scriptblock]$Block, [string]$What)
  $old = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try {
    & $Block 2>&1 | ForEach-Object {
      if ($_ -is [System.Management.Automation.ErrorRecord]) { Write-Host $_.Exception.Message } else { Write-Host $_ }
    }
  } finally { $ErrorActionPreference = $old }
  if ($LASTEXITCODE -ne 0) { throw "$What 失败（exit $LASTEXITCODE）" }
}

$root = $PSScriptRoot                     # HexLite/
Set-Location "$root\src-tauri"

Invoke-Native { cargo build --release } "cargo build"

$dist = "$root\dist"
$app = "$dist\HexLite"
New-Item -ItemType Directory -Path "$app\models" -Force | Out-Null
Copy-Item "$root\src-tauri\target\release\hexlite.exe" "$app\" -Force
Copy-Item "$root\models\PP-OCRv5_mobile_rec.onnx" "$app\models\" -Force
Copy-Item "$root\models\PP-OCRv5_mobile_rec_keys.txt" "$app\models\" -Force
Copy-Item "$root\src-tauri\resources\onnxruntime.dll" "$app\" -Force
Copy-Item "$root\README.md" "$app\" -Force
Write-Host "发布目录已生成：$app"

if (-not $Release) { exit 0 }

# ---- 版本号：优先命令行，其次 tauri.conf.json ----
if (-not $Version) {
  $conf = Get-Content "$root\src-tauri\tauri.conf.json" -Raw -Encoding UTF8 | ConvertFrom-Json
  $Version = $conf.version
}
if (-not $Version) { throw "拿不到版本号，用 -Version 指定" }

if (-not $Key) { $Key = "$root\.keys\updater.key" }
if (-not (Test-Path $Key)) {
  throw "找不到签名私钥 $Key。先跑： cargo run --example minisign_tool -- keygen --out ..\.keys"
}

$zipName = "HexLite_${Version}_x64.zip"
$zip = Join-Path $dist $zipName
if (Test-Path $zip) { Remove-Item $zip -Force }

Add-Type -AssemblyName System.IO.Compression.FileSystem
# 注意：不加外层目录，解包出来直接是 exe（updater 认根目录的 .exe）
[System.IO.Compression.ZipFile]::CreateFromDirectory($app, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
Write-Host "已打包：$zip（$([math]::Round((Get-Item $zip).Length / 1MB, 2)) MB）"

# ---- 签名 ----
Invoke-Native { cargo run --quiet --example minisign_tool -- sign $zip --key $Key } "签名"
$sigPath = "$zip.minisig"
if (-not (Test-Path $sigPath)) { throw "签名文件没生成：$sigPath" }
# 注意别用 Get-Content -Raw 直接塞进 ConvertTo-Json：PSObject 会把 PSPath 之类
# 一起序列化成对象，签名就变成 { value = ... } 了
$sigText = [System.IO.File]::ReadAllText($sigPath)

# ---- 清单 ----
$sha = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash.ToLower()
$size = (Get-Item $zip).Length

if (-not $BaseUrl) {
  $remote = (git -C $root remote get-url origin) -replace '\.git$', ''
  if ($remote -match 'github\.com[:/]([^/]+/[^/]+)$') {
    $BaseUrl = "https://github.com/$($Matches[1])/releases/download/v$Version"
  } else {
    throw "推不出下载地址，用 -BaseUrl 指定（例如 https://example.com/releases/v$Version）"
  }
}

$manifest = [ordered]@{
  version  = $Version
  notes    = "v$Version"
  pub_date = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
  platforms = [ordered]@{
    "windows-x86_64" = [ordered]@{
      url       = "$BaseUrl/$zipName"
      size      = $size
      sha256    = $sha
      signature = $sigText
    }
  }
}
$manifestPath = Join-Path $dist "latest.json"
# 不带 BOM 的 UTF-8：PS 5.1 的 Set-Content -Encoding utf8 会加 BOM，serde_json 会直接报错
$json = $manifest | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($manifestPath, $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Host "清单已生成：$manifestPath"
Write-Host "  sha256 $sha"
Write-Host "  下载   $BaseUrl/$zipName"

if ($Publish) {
  $repo = (git -C $root remote get-url origin)
  Invoke-Native { gh release create "v$Version" "$zip" "$sigPath" "$manifestPath" --repo $repo --title "HexLite v$Version" --notes "v$Version" } "gh release create"
  Write-Host "已发布 v$Version（latest.json 会被 releases/latest/download/latest.json 指到）"
}
