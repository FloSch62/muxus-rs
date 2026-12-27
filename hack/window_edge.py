"""Check that an unmaximized window has no light outline around it.

    python3 hack/window_edge.py shot.png [shot.png ...]
    python3 hack/window_edge.py --self-test

Finds the window by its top bar (the longest run of one color in a row of the
upper third: a row of the bar above its buttons spans the whole window), then
looks at the four device pixels just outside its top, left and right edges. A
frame drawn by the app's own client decorations shades into the desktop there:
going outward the shadow only gets lighter. A 1px border in a light color (the
regression this guards) is a line much brighter than both the top bar inside
it and what lies just beyond it. Exits 1 when any shot has one.

A display without a window manager has no floating window: hack/xshot.sh sizes
the window to the whole screen and says so in the picture (the PNG text
"Window"), and the app draws no frame of its own there, as such a display
offers no client decorations. Then there is nothing outside the window to look
at, and the widest thing with an edge is a pane inside it, whose dividers are
no outline. Such a shot is reported as not checked and does not fail.

Needs Pillow (python3-pil).
"""

import sys

try:
    from PIL import Image, ImageDraw, ImageFilter
except ImportError:  # pragma: no cover - environment dependent
    sys.exit("window_edge.py needs Pillow (python3-pil)")

# How much brighter than the top bar, and than what lies beyond it, an edge
# pixel may be (shadow, antialiasing).
TOLERANCE = 30
# How many pixels just outside an edge are looked at, and how many beyond those.
EDGE = 4
BEYOND = 8
# What hack/xshot.sh writes into a picture whose window has no desktop around it.
FILLS_SCREEN = "fills the screen"


def luminance(pixel):
    return 0.2126 * pixel[0] + 0.7152 * pixel[1] + 0.0722 * pixel[2]


def same(a, b):
    return max(abs(x - y) for x, y in zip(a, b)) <= 2


def find_window(image):
    """The top bar's row with the longest run of one color: (y, left, right, top).

    A row that is one color from end to end is the desktop above the window (or
    a bar of a window as wide as the picture): it is only taken when no row has
    an end inside the picture.
    """
    width, height = image.size
    pixels = image.load()
    best = (0, 0, 0, 0)
    whole = None
    for y in range(height // 12, height // 3, 4):
        start = 0
        for x in range(1, width + 1):
            if x == width or not same(pixels[x, y], pixels[start, y]):
                if x - start == width:
                    whole = whole or (width, y, 0, width - 1)
                elif x - start > best[0]:
                    best = (x - start, y, start, x - 1)
                start = x
    _, y, left, right = best if best[0] else whole
    centre = (left + right) // 2
    bar = pixels[centre, y]
    top = y
    while top > 0 and same(pixels[centre, top - 1], bar):
        top -= 1
    return y, left, right, top


def outward(start, step, count, size):
    """`count` points from `start` on, `step` apart, as far as they are in the picture."""
    points = [(start[0] + step[0] * index, start[1] + step[1] * index) for index in range(count)]
    return [(x, y) for x, y in points if 0 <= x < size[0] and 0 <= y < size[1]]


def check_image(image):
    """(ok, checked, text) for one picture."""
    if image.info.get("Window") == FILLS_SCREEN:
        return True, False, "the window fills the screen (no window manager), no edge to look at: NOT CHECKED"
    image = image.convert("RGB")
    pixels = image.load()
    y, left, right, top = find_window(image)
    centre = (left + right) // 2
    bar = luminance(pixels[centre, y])
    # Outward from each edge: the pixels next to it, then the ones beyond those.
    sides = {"top": ((centre, top - 1), (0, -1)), "left": ((left - 1, y), (-1, 0)), "right": ((right + 1, y), (1, 0))}
    outlined = []
    brightest = None
    for name, (start, step) in sides.items():
        strip = outward(start, step, EDGE + BEYOND, image.size)
        edge, beyond = strip[:EDGE], strip[EDGE:]
        if not edge:
            continue
        light = max(luminance(pixels[point]) for point in edge)
        brightest = light if brightest is None else max(brightest, light)
        # A shadow gets lighter outward; a line stands out from both sides.
        after = min((luminance(pixels[point]) for point in beyond), default=bar)
        if light > bar + TOLERANCE and light > after + TOLERANCE:
            outlined.append(name)
    where = f"window {left}..{right} from y {top}, top bar luminance {bar:.0f}"
    if brightest is None:
        return True, False, f"{where}: nothing of the picture lies outside it: NOT CHECKED"
    verdict = f"LIGHT OUTLINE ({', '.join(outlined)})" if outlined else "ok"
    return not outlined, True, f"{where}, brightest edge pixel {brightest:.0f}: {verdict}"


def check(path):
    ok, _, text = check_image(Image.open(path))
    print(f"{path}: {text}")
    return ok


def synthetic(bar, desktop, *, outline=None, shadow=True):
    """A 600x400 picture of a floating window with a top bar, for the self-test."""
    image = Image.new("RGB", (600, 400), desktop)
    box = (60, 40, 539, 359)
    if shadow:
        # The frame's shadow: darkest at the window, gone a few pixels out.
        shade = Image.new("L", image.size, 0)
        ImageDraw.Draw(shade).rectangle(box, fill=150)
        shade = shade.filter(ImageFilter.GaussianBlur(8))
        image.paste((0, 0, 0), mask=shade)
    draw = ImageDraw.Draw(image)
    if outline:
        draw.rectangle((box[0] - 1, box[1] - 1, box[2] + 1, box[3] + 1), fill=outline)
    draw.rectangle(box, fill=bar)
    # A pane with a divider beside it, inside the window.
    draw.rectangle((box[0] + 100, box[1] + 60, box[2] - 8, box[3] - 20), fill=(28, 28, 30))
    draw.line((box[0] + 99, box[1] + 60, box[0] + 99, box[3] - 20), fill=(70, 70, 76))
    return image


def self_test():
    dark, light = (30, 30, 33), (243, 243, 245)
    filling = synthetic(dark, dark, shadow=False)
    filling.info["Window"] = FILLS_SCREEN
    cases = [
        ("a dark window whose shadow shades into a dark desktop", synthetic(dark, (48, 52, 60)), (True, True)),
        ("a dark window whose shadow shades into a light desktop", synthetic(dark, (200, 205, 215)), (True, True)),
        ("a dark window with a light line around it", synthetic(dark, (48, 52, 60), outline=(120, 120, 128)), (False, True)),
        (
            "a dark window with a light line and no shadow",
            synthetic(dark, (90, 90, 96), outline=(230, 230, 235), shadow=False),
            (False, True),
        ),
        (
            "a dark window with a light line on a light desktop",
            synthetic(dark, (200, 205, 215), outline=(250, 250, 252)),
            (False, True),
        ),
        ("a light window on a dark desktop", synthetic(light, (48, 52, 60)), (True, True)),
        ("a window that fills the screen", filling, (True, False)),
    ]
    failed = 0
    for name, image, expected in cases:
        ok, checked, text = check_image(image)
        good = (ok, checked) == expected
        failed += not good
        print(f"{'pass' if good else 'FAIL'}: {name}: {text}")
    return failed == 0


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(0 if self_test() else 1)
    results = [check(path) for path in sys.argv[1:]]
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
