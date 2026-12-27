"""Makes Aevaleron's icons from src-tauri/icons/source.png, the mascot picture.

    python tools/make-native-icon.py [--sheet out.png]      (needs Pillow)

Writes, all in src-tauri/icons and all committed:
  icon.ico        the exe, the installer and the windows (16 to 256 px)
  favicon.ico     the browser page shown after signing in (16 and 32 px)
  tray-<n>.png    the notification area, 16 px at 100 to 300 % scale
Up to 24 px, and in the whole favicon, they are a drawing of the same head
(small()), not the picture.

--sheet also writes a contact sheet of every size on dark and on light, with
the tray's marked state, for looking at.

From 32 px up the picture is only cropped, scaled and sharpened, never
redrawn: the smaller the icon, the closer the crop. Under that even a close
crop is a smudge with no eyes, and its cream tile is gone on a light taskbar.
So the small ones are drawn for their size: the whole head of hair with a
little space round it, a flat face, two closed eyes at least 2 px thick, a
dark edge, on a tile of a middle tone that holds on light and on dark.
(tools/make-icon.js is the old Electron app's arrow icon.)
"""

import argparse
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageEnhance, ImageFilter

ICONS = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
TRAY = [16, 20, 24, 32, 40, 48]
FAVICON = [16, 32]

# Up to this size: (centre x, centre y, side) of the square cut from the
# source, how hard to sharpen (percent), and how much contrast to add.
CROPS = [
    (32, (141, 158, 112), 60, 1.1),
    (48, (141, 153, 134), 50, 1.05),
    (64, (147, 151, 176), 40, 1.0),
    (256, (148, 151, 204), 0, 1.0),
]
CORNER = 0.22  # the tile's corner radius, as a part of its side
DRAWN = 24  # up to this size the icon is drawn, not cropped

TILE = (201, 138, 132)
EDGE = (52, 58, 72)
HAIR = (160, 188, 201)
FACE = (255, 236, 224)
EYES = (48, 36, 44)


def small(size):
    """The head, drawn at 16 times the size and averaged down."""
    k = 16
    n = size * k
    img = Image.new("RGB", (n, n), TILE)
    d = ImageDraw.Draw(img)
    at = lambda *p: [v * n / 100 for v in p]
    # One pixel of dark edge round the hair, whatever the size.
    edge = 100 / size

    def hair(colour, grow):
        d.ellipse(at(12 - grow, 15 - grow, 88 + grow, 87 + grow), fill=colour)
        # The tufts at the sides, and the one that stands up on top.
        for side in (-1, 1):
            x = lambda v: 50 + side * v
            d.polygon(at(x(28), 50 - grow, x(45 + grow), 73 + grow / 2, x(25), 86 + grow), fill=colour)
        d.polygon(at(43 - grow, 22, 66 + grow, 5 - grow / 2, 60 + grow, 24), fill=colour)

    hair(EDGE, edge)
    hair(HAIR, 0)
    d.ellipse(at(20, 36, 80, 85), fill=FACE)
    # The fringe: three locks over the top of the face.
    d.polygon(at(16, 30, 84, 30, 82, 50, 70, 54, 60, 44, 49, 55, 38, 44, 29, 54, 18, 50), fill=HAIR)
    # Closed eyes: a hanging curve each, on whole pixels so that they stay
    # dark, two thick all along: its ends, its body, the bottom of the bow.
    top = round(size * 0.57)
    wide = max(4, round(size * 0.21))
    gap = max(2, size // 8)
    gap += (size - gap) % 2
    left = (size - gap) // 2 - wide
    dark = lambda x0, y, x1: d.rectangle((x0 * k, y * k, x1 * k - 1, (y + 1) * k - 1), fill=EYES)
    for x in (left, size - left - wide):
        dark(x, top, x + 1)
        dark(x + wide - 1, top, x + wide)
        dark(x, top + 1, x + wide)
        dark(x + 1, top + 2, x + wide - 1)
    return img.resize((size, size), Image.BOX)


def picture(source, size):
    (cx, cy, side), sharpen, contrast = next(c[1:] for c in CROPS if size <= c[0])
    box = (cx - side / 2, cy - side / 2, cx + side / 2, cy + side / 2)
    img = source.resize((size, size), Image.LANCZOS, box=box)
    if contrast != 1.0:
        img = ImageEnhance.Contrast(img).enhance(contrast)
        img = ImageEnhance.Color(img).enhance(contrast)
    if sharpen:
        img = img.filter(ImageFilter.UnsharpMask(radius=0.6, percent=sharpen, threshold=0))
    return img


def tile(source, size, drawn=False):
    img = small(size) if drawn or size <= DRAWN else picture(source, size)
    big = Image.new("L", (size * 8, size * 8), 0)
    ImageDraw.Draw(big).rounded_rectangle(
        (0, 0, size * 8 - 1, size * 8 - 1), radius=size * 8 * CORNER, fill=255
    )
    img = img.convert("RGBA")
    img.putalpha(big.resize((size, size), Image.BOX))
    return img


def png(img):
    out = io.BytesIO()
    img.save(out, "PNG", optimize=True)
    return out.getvalue()


def dib(img):
    """A 32-bit bitmap entry: what every icon reader takes at small sizes."""
    w, h = img.size
    head = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = img.transpose(Image.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
    clear = img.getchannel("A").point(lambda a: 255 if a == 0 else 0)
    mask = clear.convert("1").transpose(Image.FLIP_TOP_BOTTOM).tobytes()
    row = (w + 7) // 8
    pad = b"\0" * (-row % 4)
    mask = b"".join(mask[y * row : (y + 1) * row] + pad for y in range(h))
    return head + pixels + mask


def ico(images, encode):
    entries, blobs = b"", b""
    at = 6 + 16 * len(images)
    for img in images:
        data = encode(img)
        side = img.width % 256  # 256 is written as 0
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), at + len(blobs))
        blobs += data
    return struct.pack("<HHH", 0, 1, len(images)) + entries + blobs


