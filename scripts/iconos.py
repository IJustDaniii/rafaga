"""Dibuja el icono de Ráfaga en todos los tamaños. Requiere Pillow.

Cinco tiras paralelas que juntas forman una flecha hacia abajo: muchas
conexiones, una sola descarga. En tamaños pequeños quedan tres.
"""
from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
INK, PAPER = (23, 23, 26, 255), (250, 250, 249, 255)


def draw(size: int) -> Image.Image:
    scale = 8
    n = size * scale
    image = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    pen = ImageDraw.Draw(image)
    pen.rounded_rectangle((0, 0, n - 1, n - 1), radius=n * 0.23, fill=INK)
    small = size <= 24
    # (arriba, abajo) de cada tira, en fracciones del lado
    bars = (
        [(0.20, 0.56), (0.20, 0.82), (0.20, 0.56)]
        if small
        else [(0.22, 0.42), (0.22, 0.61), (0.22, 0.80), (0.22, 0.61), (0.22, 0.42)]
    )
    width, gap = (0.165, 0.085) if small else (0.098, 0.036)
    x = (1 - width * len(bars) - gap * (len(bars) - 1)) / 2
    for top, bottom in bars:
        box = [v * n for v in (x, top, x + width, bottom)]
        pen.rounded_rectangle(box, radius=width * n / 2, fill=PAPER)
        x += width + gap
    return image.resize((size, size), Image.LANCZOS)


app = ROOT / "crates/app/icons"
draw(32).save(app / "32x32.png")
draw(128).save(app / "128x128.png")
draw(256).save(app / "128x128@2x.png")
draw(512).save(app / "icon.png")
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
images = [draw(s) for s in sizes]
images[-1].save(app / "icon.ico", sizes=[(s, s) for s in sizes], append_images=images[:-1])
for s in (16, 32, 48, 128):
    draw(s).save(ROOT / f"extension/icons/{s}.png")
