#!/usr/bin/env python3
"""Write glyphs of Monaco's codicon font as SVG icons into assets/icons.

    python3 hack/extract_codicons.py ../muxus

The editor's own widgets (the problem widget, the suggest widget, Go to Symbol) show
codicons; muxus-rs draws icons from SVG files. This reads the glyph outlines out of the
font monaco-editor ships (codicon.ttf, MIT) and writes each as Codicon<Name>.svg, 16 units
square as the font is drawn at 16px. Only the standard library is used.
"""
import pathlib
import re
import struct
import sys

# Codicon name -> file name. The names are those of vs/base/common/codiconsLibrary.js.
ICONS = {
    "info": "CodiconInfo",
    "add": "CodiconAdd",
    "remove": "CodiconRemove",
    "case-sensitive": "CodiconCaseSensitive",
    "whole-word": "CodiconWholeWord",
    "chevron-right": "CodiconChevronRight",
    "chevron-down": "CodiconChevronDown",
    "symbol-method": "CodiconSymbolMethod",
    "symbol-variable": "CodiconSymbolVariable",
    "symbol-field": "CodiconSymbolField",
    "symbol-class": "CodiconSymbolClass",
    "symbol-interface": "CodiconSymbolInterface",
    "symbol-namespace": "CodiconSymbolNamespace",
    "symbol-property": "CodiconSymbolProperty",
    "symbol-ruler": "CodiconSymbolRuler",
    "symbol-enum": "CodiconSymbolEnum",
    "symbol-enum-member": "CodiconSymbolEnumMember",
    "symbol-keyword": "CodiconSymbolKeyword",
    "symbol-snippet": "CodiconSymbolSnippet",
    "symbol-color": "CodiconSymbolColor",
    "symbol-file": "CodiconSymbolFile",
    "references": "CodiconReferences",
    "folder": "CodiconFolder",
    "symbol-constant": "CodiconSymbolConstant",
    "symbol-structure": "CodiconSymbolStructure",
    "symbol-event": "CodiconSymbolEvent",
    "symbol-operator": "CodiconSymbolOperator",
    "symbol-parameter": "CodiconSymbolParameter",
    "symbol-key": "CodiconSymbolKey",
    "symbol-array": "CodiconSymbolArray",
    "symbol-boolean": "CodiconSymbolBoolean",
    "symbol-numeric": "CodiconSymbolNumeric",
    "symbol-string": "CodiconSymbolString",
    "symbol-misc": "CodiconSymbolMisc",
}


