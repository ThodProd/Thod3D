"""Generate SVG and Windows ICO from the same polygon coordinates."""
import math
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).parent
BACKGROUND = (233, 241, 250)
EDGES = (66, 99, 139)
FACES = [
    ([(10, 24), (32, 12), (54, 24), (32, 37)], (218, 232, 251)),
    ([(10, 24), (32, 37), (32, 53), (10, 40)], (183, 205, 236)),
    ([(32, 37), (54, 24), (54, 40), (32, 53)], (134, 166, 213)),
    ([(21, 24), (32, 18), (43, 24), (32, 30)], (133, 164, 208)),
]


def color(rgb):
    return "#%02x%02x%02x" % rgb


def svg():
    parts = ['<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">',
             f'<rect width="64" height="64" rx="15" fill="{color(BACKGROUND)}"/>']
    for points, rgb in FACES:
        path = " ".join(f"{x},{y}" for x, y in points)
        parts.append(f'<polygon points="{path}" fill="{color(rgb)}" stroke="{color(EDGES)}" stroke-width="2" stroke-linejoin="round"/>')
    return "\n".join(parts + ["</svg>", ""])


def polygon_color(x, y, points, rgb):
    distances = []
    crosses = []
    for (a, b), (c, d) in zip(points, points[1:] + points[:1]):
        dx, dy = c-a, d-b
        t = min(1, max(0, ((x-a)*dx+(y-b)*dy)/(dx*dx+dy*dy)))
        distances.append((x-a-t*dx)**2 + (y-b-t*dy)**2)
        crosses.append(dx*(y-b)-dy*(x-a))
    if min(distances) <= 1:
        return EDGES
    if all(v >= 0 for v in crosses) or all(v <= 0 for v in crosses):
        return rgb
    return None


def sample(x, y):
    if max(15-x, x-49, 0)**2 + max(15-y, y-49, 0)**2 > 225:
        return (0, 0, 0, 0)
    rgb = BACKGROUND
    for points, face in FACES:
        rgb = polygon_color(x, y, points, face) or rgb
    return (*rgb, 255)


def render(size):
    count = 4 if size >= 64 else 16
    span = math.isqrt(count)
    for y in range(size):
        for x in range(size):
            samples = [sample((x+(i+0.5)/span)*64/size, (y+(j+0.5)/span)*64/size)
                       for j in range(span) for i in range(span)]
            alpha = sum(pixel[3] for pixel in samples)
            yield from [round(sum(p[k]*p[3] for p in samples)/alpha) if alpha else 0 for k in range(3)]
            yield round(alpha/count)


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind+data))


def png(size, rgba):
    head = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    rows = b"".join(b"\0"+rgba[i:i+size*4] for i in range(0, len(rgba), size*4))
    return b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR", head)+chunk(b"IDAT", zlib.compress(rows))+chunk(b"IEND", b"")


def main():
    (ROOT/"icon.svg").write_text(svg(), encoding="utf-8")
    sizes = (16, 24, 32, 48, 64, 128, 256)
    offset = 6+16*len(sizes)
    records = []
    frames = []
    for size in sizes:
        rgba = bytes(render(size))
        if size == 64:
            (ROOT/"icon.rgba").write_bytes(rgba)
        frame = png(size, rgba)
        records.append(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(frame), offset))
        frames.append(frame)
        offset += len(frame)
    (ROOT/"thod3d.ico").write_bytes(struct.pack("<HHH", 0, 1, len(sizes))+b"".join(records+frames))


if __name__ == "__main__":
    main()
