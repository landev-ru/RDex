#!/usr/bin/env bash
# Сборка клиента RDeX Personal под macOS (.dmg + .app).
# Требования: Xcode Command Line Tools, Rust, Node.js.
set -euo pipefail

cd "$(dirname "$0")/../apps/desktop"

echo "== Проверка инструментов =="
command -v cargo >/dev/null || { echo "Нет cargo — установите https://rustup.rs"; exit 1; }
command -v npm >/dev/null || { echo "Нет npm — установите Node.js"; exit 1; }

echo "== Иконки (генерируются из исходников, если их нет) =="
if [ ! -f src-tauri/icons/icon.icns ]; then
  python3 "$(dirname "$0")/generate_icons.py"
fi

echo "== Сборка .app и .dmg =="
npm install
npm run build:mac

echo ""
echo "Готово. Файлы здесь:"
ls -lh src-tauri/target/release/bundle/dmg/*.dmg 2>/dev/null || true
ls -lh src-tauri/target/release/bundle/macos/*.app 2>/dev/null || true
