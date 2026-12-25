"""Draws the frames written by the `snapshot` test into PNG pictures and an animated GIF.

    STABIA_SNAPSHOT=shot.json cargo test -p stabia-ui snapshot -- --ignored
    python docs/render.py shot.json docs/images
"""
import json
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

CW, CH, PAD, BAR = 10, 21, 16, 34
BACK, INK = (14, 17, 22), (205, 210, 220)

data = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
out = Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
fonts = Path("C:/Windows/Fonts")
text_font = ImageFont.truetype(str(fonts / "CascadiaMono.ttf"), 16)
symbol_font = ImageFont.truetype(str(fonts / "seguisym.ttf"), 14)
# Shapes and dingbats the text font lacks are drawn with the symbol font.
SYMBOLS = set("⇧✻◈▣❋◎◔◷▮❯◉⇊◆⇄✦≡✓✗☒☐▶●○✢✳✶✽⏺⎿⏵⏸✉⚠❖■□◇◌")


def draw(cells):
    width = data["width"]
    height = len(cells) // width
    image = Image.new("RGB", (width * CW + 2 * PAD, height * CH + PAD + BAR), BACK)
    pen = ImageDraw.Draw(image)
    # A window around it.
    for i, dot in enumerate([(240, 110, 100), (250, 204, 21), (110, 200, 130)]):
        pen.ellipse([PAD + i * 20, 12, PAD + i * 20 + 11, 23], fill=dot)
    pen.text((image.width // 2, 17), "stabia", font=text_font, fill=(120, 132, 156), anchor="mm")
    for i, (symbol, fg, bg) in enumerate(cells):
        x, y = PAD + (i % width) * CW, BAR + (i // width) * CH
        colour = tuple(fg) if fg else INK
        if bg:
            pen.rectangle([x, y, x + CW - 1, y + CH - 1], fill=tuple(bg))
        if symbol == "▀":
            pen.rectangle([x, y, x + CW - 1, y + CH // 2 - 1], fill=colour)
        elif symbol == "▄":
            pen.rectangle([x, y + CH // 2, x + CW - 1, y + CH - 1], fill=colour)
        elif symbol == "█":
            pen.rectangle([x, y, x + CW - 1, y + CH - 1], fill=colour)
        elif symbol in "▌▐" or "\U0001fb00" <= symbol <= "\U0001fb3b":
            # The 2 x 3 blocks, drawn so that no font has to have them.
            n = ord(symbol) - 0x1FB00
            bits = 21 if symbol == "▌" else 42 if symbol == "▐" else n + 1 + (n >= 20) + (n >= 40)
            for i in range(6):
                if bits >> i & 1:
                    px, py = x + i % 2 * CW // 2, y + i // 2 * CH // 3
                    pen.rectangle([px, py, px + CW // 2 - 1, py + CH // 3 - 1], fill=colour)
        elif symbol == "─":
            pen.line([x, y + CH // 2, x + CW, y + CH // 2], fill=colour)
        elif symbol == "│":
            pen.line([x + CW // 2, y, x + CW // 2, y + CH], fill=colour)
        elif symbol.strip():
            pen.text((x, y + 2), symbol, font=symbol_font if symbol in SYMBOLS else text_font, fill=colour)
    return image


images, times = [], []
for frame in data["frames"]:
    image = draw(frame["cells"])
    if frame["name"]:
        image.save(out / f"{frame['name']}.png", optimize=True)
    images.append(image.convert("P", palette=Image.ADAPTIVE, colors=255, dither=Image.Dither.NONE))
    times.append(frame["ms"])
images[0].save(out / "demo.gif", save_all=True, append_images=images[1:], duration=times, loop=0, optimize=True)
for file in sorted(out.iterdir()):
    print(f"{file.name}: {file.stat().st_size // 1024} KB")
