<div align="center">

<img src="docs/assets/banner.svg" alt="RDeX Personal" width="100%">

**Личный удалённый доступ к своим компьютерам через собственный VPS.**
Без чужих облаков, подписок и аккаунтов: релей крутится на вашей машине,
трафик шифруется сквозным AES-256-GCM, ключ выводится из вашего пароля —
релей видит только шифротекст.

[Возможности](#возможности) · [Быстрый старт](#быстрый-старт) · [Использование](#использование) · [Архитектура](docs/ARCHITECTURE.md) · [Безопасность](#безопасность) · [Отладка](#отладка)

[![release CI](https://github.com/landev-ru/RDex/actions/workflows/release.yml/badge.svg)](https://github.com/landev-ru/RDex/actions/workflows/release.yml)
![version](https://img.shields.io/badge/version-1.0.0-4CC9FF?style=flat-square)
![license](https://img.shields.io/badge/license-MIT-7C8CFF?style=flat-square)
![platform](https://img.shields.io/badge/macOS_13.3+_-_Windows_10+-2DD4BF?style=flat-square)
![stack](https://img.shields.io/badge/Tauri_2-Rust-DEA584?style=flat-square)

</div>

---

## Что это такое

RDeX Personal — это ваш собственный аналог сервисов вроде RuDesktop /
AnyDesk / TeamViewer, целиком живущий на вашей инфраструктуре. Два
нативных клиента (macOS и Windows, Tauri 2 + Rust) и крошечный релей
на ваш VPS: хост и зритель подключаются к релею, релей сводит их по
короткому ID вида `RD-XXXXXXXX` и передаёт шифрованный трафик, не
имея возможности его прочитать.

Проект сознательно минималистичен: нет системы аккаунтов, нет базы
пользователей, нет телеметрии. Есть один общий токен релея (ваш секрет),
пароль устройства, который знаете только вы, и одноразовый PIN для
подтверждения каждого вызова. Видеопоток — H.264, сжатый программным
энкодером OpenH264 на стороне хоста и декодированный аппаратным
WebCodecs на стороне зрителя, поэтому тормозов и тяжёлых зависимостей
FFmpeg нет.

| Роль | Что делает |
|---|---|
| **Хост** | тот компьютер, к которому подключаются: показывает экран, принимает мышь/клавиатуру |
| **Зритель** | тот, кто управляет: видит экран, двигает мышь, печатает, передаёт файлы |
| **Релей** | крошечный сервер на вашем VPS: знакомит пиры и маршрутизирует шифротекст |

## Как это работает

```mermaid
flowchart LR
    subgraph HOST["Компьютер-хост — macOS / Windows"]
        direction LR
        A["scrap: захват экрана"] --> B["OpenH264: H.264"] --> C["AES-256-GCM"]
    end
    subgraph VPS["Ваш VPS"]
        R["rdex-relay"]
    end
    subgraph VIEW["Компьютер-зритель — macOS / Windows"]
        direction LR
        D["AES-256-GCM"] --> E["WebCodecs: H.264"] --> F["canvas"]
    end
    C -- "wss · TLS" --> R
    R -- "wss · TLS" --> D
```

- Оба клиента подключаются к релею по WebSocket (наружу — TLS через
  Caddy, сертификат Let's Encrypt).
- Хост захватывает экран (scrap: DXGI на Windows, CoreGraphics на macOS),
  кодирует кадры в H.264 (OpenH264, AVCC); зритель декодирует их через
  WebCodecs и рисует на canvas.
- Релей маршрутизирует сообщения по ID устройств `RD-XXXXXXXX` и видит
  **только шифротекст**: всё между пирами зашифровано AES-256-GCM,
  ключ выводится из пароля/PIN по HKDF-SHA256, пароль по сети не ходит —
  только HMAC-доказательство.
- Подробное устройство протокола, криптографии и форматов — в
  [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Возможности

| | |
|---|---|
| **Экран** | все мониторы, выбор монитора, масштаб 100 / 75 / 50 %, 10–60 кадров/с, битрейт 1–16 Мбит/с, запрос ключевого кадра |
| **Управление** | мышь (движения, кнопки, колесо), клавиатура с любой раскладкой — ввод юникод-символов |
| **Буфер обмена** | двусторонняя синхронизация текста в сессии |
| **Файлы** | обзор папок удалённого ПК, скачивание, отправка в обе стороны, прогресс, отмена |
| **Чат** | текстовый чат обеими сторонами |
| **Доступ** | постоянный пароль **или** подтверждение с одноразовым PIN на каждый вызов |
| **Фон** | трей, автозапуск при входе (`--hidden`), одна активная сессия |
| **Защита** | TLS (Caddy) + сквозное шифрование + общий токен релея |

## Быстрый старт

Всего три шага: поднять релей на VPS, собрать/скачать клиенты, подключиться.

### Шаг 1. Релей на VPS (~10 минут)

Подойдёт любой Linux-сервер (Ubuntu 22.04+) с доменом (A-запись на VPS).

```bash
# 1. Бинарник релея: собрать прямо на VPS
sudo apt-get update && sudo apt-get install -y curl build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs > rustup.sh
sh rustup.sh -y --profile minimal && source "$HOME/.cargo/env"
git clone https://github.com/landev-ru/RDex.git rdex
cd rdex/apps/server && cargo build --release
sudo cp target/release/rdex-relay /usr/local/bin/

# 2. Сервис systemd + токен (придумайте длинный случайный секрет)
sudo cp ../deploy/rdex-relay.service /etc/systemd/system/
sudo nano /etc/systemd/system/rdex-relay.service      # впишите RD_RELAY_TOKEN=...
sudo systemctl daemon-reload && sudo systemctl enable --now rdex-relay

# 3. TLS через Caddy (впишите свой домен)
sudo apt-get install -y caddy
sudo cp ../deploy/Caddyfile /etc/caddy/Caddyfile      # домен → ws://127.0.0.1:7333
sudo systemctl reload caddy
```

Проверка: `curl https://ваш-домен/` → `{"service":"rdex-relay","ok":true}`.

**Firewall:** наружу открыты только `443/tcp` и `22/tcp` (SSH). Релей
слушает `:7333` на всех интерфейсах — порт 7333 закройте фаерволом снаружи
или пробросьте только через Caddy:

```bash
sudo ufw allow 22 && sudo ufw allow 443 && sudo ufw enable
```

<details>
<summary><b>Вариант: статический бинарник релея из CI, без сборки на VPS</b></summary>

Workflow релиза собирает статическую сборку для Linux x64 (musl) — она
запускается на любом дистрибутиве без зависимостей. Откройте
**Actions → release → run workflow** (или поставьте тег `v1.0.0`),
скачайте артефакт `rdex-relay-linux-x64`, затем:

```bash
sudo cp rdex-relay /usr/local/bin/ && sudo chmod +x /usr/local/bin/rdex-relay
# и переходите к шагу 2 (сервис systemd)
```
</details>

<details>
<summary><b>Переменные окружения релея</b></summary>

| Переменная | По умолчанию | Описание |
|---|---|---|
| `RD_RELAY_TOKEN` | не задан | общий секрет: клиенты должны указать тот же токен, иначе регистрация отклоняется. Для публичного домена — обязательно |
| `RD_RELAY_PORT` | `7333` | порт прослушивания |
| `RUST_LOG` | `info` | уровень логов (`info`, `debug`) |

Логи: `journalctl -u rdex-relay -f`.
</details>

### Шаг 2. Клиенты (macOS / Windows)

<details open>
<summary><b>macOS 13.3+ — сборка на Mac</b></summary>

```bash
xcode-select --install        # если ещё нет
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
git clone https://github.com/landev-ru/RDex.git && cd RDex
./scripts/build-macos.sh
# Результат: apps/desktop/src-tauri/target/release/bundle/dmg/*.dmg
```

Требование macOS 13.3+ — WebCodecs в WKWebView. При первом подключении к
«этому компьютеру» система попросит разрешения: **Запись экрана**,
**Универсальный доступ** и **Ввод с клавиатуры**. Без подписки разработчика
Gatekeeper может ругаться: ПКМ → «Открыть» или
`sudo xattr -dr com.apple.quarantine RDeX.app`.
</details>

<details>
<summary><b>Windows 10/11 — сборка на той же машине</b></summary>

Предварительно: Visual Studio Build Tools (нагрузка «C++ для классических
приложений»), Rust ([rustup.rs](https://rustup.rs)), Node.js LTS, Python +
Pillow для иконок (`pip install pillow`).

```powershell
git clone https://github.com/landev-ru/RDex.git
cd RDex
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
# Результат: apps\desktop\src-tauri\target\release\bundle\nsis\*-setup.exe и msi\*.msi
```
</details>

<details>
<summary><b>Сборка без своих машин — GitHub Actions</b></summary>

Поставьте тег `v1.0.0` (или запустите **Actions → release → Run workflow**) —
workflow соберёт `.dmg` + `.app` (macos-14), `.exe` (NSIS) + `.msi`
(windows-latest) и статический релей (musl), положит их в артефакты:
`rdex-macOS`, `rdex-Windows`, `rdex-relay-linux-x64`. Иконки генерируются
в CI из `scripts/generate_icons.py` — бинарные ассеты не хранятся в репозитории.
</details>

### Шаг 3. Первое подключение

1. Установите и запустите приложение на **обоих** компьютерах.
2. В разделе «Сервер и настройки» укажите адрес релея `wss://ваш-домен`
   (или `ws://IP:7333` для локальной сети) и токен — тот же секрет, что в
   `RD_RELAY_TOKEN`. Индикатор состояния сверху станет зелёным.
3. На каждом «хосте» выберите режим доступа:
   - **Постоянный пароль** — вы задаёте пароль, вызовы принимаются
     автоматически (удобно для своих машин);
   - **Подтверждение + PIN** — на каждый вызов на экране хоста появляется
     запрос и одноразовый PIN (безопаснее для чужих сценариев).
4. На другом компьютере введите ID хоста `RD-XXXXXXXX` и пароль →
   «Подключиться». Панель сессии: выбор монитора, качество, чат, файлы,
   полный экран, отключение.

## Использование

- **Управление**: мышь и колесо работают как локально; клавиатура передаёт
  `event.code`, поэтому раскладка зрителя не важна — печатайте хоть на
  русской, хоть на немецкой.
- **Файлы**: кнопка «Файлы» открывает обзор папок удалённой стороны;
  отправка и скачивание с прогрессом и отменой. Принятое сохраняется в
  «Загрузки/RDeX-Files» удалённого ПК; при совпадении имён добавляется
  суффикс «(1)», «(2)»…
- **Чат и буфер обмена**: текстовый чат видят обе стороны; буфер обмена
  синхронизируется автоматически в обе стороны.
- **Качество**: масштаб 100/75/50 % и FPS настраиваются на лету; кнопка
  «Кадр» заставляет хост прислать ключевой кадр, если артефакты.
- **Фон**: трей-иконка, автозапуск с `--hidden` (окно скрыто, хост доступен),
  одновременно возможна только одна сессия — второй зритель отклоняется.

## Безопасность

- **TLS от Caddy** (Let's Encrypt) + **общий токен релея** против чужих
  регистраций на вашем домене.
- **Сквозное шифрование AES-256-GCM**: ключ выводится HKDF-SHA256 из
  пароля/PIN и случайной соли хоста; пароль по сети не ходит — только
  HMAC-доказательство знания. Релей не может расшифровать трафик или
  подменить кадры.
- **PIN-режим**: новый PIN на каждый вызов; одна активная сессия.
- Пароль хранится в `config.json` в каталоге данных приложения в открытом
  виде — осознанный компромисс личного инструмента. Держите его надёжным
  и не переиспользуйте.

Подробнее о модели и её границах —
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#безопасность-границы-модели).

<details>
<summary><b>Известные ограничения</b></summary>

- `Ctrl+Alt+Del`, `Win`-комбинации, `Alt+Tab` перехватываются ОС и не
  передаются — ограничение всех RDP-подобных решений.
- macOS: для ввода нужны Accessibility/Input Monitoring, для экрана —
  Screen Recording (запрашиваются один раз при первом подключении).
- Энкодер H.264 программный: 30 кадров/с при 1080p идут на любом современном
  CPU; для 60 кадров/с выбирайте масштаб 75/50 %.
- Версии до переименования RDeX несовместимы с новыми сессиями
  (изменились метки HKDF) — обновляйте оба клиента вместе.
</details>

## Структура проекта

```
RDex/
├── apps/desktop/           Tauri-клиент (Rust + русский UI)
│   ├── src-tauri/src/      сеть, шифрование, захват, H.264, ввод, файлы, трей
│   ├── src-tauri/tauri.conf.json
│   └── ui/                 index.html + style.css + app.js (WebCodecs, canvas)
├── apps/server/            rdex-relay — релей для VPS (Rust / axum)
├── deploy/                 Caddyfile + systemd-юнит rdex-relay.service
├── docs/                   ARCHITECTURE.md, assets/ (баннер, логотип)
├── scripts/                build-macos.sh, build-windows.ps1, generate_icons.py
└── .github/workflows/      release.yml — сборка по тегу v*
```

<details>
<summary><b>Карта кода клиента</b></summary>

| Файл | Ответственность |
|---|---|
| `src-tauri/src/net.rs` | состояние приложения, релей, сессии, шифрованная маршрутизация, передача файлов |
| `src-tauri/src/host.rs` | сторона хоста: вызовы, поток захват → кодирование, ввод |
| `src-tauri/src/viewer.rs` | сторона зрителя: видео-канал в UI, пинги RTT |
| `src-tauri/src/capture.rs` | scrap-захват + BGRA → I420 (rayon) |
| `src-tauri/src/encoder.rs` | OpenH264, Annex-B ↔ AVCC, avcC для WebCodecs |
| `src-tauri/src/crypto.rs` | HKDF + AES-256-GCM + доказательство пароля |
| `src-tauri/src/input.rs` | enigo: клавиатура/мышь, маппинг `event.code` |
| `src-tauri/src/files.rs` | приём/отправка файлов, обзор ФС |
| `src-tauri/src/monitors.rs` | мониторы и координаты мыши (Windows / macOS) |
| `src-tauri/src/protocol.rs` | типы сообщений пиров и бинарных кадров |
| `apps/server/src/main.rs` | релей: регистрация, маршрутизация, присутствие |
</details>

## Отладка

- Логи релея: `journalctl -u rdex-relay -f`.
- Приложение: `npm run dev` в `apps/desktop` — ошибки WebSocket/декодера
  видны в консоли.
- Артефакты кадра на экране → кнопка «Кадр» (принудительный ключевой кадр).
- «Устройство офлайн» → проверьте, что оба приложения подключены к одному
  релею и токен совпадает.
- Тест релея из CLI:
  `curl https://ваш-домен/` → `{"service":"rdex-relay","ok":true}`.

## Лицензия

[MIT](LICENSE) — проект личный: используйте, дорабатывайте и размещайте
у себя свободно.
