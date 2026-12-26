"""Convert an Xvfb -fbdir framebuffer file (XWD) to PNG: xwd2png.py Xvfb_screen0 out.png"""
import struct
import sys

from PIL import Image

data = open(sys.argv[1], "rb").read()
fields = struct.unpack(">25I", data[:100])
header_size, _version, _fmt, _depth, width, height = fields[:6]
bits_per_pixel, bytes_per_line = fields[11], fields[12]
ncolors = fields[19]
offset = header_size + ncolors * 12
assert bits_per_pixel == 32, bits_per_pixel
image = Image.frombuffer("RGB", (width, height), data[offset:offset + bytes_per_line * height], "raw", "BGRX", bytes_per_line, 1)
image.save(sys.argv[2])
