#!/usr/bin/env node
// The Sixel decoder of the Electron app's image addon, run by itself.
//
// xterm.js's image addon decodes Sixel with the `sixel` library, whose decoder is WebAssembly
// bundled into the addon. This takes the module out of the addon as the app loads it and
// drives it the way the library's `Decoder` class and the addon's `SixelHandler` do, so the
// size and every pixel of a picture can be compared with what the Rust decoder makes of the
// same string (crates/muxus-term/src/engine/images/sixel.rs, whose tests hold results of this).
//
// Usage: node hack/term-oracle-sixel.mjs MUXUS_CHECKOUT [--fill AABBGGRR] [--limit N] PAYLOAD...
//
// A PAYLOAD is what follows the `q` of a Sixel string, with \e for ESC allowed nowhere: only
// the data. The payloads are decoded in order by one decoder, as pictures that follow each
// other in a terminal (the colours a picture defines stay for the next). --fill is the
// colour of the pixels a picture leaves out, as the decoder keeps it (default 0, none), and
// --limit the size of the palette (default 4096). Each payload prints one line:
//   WIDTHxHEIGHT RGBA-HEX
// with the pixels row by row, eight hex digits each.

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const [checkout, ...rest] = process.argv.slice(2);
if (!checkout || rest.length === 0) {
  console.error('usage: term-oracle-sixel.mjs MUXUS_CHECKOUT [--fill AABBGGRR] [--limit N] PAYLOAD...');
  process.exit(2);
}
let fill = 0;
let limit = 4096;
const payloads = [];
for (let index = 0; index < rest.length; index++) {
  if (rest[index] === '--fill') fill = parseInt(rest[++index], 16) >>> 0;
  else if (rest[index] === '--limit') limit = Number(rest[++index]);
  else payloads.push(rest[index]);
}

const pnpm = join(checkout, 'node_modules', '.pnpm');
const folder = readdirSync(pnpm).find((name) => name.startsWith('@xterm+addon-image@'));
if (!folder) throw new Error('no @xterm/addon-image under ' + pnpm);
const bundle = readFileSync(join(pnpm, folder, 'node_modules', '@xterm', 'addon-image', 'lib', 'addon-image.mjs'), 'utf8');
const bytes = /CHUNK_SIZE:(\d+),PALETTE_SIZE:(\d+),MAX_WIDTH:(\d+),BYTES:"([A-Za-z0-9+/=]+)"/.exec(bundle);
if (!bytes) throw new Error('the Sixel decoder is not where it was in the addon');
const CHUNK_SIZE = Number(bytes[1]);
const PALETTE_SIZE = Number(bytes[2]);
const MAX_WIDTH = Number(bytes[3]);

// The library's colours (Colors.ts): what the addon starts the palette from.
const rgba = (r, g, b, a = 255) => (((a & 255) << 24) | ((b & 255) << 16) | ((g & 255) << 8) | (r & 255)) >>> 0;
const percent = (r, g, b) => (0xff000000 | (Math.round((b / 100) * 255) << 16) | (Math.round((g / 100) * 255) << 8) | Math.round((r / 100) * 255)) >>> 0;
const vt340 = [[0, 0, 0], [20, 20, 80], [80, 13, 13], [20, 80, 20], [80, 20, 80], [20, 80, 80], [80, 80, 20], [53, 53, 53], [26, 26, 26], [33, 33, 60], [60, 26, 26], [33, 60, 33], [60, 33, 60], [33, 60, 60], [60, 60, 33], [80, 80, 80]].map((c) => percent(...c));
const ansi = [rgba(0, 0, 0), rgba(205, 0, 0), rgba(0, 205, 0), rgba(205, 205, 0), rgba(0, 0, 238), rgba(205, 0, 205), rgba(0, 250, 205), rgba(229, 229, 229), rgba(127, 127, 127), rgba(255, 0, 0), rgba(0, 255, 0), rgba(255, 255, 0), rgba(92, 92, 255), rgba(255, 0, 255), rgba(0, 255, 255), rgba(255, 255, 255)];
const steps = [0, 95, 135, 175, 215, 255];
for (const r of steps) for (const g of steps) for (const b of steps) ansi.push(rgba(r, g, b));
for (let grey = 8; grey <= 238; grey += 10) ansi.push(rgba(grey, grey, grey));
const palette = new Uint32Array(ansi);
palette.set(vt340);