class Font:
    def __init__(self, data):
        self.data = data
        count = struct.unpack(">H", data[4:6])[0]
        self.tables = {}
        for index in range(count):
            tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * index : 28 + 16 * index])
            self.tables[tag.decode()] = (offset, length)
        head = self.table("head")
        self.units = struct.unpack(">H", head[18:20])[0]
        self.long_loca = struct.unpack(">h", head[50:52])[0] == 1
        self.ascent = struct.unpack(">h", self.table("hhea")[4:6])[0]
        self.glyph_count = struct.unpack(">H", self.table("maxp")[4:6])[0]
        self.cmap = self.read_cmap()

    def table(self, tag):
        offset, length = self.tables[tag]
        return self.data[offset : offset + length]

    def read_cmap(self):
        cmap = self.table("cmap")
        mapping = {}
        for index in range(struct.unpack(">H", cmap[2:4])[0]):
            offset = struct.unpack(">I", cmap[8 + 8 * index : 12 + 8 * index])[0]
            sub = cmap[offset:]
            fmt = struct.unpack(">H", sub[:2])[0]
            if fmt == 4:
                seg = struct.unpack(">H", sub[6:8])[0] // 2
                ends = struct.unpack(f">{seg}H", sub[14 : 14 + 2 * seg])
                starts = struct.unpack(f">{seg}H", sub[16 + 2 * seg : 16 + 4 * seg])
                deltas = struct.unpack(f">{seg}h", sub[16 + 4 * seg : 16 + 6 * seg])
                at = 16 + 6 * seg
                offsets = struct.unpack(f">{seg}H", sub[at : at + 2 * seg])
                for i in range(seg):
                    for code in range(starts[i], ends[i] + 1):
                        if code == 0xFFFF:
                            continue
                        if offsets[i] == 0:
                            glyph = (code + deltas[i]) & 0xFFFF
                        else:
                            where = at + 2 * i + offsets[i] + 2 * (code - starts[i])
                            glyph = struct.unpack(">H", sub[where : where + 2])[0]
                            if glyph:
                                glyph = (glyph + deltas[i]) & 0xFFFF
                        mapping.setdefault(code, glyph)
            elif fmt == 12:
                groups = struct.unpack(">I", sub[12:16])[0]
                for i in range(groups):
                    start, end, glyph = struct.unpack(">III", sub[16 + 12 * i : 28 + 12 * i])
                    for code in range(start, end + 1):
                        mapping.setdefault(code, glyph + code - start)
        return mapping

    def glyph_data(self, glyph):
        loca = self.table("loca")
        if self.long_loca:
            start, end = struct.unpack(">II", loca[4 * glyph : 4 * glyph + 8])
        else:
            start, end = (2 * v for v in struct.unpack(">HH", loca[2 * glyph : 2 * glyph + 4]))
        return self.table("glyf")[start:end]

    def contours(self, glyph):
        """The glyph's contours as lists of (x, y, on_curve)."""
        data = self.glyph_data(glyph)
        if not data:
            return []
        count = struct.unpack(">h", data[:2])[0]
        if count < 0:
            return self.composite(data)
        ends = struct.unpack(f">{count}H", data[10 : 10 + 2 * count])
        points = ends[-1] + 1 if count else 0
        at = 10 + 2 * count
        at += 2 + struct.unpack(">H", data[at : at + 2])[0]
        flags = []
        while len(flags) < points:
            flag = data[at]
            at += 1
            flags.append(flag)
            if flag & 8:
                flags.extend([flag] * data[at])
                at += 1
        def coords(short, same):
            nonlocal at
            value, out = 0, []
            for flag in flags:
                if flag & short:
                    delta = data[at]
                    at += 1
                    value += delta if flag & same else -delta
                elif not flag & same:
                    value += struct.unpack(">h", data[at : at + 2])[0]
                    at += 2
                out.append(value)
            return out
        xs = coords(2, 16)
        ys = coords(4, 32)
        result, start = [], 0
        for end in ends:
            result.append([(xs[i], ys[i], bool(flags[i] & 1)) for i in range(start, end + 1)])
            start = end + 1
        return result

    def composite(self, data):
        result, at = [], 10
        while True:
            flags, glyph = struct.unpack(">HH", data[at : at + 4])
            at += 4
            if flags & 1:
                dx, dy = struct.unpack(">hh", data[at : at + 4])
                at += 4
            else:
                dx, dy = struct.unpack(">bb", data[at : at + 2])
                at += 2
            a, b, c, d = 1.0, 0.0, 0.0, 1.0
            if flags & 8:
                a = d = struct.unpack(">h", data[at : at + 2])[0] / 16384
                at += 2
            elif flags & 0x40:
                a, d = (v / 16384 for v in struct.unpack(">hh", data[at : at + 4]))
                at += 4
            elif flags & 0x80:
                a, b, c, d = (v / 16384 for v in struct.unpack(">hhhh", data[at : at + 8]))
                at += 8
            for contour in self.contours(glyph):
                result.append([(a * x + c * y + dx, b * x + d * y + dy, on) for x, y, on in contour])
            if not flags & 0x20:
                return result


def path_of(font, glyph):
    scale = 16 / font.units
    def point(x, y):
        return f"{round(x * scale, 3):g} {round((font.ascent - y) * scale, 3):g}"
    parts = []
    for contour in font.contours(glyph):
        # Start on a point of the curve; between two control points lies one that is implied.
        if not contour[0][2]:
            if contour[-1][2]:
                contour = contour[-1:] + contour[:-1]
            else:
                first, last = contour[0], contour[-1]
                contour = [((first[0] + last[0]) / 2, (first[1] + last[1]) / 2, True)] + contour
        parts.append("M" + point(*contour[0][:2]))
        control = None
        for x, y, on in contour[1:] + contour[:1]:
            if on:
                parts.append(("Q" + point(*control) + " " if control else "L") + point(x, y))
                control = None
            else:
                if control:
                    middle = ((control[0] + x) / 2, (control[1] + y) / 2)
                    parts.append("Q" + point(*control) + " " + point(*middle))
                control = (x, y)
        parts.append("Z")
    return "".join(parts)


def main():
    muxus = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "../muxus").resolve()
    found = sorted(muxus.glob("node_modules/.pnpm/monaco-editor@*/node_modules/monaco-editor"))
    if not found:
        sys.exit(f"monaco-editor is not installed; run pnpm install in {muxus}")
    monaco = found[-1] / "esm/vs/base"
    library = (monaco / "common/codiconsLibrary.js").read_text()
    library += (monaco / "common/codiconsUtil.js").read_text() if (monaco / "common/codiconsUtil.js").exists() else ""
    codes = {name: int(code, 16) for name, code in re.findall(r"register\('([a-z0-9-]+)', 0x([0-9a-f]+)\)", library)}
    font = Font((monaco / "browser/ui/codicons/codicon/codicon.ttf").read_bytes())
    out = pathlib.Path(__file__).resolve().parent.parent / "assets" / "icons"
    for name, file_name in ICONS.items():
        if name not in codes:
            sys.exit(f"the codicon font has no {name}")
        path = path_of(font, font.cmap[codes[name]])
        svg = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16" fill="currentColor"><path d="{path}"/></svg>\n'
        (out / f"{file_name}.svg").write_text(svg)
        print(file_name)


if __name__ == "__main__":
    main()
