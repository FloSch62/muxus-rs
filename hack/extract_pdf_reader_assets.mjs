// Extract what Chromium's PDF reader draws with into assets: its icons as SVG and its font.
//
//   node hack/extract_pdf_reader_assets.mjs ../muxus
//
// The Muxus client shows a PDF in an <iframe>, where Chromium's own reader draws it with its
// toolbar. The reader's icons are in the resources.pak of the Electron the client is built
// with: an icon set per name (`<cr-iconset name="pdf" size="20">`), each icon a `<g id>` of
// paths. They are written out as `PdfReader<Name>.svg` in the form of the Material icons
// beside them (`features/sftp/pdf_view` draws them). Its text is set in Roboto, which the
// same file carries as WOFF2 (regular and medium); those go to assets/fonts as they are, and
// the reader unpacks them when it first opens.
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const muxus = path.resolve(process.argv[2] ?? '../muxus');
const out = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..', 'assets', 'icons');

const pnpm = path.join(muxus, 'node_modules', '.pnpm');
const pak = fs
  .readdirSync(pnpm)
  .filter((name) => name.startsWith('electron@'))
  .sort()
  .map((name) => path.join(pnpm, name, 'node_modules', 'electron', 'dist', 'resources.pak'))
  .filter((file) => fs.existsSync(file))
  .pop();
if (!pak) throw new Error('electron is not installed; run pnpm install in ' + muxus);

/** The resources of a .pak (version 5), unpacked: gzip, or brotli behind an 8-byte header. */
function* resources(file) {
  const bytes = fs.readFileSync(file);
  if (bytes.readUInt32LE(0) !== 5) throw new Error('resources.pak is not of version 5');
  const count = bytes.readUInt16LE(8);
  const offset = (index) => bytes.readUInt32LE(12 + index * 6 + 2);
  for (let index = 0; index < count; index++) {
    let data = bytes.subarray(offset(index), offset(index + 1));
    if (data[0] === 0x1f && data[1] === 0x8b) data = zlib.gunzipSync(data);
    else if (data[0] === 0x1e && data[1] === 0x9b) data = zlib.brotliDecompressSync(data.subarray(8));
    yield data;
  }
}

/** The family a WOFF2 font names itself (name id 1 of the Windows platform). */
function family(font) {
  const KNOWN = ['cmap', 'head', 'hhea', 'hmtx', 'maxp', 'name'];
  let at = 48;
  const number = () => {
    let value = 0;
    for (let byte = 0x80; byte & 0x80; ) {
      byte = font[at++];
      value = (value << 7) | (byte & 0x7f);
    }
    return value;
  };
  let before = 0;
  let name = null;
  for (let table = 0; table < font.readUInt16BE(12); table++) {
    const flags = font[at++];
    let tag = KNOWN[flags & 63] ?? String(flags & 63);
    if ((flags & 63) === 63) {
      tag = font.subarray(at, at + 4).toString('latin1');
      at += 4;
    }
    let length = number();
    // glyf (10) and loca (11) are transformed by default, the others only when flagged.
    const transformed = (flags & 63) === 10 || (flags & 63) === 11 ? flags >> 6 === 0 : flags >> 6 !== 0;
    if (transformed) length = number();
    if (tag === 'name') name = [before, length];
    before += length;
  }
  if (!name) return null;
  const tables = zlib.brotliDecompressSync(font.subarray(at, at + font.readUInt32BE(20)));
  const names = tables.subarray(name[0], name[0] + name[1]);
  for (let record = 0; record < names.readUInt16BE(2); record++) {
    const entry = 6 + record * 12;
    if (names.readUInt16BE(entry) !== 3 || names.readUInt16BE(entry + 6) !== 1) continue;
    const start = names.readUInt16BE(4) + names.readUInt16BE(entry + 10);
    return names.subarray(start, start + names.readUInt16BE(entry + 8)).swap16().toString('utf16le');
  }
  return null;
}

/** What the reader's toolbar and menu draw: `set:id` and the name of the file. */
const ICONS = {
  'pdf:menu': 'Menu',
  'pdf:remove': 'Remove',
  'pdf:add': 'Add',
  'pdf:fit-page-height': 'FitPageHeight',
  'pdf:fit-page-width': 'FitPageWidth',
  'pdf:rotate-90-degrees-ccw': 'RotateCcw',
  'pdf-ink:gesture': 'Gesture',
  'pdf:undo': 'Undo',
  'pdf:redo': 'Redo',
  'cr:download': 'Download',
  'pdf:print': 'Print',
  'pdf:more-vert': 'MoreVert',
  'pdf:check-small': 'CheckSmall',
};

/** The faces of the reader's font, by the family each names itself. */
const FONTS = { Roboto: 'Roboto-400.woff2', 'Roboto Medium': 'Roboto-500.woff2' };
const fonts = path.resolve(out, '..', 'fonts');

const found = new Map();
const faces = new Set();
for (const data of resources(pak)) {
  if (data.subarray(0, 4).toString('latin1') === 'wOF2') {
    const face = FONTS[family(Buffer.from(data))];
    if (face) {
      fs.writeFileSync(path.join(fonts, face), data);
      faces.add(face);
    }
    continue;
  }
  const text = data.toString('latin1');
  if (!text.includes('<cr-iconset')) continue;
  for (const set of text.matchAll(/<cr-iconset\b([^>]*)>([\s\S]*?)<\/cr-iconset>/g)) {
    const name = /name="([^"]+)"/.exec(set[1])?.[1];
    const size = /size="(\d+)"/.exec(set[1])?.[1];
    for (const icon of set[2].matchAll(/<g id="([^"]+)"([^>]*)>([\s\S]*?)<\/g>/g)) {
      const key = `${name}:${icon[1]}`;
      if (!ICONS[key] || found.has(key)) continue;
      const box = /viewBox="([^"]+)"/.exec(icon[2])?.[1] ?? `0 0 ${size} ${size}`;
      const paths = icon[3]
        .replace(/<\/path>/g, '')
        .replace(/<path\b([^>]*?)\/?>/g, '<path$1/>')
        .replace(/\s+/g, ' ')
        .replace(/> </g, '><')
        .trim();
      found.set(key, { box, size, paths });
    }
  }
}
for (const [key, name] of Object.entries(ICONS)) {
  const icon = found.get(key);
  if (!icon) throw new Error(`the reader's icon ${key} is not in ${pak}`);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${icon.box}" width="${icon.size}" height="${icon.size}" fill="currentColor">${icon.paths}</svg>\n`;
  fs.writeFileSync(path.join(out, `PdfReader${name}.svg`), svg);
}
for (const face of Object.values(FONTS)) {
  if (!faces.has(face)) throw new Error(`the reader's font ${face} is not in ${pak}`);
}
console.log(`${found.size} icons written to ${out}, ${faces.size} fonts to ${fonts}`);
