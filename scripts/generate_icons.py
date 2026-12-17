#!/usr/bin/env python3
# Генератор иконок RDeX Personal.
#
# Рисует минималистичный логотип (тёмный скруглённый квадрат, экран,
# курсор акцентного градиента и три «сигнальные» точки) и собирает
# весь набор иконок для Tauri: PNG, icon.ico, icon.icns.
#
# Зависимости: Pillow (pip install pillow)
# Запуск из корня репозитория:
#   python3 scripts/generate_icons.py
# Опционально: python3 scripts/generate_icons.py <путь/к/каталогу>

import struct
import sys
from pathlib import Path

try:
    from PIL import Image, ImageDraw, ImageOps
except ImportError:
    print("Нужен Pillow: pip install pillow")
    sys.exit(1)

# Палитра (современный минимализм: тёмный фон + один акцентный градиент)
BG_TOP = (24, 33, 54)        # #182136
BG_BOTTOM = (11, 15, 24)     # #0B0F18
SCREEN_STROKE = (230, 237, 247)  # #E6EDF7
SCREEN_FILL = (10, 14, 22)   # #0A0E16
ACCENT_1 = (76, 201, 255)    # #4CC9FF
ACCENT_2 = (124, 140, 255)   # #7C8CFF

CANVAS = 1024


def v_gradient(size, top, bottom):
    """Вертикальный градиент RGBA заданного размера."""
    base = Image.linear_gradient("L").resize(size)
    rgb = ImageOps.colorize(base, black=top, white=bottom)
    return rgb.convert("RGBA")


def accent_gradient(size):
    """Диагональный акцентный градиент (для курсора)."""
    base = Image.linear_gradient("L").resize(size).rotate(45, expand=True)
    base = ImageOps.fit(base, size)
    rgb = ImageOps.colorize(base, black=ACCENT_2, white=ACCENT_1)
    return rgb.convert("RGBA")


def rounded_mask(size, box, radius):
    mask = Image.new("L", size, 0)
    d = ImageDraw.Draw(mask)
    d.rounded_rectangle(box, radius=radius, fill=255)
    return mask


def draw_master(margin, radius):
    """Рисует логотип на квадрате CANVAS x CANVAS с отступом margin."""
    img = Image.new("RGBA", (CANVAS, CANVAS), (0, 0, 0, 0))

    # Фон: скруглённый квадрат с вертикальным градиентом.
    box = (margin, margin, CANVAS - 1 - margin, CANVAS - 1 - margin)
    bg = v_gradient((CANVAS, CANVAS), BG_TOP, BG_BOTTOM)
    img.paste(bg, (0, 0), rounded_mask((CANVAS, CANVAS), box, radius))

    d = ImageDraw.Draw(img)

    # «Экран»: светлая обводка, тёмная заливка, крупный радиус.
    sx0, sy0, sx1, sy1 = 252, 292, 772, 732
    d.rounded_rectangle(
        (sx0, sy0, sx1, sy1), radius=56,
        fill=SCREEN_FILL + (255,), outline=SCREEN_STROKE + (255,), width=16,
    )

    # Курсор (классическая стрелка) с акцентным градиентом.
    cursor_pts = [
        (0, 0), (0, 57), (14, 45), (24, 70), (33, 66),
        (23, 42), (40, 40),
    ]
    scale = 2.4
    cx, cy = 430, 390
    poly = [(cx + x * scale, cy + y * scale) for x, y in cursor_pts]
    xs = [p[0] for p in poly]
    ys = [p[1] for p in poly]
    cw, ch = int(max(xs) - min(xs)) + 8, int(max(ys) - min(ys)) + 8
    grad = accent_gradient((cw, ch))
    cmask = Image.new("L", (cw, ch), 0)
    ImageDraw.Draw(cmask).polygon(
        [(x - min(xs) + 4, y - min(ys) + 4) for x, y in poly], fill=255,
    )
    img.paste(grad, (int(min(xs)) - 4, int(min(ys)) - 4), cmask)

    # Три «сигнальные» точки под экраном: соединение установлено.
    for i, (alpha, dx) in enumerate([(255, 0), (150, 50), (70, 100)]):
        x = 487 + dx
        d.ellipse(
            (x - 14, 798 - 14, x + 14, 798 + 14),
            fill=ACCENT_1 + (alpha,),
        )
    return img


def write_icns(path, master):
    """Собирает icon.icns вручную: контейнеры icns + PNG-представления."""
    types = [
        ("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256),
        ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024),
    ]
    chunks = b""
    for t, size in types:
        png = master.resize((size, size), Image.LANCZOS)
        raw = png.tobytes()
        import io
        buf = io.BytesIO()
        png.save(buf, "PNG")
        data = buf.getvalue()
        chunks += t.encode("ascii") + struct.pack(">I", 8 + len(data)) + data
    with open(path, "wb") as f:
        f.write(b"icns" + struct.pack(">I", 8 + len(chunks)) + chunks)


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else \
        Path(__file__).resolve().parent.parent / "apps/desktop/src-tauri/icons"
    out.mkdir(parents=True, exist_ok=True)

    # macOS-мастер: поля по гайдлайнам Big Sur (иконка ~82% холста).
    macos = draw_master(margin=100, radius=185)
    # Плоский мастер (без полей): источник для PNG/ICO Windows и tauri icon.
    flat = draw_master(margin=0, radius=230)

    # Основные PNG.
    pngs = {
        "1024x1024.png": flat,
        "icon.png": flat.resize((512, 512), Image.LANCZOS),
        "128x128@2x.png": flat.resize((256, 256), Image.LANCZOS),
        "128x128.png": flat.resize((128, 128), Image.LANCZOS),
        "32x32.png": flat.resize((32, 32), Image.LANCZOS),
    }
    # Windows Square*-логотипы (ассеты установщика) + StoreLogo.
    for name, size in [
        ("Square30x30Logo.png", 30), ("Square44x44Logo.png", 44),
        ("StoreLogo.png", 50), ("Square71x71Logo.png", 71),
        ("Square89x89Logo.png", 89), ("Square107x107Logo.png", 107),
        ("Square142x142Logo.png", 142), ("Square150x150Logo.png", 150),
        ("Square284x284Logo.png", 284), ("Square310x310Logo.png", 310),
    ]:
        pngs[name] = flat.resize((size, size), Image.LANCZOS)
    for name, im in pngs.items():
        im.save(out / name, "PNG")

    # icon.ico: несколько размеров внутри одного файла.
    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [flat.resize((s, s), Image.LANCZOS) for s in ico_sizes]
    frames[-1].save(
        out / "icon.ico", format="ICO",
        sizes=[(s, s) for s in ico_sizes], append_images=frames[:-1],
    )

    # icon.icns.
    write_icns(out / "icon.icns", macos)

    print(f"Готово: {len(pngs) + 2} файлов в {out}")


if __name__ == "__main__":
    main()
