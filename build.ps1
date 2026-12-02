# 一键构建并整理发布目录：dist/HexLite/
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot                     # HexLite/
Set-Location "$root\src-tauri"

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build 失败" }

$dist = "$root\dist\HexLite"
New-Item -ItemType Directory -Path "$dist\models" -Force | Out-Null
Copy-Item "$root\src-tauri\target\release\hexlite.exe" "$dist\" -Force
Copy-Item "$root\models\PP-OCRv5_mobile_rec.onnx" "$dist\models\" -Force
Copy-Item "$root\models\PP-OCRv5_mobile_rec_keys.txt" "$dist\models\" -Force
Copy-Item "$root\src-tauri\resources\onnxruntime.dll" "$dist\" -Force
Copy-Item "$root\README.md" "$dist\" -Force
Write-Host "发布目录已生成：$dist"
