# #7363 复测启动器：带 CDP 冷启动 OpenIDEA，采样 5 分钟，再测设置窗冷开。
param(
  [string]$Exe = "D:\RuanJian\OpenIDEA\openidea.exe",
  [int]$Duration = 300,
  [string]$Label = "0.1.57-nightly.20261202.2"
)
$ErrorActionPreference = "Stop"
Set-Location (Resolve-Path (Join-Path $PSScriptRoot ".."))

if (Get-Process openidea -ErrorAction SilentlyContinue) {
  Write-Host "OpenIDEA 正在运行。请先完全退出（含托盘），再运行本脚本。" -ForegroundColor Yellow
  exit 2
}

$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222"
Write-Host "启动 OpenIDEA（CDP 9222）..."
Start-Process -FilePath $Exe

$ready = $false
for ($i = 0; $i -lt 90; $i++) {
  Start-Sleep -Seconds 1
  try {
    Invoke-RestMethod "http://127.0.0.1:9222/json/version" -TimeoutSec 2 | Out-Null
    $ready = $true
    break
  } catch {}
}
if (-not $ready) {
  Write-Host "CDP 未就绪：确认启动的是 $Exe，且 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS 生效。" -ForegroundColor Red
  exit 3
}

$outDir = Join-Path (Get-Location) ".local\peak"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$out = Join-Path $outDir "$Label-peak.jsonl"

Write-Host "CDP 就绪，开始采样 $Duration 秒..."
python record\measure_peak.py --duration $Duration --interval 5 --label "$Label-peak" --out $out
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "采样完成：$out"
Write-Host "测设置窗冷开（进程启动后第一次打开）..."
python record\measure_settings_open.py --label "$Label-cold"

Write-Host ""
Write-Host "完成。把读数填进 record\RETEST-7363.md。"