// The library's Decoder (Decoder.ts), as the addon bundles it.
class Decoder {
  constructor() {
    this.offset = MAX_WIDTH + 4;
    this.canvas = new Uint32Array(0);
    this.bandWidths = [];
    this.maxWidth = 0;
    this.minWidth = MAX_WIDTH;
    this.lastOffset = 0;
    this.currentHeight = 0;
    const module = new WebAssembly.Module(Buffer.from(bytes[4], 'base64'));
    const instance = new WebAssembly.Instance(module, { env: { handle_band: (width) => this.band(width), mode_parsed: (mode) => this.mode_parsed(mode) } });
    this.wasm = instance.exports;
    const memory = this.wasm.memory.buffer;
    this.chunk = new Uint8Array(memory, this.wasm.get_chunk_address(), CHUNK_SIZE);
    this.states = new Uint32Array(memory, this.wasm.get_state_address(), 12);
    this.palette = new Uint32Array(memory, this.wasm.get_palette_address(), PALETTE_SIZE);
    this.palette.set(palette);
    this.source = new Uint32Array(memory, this.wasm.get_p0_address());
    this.wasm.init(0xffffffff, 0, PALETTE_SIZE, 0);
  }
  get fillColor() { return this.states[0]; }
  get rasterWidth() { return this.states[6]; }
  get rasterHeight() { return this.states[7]; }
  get level() { return this.states[9]; }
  get mode() { return this.states[10]; }
  get fixedWidth() { return this.states[2] ? this.states[2] - 4 : 0; }
  get fixedHeight() { return this.states[3]; }
  mode_parsed(mode) {
    if (mode === 2) {
      const pixels = this.width * this.height;
      if (pixels > this.canvas.length) this.canvas = new Uint32Array(pixels);
      this.maxWidth = this.fixedWidth;
    } else if (mode === 1) {
      if (this.level === 2) {
        const pixels = Math.min(this.rasterWidth, MAX_WIDTH) * this.rasterHeight;
        if (pixels > this.canvas.length) this.canvas = new Uint32Array(pixels);
      } else if (this.canvas.length < 65536) this.canvas = new Uint32Array(65536);
    }
    return 0;
  }
  realloc(offset, additional) {
    const needed = offset + additional;
    if (needed > this.canvas.length) {
      const grown = new Uint32Array(Math.ceil(needed / 65536) * 65536);
      grown.set(this.canvas);
      this.canvas = grown;
    }
  }
  band(width) {
    const offset = this.offset;
    let at = this.lastOffset;
    if (this.mode === 2) {
      let remaining = this.height - this.currentHeight;
      let row = 0;
      while (row < 6 && remaining > 0) {
        this.canvas.set(this.source.subarray(offset * row, offset * row + width), at + width * row);
        row++;
        remaining--;
      }
      this.lastOffset += width * row;
      this.currentHeight += row;
    } else if (this.mode === 1) {
      this.realloc(at, width * 6);
      this.maxWidth = Math.max(this.maxWidth, width);
      this.minWidth = Math.min(this.minWidth, width);
      for (let row = 0; row < 6; ++row) this.canvas.set(this.source.subarray(offset * row, offset * row + width), at + width * row);
      this.bandWidths.push(width);
      this.lastOffset += width * 6;
      this.currentHeight += 6;
    }
    return 0;
  }
  get width() { return this.mode !== 1 ? this.fixedWidth : Math.max(this.maxWidth, this.wasm.current_width()); }
  get height() {
    if (this.mode !== 1) return this.fixedHeight;
    return this.wasm.current_width() ? this.bandWidths.length * 6 + this.wasm.current_height() : this.bandWidths.length * 6;
  }
  init(fillColor, paletteLimit) {
    this.wasm.init(0xffffffff, fillColor, paletteLimit, 1);
    this.bandWidths.length = 0;
    this.maxWidth = 0;
    this.minWidth = MAX_WIDTH;
    this.lastOffset = 0;
    this.currentHeight = 0;
  }
  decode(data) {
    let at = 0;
    while (at < data.length) {
      const length = Math.min(data.length - at, CHUNK_SIZE);
      this.chunk.set(data.subarray(at, at + length));
      at += length;
      this.wasm.decode(0, length);
    }
  }
  get data32() {
    if (this.mode === 0 || !this.width || !this.height) return new Uint32Array(0);
    const current = this.wasm.current_width();
    if (this.mode === 2) {
      let remaining = this.height - this.currentHeight;
      if (remaining > 0) {
        const offset = this.offset;
        const at = this.lastOffset;
        let row = 0;
        while (row < 6 && remaining > 0) {
          this.canvas.set(this.source.subarray(offset * row, offset * row + current), at + current * row);
          row++;
          remaining--;
        }
        if (remaining) this.canvas.fill(this.fillColor, at + current * row);
      }
      return this.canvas.subarray(0, this.width * this.height);
    }
    if (this.minWidth === this.maxWidth) {
      let uneven = false;
      if (current) {
        if (current !== this.minWidth) uneven = true;
        else {
          const offset = this.offset;
          const at = this.lastOffset;
          this.realloc(at, current * 6);
          for (let row = 0; row < 6; ++row) this.canvas.set(this.source.subarray(offset * row, offset * row + current), at + current * row);
        }
      }
      if (!uneven) return this.canvas.subarray(0, this.width * this.height);
    }
    const final = new Uint32Array(this.width * this.height);
    final.fill(this.fillColor);
    let to = 0;
    let from = 0;
    for (const width of this.bandWidths) {
      for (let row = 0; row < 6; ++row) {
        final.set(this.canvas.subarray(from, (from += width)), to);
        to += this.width;
      }
    }
    if (current) {
      const offset = this.offset;
      const rows = this.wasm.current_height();
      for (let row = 0; row < rows; ++row) final.set(this.source.subarray(offset * row, offset * row + current), to + this.width * row);
    }
    return final;
  }
}

const decoder = new Decoder();
for (const payload of payloads) {
  decoder.init(fill, limit);
  decoder.decode(Buffer.from(payload, 'latin1'));
  const { width, height } = decoder;
  let pixels = '';
  if (width && height) {
    const data = new Uint8Array(new Uint32Array(decoder.data32).buffer);
    pixels = Buffer.from(data.subarray(0, width * height * 4)).toString('hex');
  }
  console.log(width + 'x' + height + ' ' + pixels);
}
