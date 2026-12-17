# Сборка клиента RDeX Personal под Windows (.exe NSIS + .msi).
# Требования: Visual Studio Build Tools (Desktop C++), Rust, Node.js, WebView2.
# Запуск из PowerShell:
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\apps\desktop")

Write-Host "== Иконки (генерируются из исходников, если их нет) =="
if (-not (Test-Path "src-tauri\icons\icon.ico")) {
  python (Join-Path $PSScriptRoot "generate_icons.py")
}

Write-Host "== Сборка .exe и .msi =="
npm install
npm run build:win

Write-Host ""
Write-Host "Готово. Файлы здесь:"
Get-ChildItem "src-tauri\target\release\bundle\nsis\*.exe" -ErrorAction SilentlyContinue
Get-ChildItem "src-tauri\target\release\bundle\msi\*.msi" -ErrorAction SilentlyContinue