def marked(img):
    """The tray's listening state, as mark() in src-tauri/src/tray.rs."""
    img, w = img.copy(), img.width
    r = w * 0.22
    ring, c = r + max(w * 0.09, 1.0), w - r - 0.5
    for y in range(w):
        for x in range(w):
            d = ((x + 0.5 - c) ** 2 + (y + 0.5 - c) ** 2) ** 0.5
            dot = min(max(r + 0.5 - d, 0), 1)
            if dot > 0:
                img.putpixel((x, y), (255, 69, 58, round(dot * 255)))
            elif d <= ring:
                img.putpixel((x, y), (0, 0, 0, 0))
    return img


def sheet(tiles):
    """Each size as it is, the small ones enlarged under it, marked last."""
    width = sum(max(s, 40) + 16 for s in SIZES) + 16
    zoomed = 16 + sum(s * 5 + 12 for s in TRAY[:4])
    width = max(width, zoomed * 2)
    out = Image.new("RGB", (width, 2 * 480))
    for half, back in enumerate([(32, 32, 32), (243, 243, 243)]):
        band = Image.new("RGBA", (width, 480), back + (255,))
        x = 16
        for s in SIZES:
            band.alpha_composite(tiles[s], (x, 16))
            if s in TRAY:
                band.alpha_composite(marked(tiles[s]), (x, 80))
            x += max(s, 40) + 16
        x = 16
        for change in (lambda t: t, marked):
            for s in TRAY[:4]:
                big = change(tiles[s]).resize((s * 5, s * 5), Image.NEAREST)
                band.alpha_composite(big, (x, 296))
                x += s * 5 + 12
        out.paste(band.convert("RGB"), (0, half * 480))
    return out


def main():
    args = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    args.add_argument("--sheet", type=Path)
    args = args.parse_args()
    source = Image.open(ICONS / "source.png").convert("RGB")
    tiles = {s: tile(source, s) for s in SIZES}
    entry = lambda img: dib(img) if img.width < 128 else png(img)
    (ICONS / "icon.ico").write_bytes(ico([tiles[s] for s in SIZES], entry))
    (ICONS / "favicon.ico").write_bytes(ico([tile(source, s, drawn=True) for s in FAVICON], png))
    for s in TRAY:
        (ICONS / f"tray-{s}.png").write_bytes(png(tiles[s]))
    if args.sheet:
        sheet(tiles).save(args.sheet)


if __name__ == "__main__":
    main()
