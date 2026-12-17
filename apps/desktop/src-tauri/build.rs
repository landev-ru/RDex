fn main() {
    // Иконки не хранятся в репозитории — они генерируются скриптом
    // scripts/generate_icons.py (нужен Pillow: pip install pillow).
    // Строительные скрипты и CI делают это сами; при ручной сборке
    // выдаём понятную ошибку вместо криптичного include_bytes!.
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let icon = std::path::Path::new(&manifest).join("icons").join("32x32.png");
    if !icon.exists() {
        panic!(
            "Нет иконок в src-tauri/icons. Из корня репозитория запустите: \
             python3 scripts/generate_icons.py (или scripts/build-macos.sh / \
             scripts/build-windows.ps1 — они сделают это сами)"
        );
    }
    tauri_build::build()
}
