#!/usr/bin/env node
// xterm.js with its image addon in a real browser, as the oracle for the terminal engine.
//
//   node hack/term-oracle-browser.mjs DIR [MUXUS_CHECKOUT, default ../muxus] [--dpr N] [--font-size N]
//        [--line-height N] [--scrollback N] [--only name,name] [--out PREFIX, default browser]
//        [--renderer webgl|dom, default webgl] [--profile-dir DIR, default the system's temporary directory]
//
// hack/term-oracle.mjs runs xterm.js in Node, where there is no renderer and so no cell size and no
// image addon. This runs the same corpus (DIR/engine.txt.corpus: name, cols, rows and steps, tab
// separated; steps separated by ';', each 'w:<hex bytes>' or 'r:<cols>x<rows>') in headless
// Chromium, through the packages the Muxus checkout really runs (node_modules/.pnpm: the patched
// @xterm/xterm, @xterm/addon-image, @xterm/addon-unicode11 and @xterm/addon-webgl, driven by its
// playwright-core) and with the fonts the client bundles. Nothing is fetched from a network: every
// request of the page is answered from those directories.
//
// Each case gets a new Terminal of the corpus's size, opened in a DOM element, with the options of
// client/src/components/terminal/useTerminalDisplay.ts (mount, and the WebGL renderer that
// useLiveTerminalDisplay adds) and the defaults of client/src/state/prefs.ts: 14 px JetBrains Mono
// with the client's fallback stack, line height 1.0, the "Dark (VS Code)" colors, Unicode 11
// widths, ImageAddon({ kittySizeLimit: 64 MiB, storageLimit: 64 }) as a tab in front has it. There
// is no fit addon, and the scrollback is 50 lines as in the Node oracle unless --scrollback says
// otherwise (the app's is 10000). The one answer the client gives outside xterm.js, the empty reply
// to an OSC 52 query (client/src/terminal/osc52-clipboard.ts), is given here too. A write waits for
// its callback, then the loop is yielded once so that the answers leave, and the state is dumped.
// It writes
//
//   DIR/PREFIX.grid     the text, the wrap flags and the cursor, in the format of xterm.grid
//   DIR/PREFIX.replies  what the terminal answered, in the format of xterm.replies
//   DIR/PREFIX.images   what the image addon holds, and where
//
// Every file starts with a header of lines "# key value": dpr, cell (CSS pixels, width and height
// as the renderer has them for an 80x24 terminal), device-cell, char (what xterm.js measured of the
// font), font-size, font-family, line-height, letter-spacing, renderer, scrollback, theme, and the
// versions. What follows the header is the format named above, so
// "grep -v '^#' DIR/browser.grid | diff - DIR/xterm.grid" compares the two oracles.
//
// The browser is the newest Chromium that Playwright installed (~/.cache/ms-playwright, or
// $PLAYWRIGHT_BROWSERS_PATH), or the binary $CHROME names. Its profile is a directory made for the
// run under --profile-dir and removed when the run ends; whatever process of that browser is still
// there then is stopped.
//
// The renderer is WebGL, the app's default (prefs.ts: webglRenderer: true); Chromium draws it with
// SwiftShader where there is no GPU. Where WebGL 2 cannot start, the terminal keeps the DOM
// renderer, as in the app, and the header says "renderer dom (...)". The two differ in the cell
// the image addon works with (ImageRenderer.cellSize reads dimensions.css.cell): WebGL has
// device cell / dpr, the DOM renderer has round(device cell * cols or rows / dpr) / cols or rows,
// which depends on the size of the terminal as soon as the device pixel ratio is not whole.
//
// The format of PREFIX.images, after the header:
//
//   == <case>
//    step <index>
//     view cell=<w>x<h> canvas=<w>x<h> buffer=<normal|alternate>
//     img <letter> id=<n> proto=<sixel|iterm|kitty> buf=<normal|alternate> layer=<top|bottom> z=<n>
//         cols=<n> rows=<n> tiles=<n> marker=<row> orig=<w>x<h> origcell=<w>x<h> actual=<w>x<h>
//         actualcell=<w>x<h> [kitty=<n> current=<0|1>]                          (one line)
//     kimg i=<n> format=<24|32|100> size=<w>x<h> bytes=<n> o=<z|-> shown=<id|->
//     row <y> |<mask>| first=<tile> last=<tile> runs=<x>:<letter><tile>+<count>,...
//     other <y> |<mask>| first=<tile> last=<tile> runs=...
//     warn <text>
//
//   view   The cell and the canvas of the terminal in CSS pixels as the addon reads them when the
//          step is over (cell: what a picture is cut into; canvas: what iTerm2's percentages and
//          its fitting take), and the buffer that is active.
//   img    One line for every picture the addon's storage holds, by ascending id; the letters are
//          A, B, ... in that order (after Z: a to z, then '+'), assigned anew in every step.
//            id          the addon's id of the picture, counted from 1 in every terminal
//            proto       the protocol that placed it
//            buf         the buffer that was active when it was placed
//            layer, z    'bottom' for a kitty picture with z < 0, else 'top'; z is kitty's z, else 0
//            cols, rows  the tiles of one row of the picture and the rows of tiles it was given;
//                        cells right of the last column were never written, so the mask can be
//                        narrower than cols
//            tiles       the cells that carry a tile of it, as the addon counts them (the count is
//                        not lowered when text or an erase takes a tile away)
//            marker      the buffer row of the marker the addon set where the cursor was after
//                        placing: the last row of the picture, or the row the cursor stayed in
//                        for a sixel under DECSET 80. The picture is dropped when that row is.
//            orig        the bitmap as stored, in pixels; origcell the cell size it was stored for
//            actual      the bitmap rescaled for the cell size it was last drawn with (actualcell);
//                        the same as orig until the cell size changes
//            kitty       the kitty image id; current=1 if a=d,d=i of that id would remove this
//                        placement, 0 if a later placement of the id has taken its place
//   kimg   One line for every image kitty transmitted and the addon still keeps the data of,
//          by ascending id: format, the size given with s and v (0x0 for PNG), the bytes kept,
//          the compression, and the id of the picture that shows it now, or '-'.
//   row    One line for every row of the active buffer, by its index in PREFIX.grid (the
//          scrollback counts), in which at least one cell carries a tile. The mask has one
//          character for each cell: '.' no tile, the letter of the picture, '?' a tile of a picture
//          the storage holds no longer (the row of its marker was trimmed, deleted or erased, or
//          it was evicted for room: the addon draws its placeholder there), '~' a tile of a kitty
//          placement that was deleted (nothing is drawn).
//          first and last are the tile ids of the first and the last cell that is not '.'; a tile
//          id is row * cols + column within its picture. runs lists every stretch of cells of one
//          picture with consecutive tile ids, which is what the addon draws in one go: the column
//          it starts in, the letter, its first tile id, the number of cells.
//   other  The same for the rows of the buffer that is not active (the normal buffer while the
//          alternate one is shown).
//   warn   What the addon wrote to the console in this step (a picture it refused, say). After
//          the last step of a case, 'warn uncaught: ...' for every error the page did not catch
//          while the case ran.
//
// An engine that keeps placements can print the same from each placement's picture, its first
// buffer row and column, its columns and rows, and the cells it still covers.
//
// This is a test oracle and reads private fields. Of the terminal: _core.buffers.normal and .alt
// with lines.get(y).getExtended(x).payload (the tile of a cell: placement.id and tileId),
// _core._renderService.dimensions and _core._charSizeService. Of the image addon: _storage (the
// ImageStorage) with _images (id to the spec: placement, cols, orig, origCellSize, actual,
// actualCellSize, marker, tileCount, bufferType, layer, zIndex) and addImage, which is wrapped to
// note the protocol and the rows of each picture (rows is not stored; it is
// opts.rows ?? ceil(height / cell height), as ImageStorage.addImage computes it); _renderer with
// cellSize and dimensions; _handlers.get('sixel')._dec (the decoder loads in the background, and a
// sixel that arrives before it is dropped, so each case waits for it); and
// _handlers.get('kitty')._kittyStorage with _images, _kittyIdToStorageId, _storageIdToKittyId
// and addImage.
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, extname, join, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const USAGE =
  'usage: node hack/term-oracle-browser.mjs DIR [MUXUS_CHECKOUT] [--dpr N] [--font-size N] [--line-height N]\n' +
  '       [--scrollback N] [--only name,name] [--out PREFIX] [--renderer webgl|dom] [--profile-dir DIR]';

const fail = (message, code = 1) => {
  console.error('term-oracle-browser: ' + message);
  process.exit(code);
};

// The defaults of client/src/state/prefs.ts (monoFontSize, lineHeight, webglRenderer), and the
// scrollback of the Node oracle.
const options = { dpr: 1, fontSize: 14, lineHeight: 1.0, scrollback: 50, only: undefined, out: 'browser', renderer: 'webgl', profileDir: tmpdir() };
const positional = [];
{
  const positive = (value, flag, zeroToo = false) => {
    const number = Number(value);
    if (value === '' || !Number.isFinite(number) || number < 0 || (number === 0 && !zeroToo)) fail(flag + ' takes a positive number\n' + USAGE, 2);
    return number;
  };
  const flags = {
    '--dpr': (value) => (options.dpr = positive(value, '--dpr')),
    '--font-size': (value) => (options.fontSize = positive(value, '--font-size')),
    '--line-height': (value) => (options.lineHeight = positive(value, '--line-height')),
    '--scrollback': (value) => (options.scrollback = Math.floor(positive(value, '--scrollback', true))),
    '--only': (value) => (options.only = new Set(value.split(',').filter(Boolean))),
    '--out': (value) => (options.out = value),
    '--renderer': (value) => {
      if (value !== 'webgl' && value !== 'dom') fail('--renderer takes webgl or dom\n' + USAGE, 2);
      options.renderer = value;
    },
    '--profile-dir': (value) => (options.profileDir = resolve(value)),
  };
  const args = process.argv.slice(2);
  for (let at = 0; at < args.length; at++) {
    if (!args[at].startsWith('--')) {
      positional.push(args[at]);
      continue;
    }
    const equals = args[at].indexOf('=');
    const flag = equals === -1 ? args[at] : args[at].slice(0, equals);
    if (!flags[flag]) fail('unknown option ' + flag + '\n' + USAGE, 2);
    if (equals !== -1) flags[flag](args[at].slice(equals + 1));
    else if (at + 1 >= args.length) fail(flag + ' takes a value\n' + USAGE, 2);
    else flags[flag](args[++at]);
  }
}
if (positional.length < 1 || positional.length > 2) fail(USAGE, 2);
if (!options.out || /[\\/]/.test(options.out)) fail('--out takes the first part of a file name, not a path', 2);

const dir = resolve(positional[0]);
const here = dirname(fileURLToPath(import.meta.url));
const muxus = resolve(positional[1] ?? join(here, '..', '..', 'muxus'));
const pnpm = join(muxus, 'node_modules', '.pnpm');
if (!existsSync(pnpm)) fail(pnpm + ' is missing: is ' + muxus + ' the Muxus checkout, and installed?');
const installed = readdirSync(pnpm);
const packageDir = (prefix, ...path) => {
  const entry = installed.find((candidate) => candidate.startsWith(prefix));
  if (!entry) fail(prefix.replace(/@$/, '').replace('+', '/') + ' is not installed under ' + pnpm);
  const found = join(pnpm, entry, 'node_modules', ...path);
  if (!existsSync(found)) fail(found + ' is missing');
  return found;
};
const versionOf = (packageRoot) => JSON.parse(readFileSync(join(packageRoot, 'package.json'), 'utf8')).version;

// What the page may load, by the first part of the path. The client imports the same files: the
// ESM builds of the packages, the fontsource faces (main.tsx) and its own box drawing face.
const roots = {
  xterm: packageDir('@xterm+xterm@', '@xterm', 'xterm'),
  'addon-image': packageDir('@xterm+addon-image@', '@xterm', 'addon-image'),
  'addon-unicode11': packageDir('@xterm+addon-unicode11@', '@xterm', 'addon-unicode11'),
  'addon-webgl': packageDir('@xterm+addon-webgl@', '@xterm', 'addon-webgl'),
  'jetbrains-mono': packageDir('@fontsource+jetbrains-mono@', '@fontsource', 'jetbrains-mono'),
  'pure-nerd-font': packageDir('@azurity+pure-nerd-font@', '@azurity', 'pure-nerd-font'),
  'client-fonts': join(muxus, 'client', 'src', 'fonts'),
};
const needed = [
  ['xterm', 'lib/xterm.mjs'],
  ['xterm', 'css/xterm.css'],
  ['addon-image', 'lib/addon-image.mjs'],
  ['addon-unicode11', 'lib/addon-unicode11.mjs'],
  ['addon-webgl', 'lib/addon-webgl.mjs'],
  ['jetbrains-mono', '400.css'],
  ['jetbrains-mono', '500.css'],
  ['pure-nerd-font', 'pure-nerd-font.css'],
  ['client-fonts', 'box-drawing.css'],
];
for (const [root, path] of needed) {
  if (!existsSync(join(roots[root], path))) fail(join(roots[root], path) + ' is missing');
}
const playwright = packageDir('playwright-core@', 'playwright-core');

// The newest Chromium that Playwright installed, the full browser before the headless shell of the
// same revision, or the one $CHROME names.
const findChromium = () => {
  if (process.env.CHROME) {
    if (!existsSync(process.env.CHROME)) fail('$CHROME names ' + process.env.CHROME + ', which does not exist');
    return process.env.CHROME;
  }
  const cache = process.env.PLAYWRIGHT_BROWSERS_PATH || join(homedir(), '.cache', 'ms-playwright');
  const layouts = [
    [/^chromium-(\d+)$/, ['chrome-linux64/chrome', 'chrome-linux/chrome', 'chrome-mac/Chromium.app/Contents/MacOS/Chromium']],
    [/^chromium_headless_shell-(\d+)$/, ['chrome-headless-shell-linux64/chrome-headless-shell', 'chrome-linux/headless_shell']],
  ];
  const found = [];
  for (const entry of existsSync(cache) ? readdirSync(cache) : []) {
    layouts.forEach(([pattern, paths], rank) => {
      const revision = pattern.exec(entry)?.[1];
      const binary = revision && paths.map((path) => join(cache, entry, path)).find((path) => existsSync(path));
      if (binary) found.push({ revision: Number(revision), rank, binary });
    });
  }
  found.sort((a, b) => b.revision - a.revision || a.rank - b.rank);
  if (!found.length) fail('no Chromium under ' + cache + ' (looked in chromium-* and chromium_headless_shell-*); set $CHROME to a Chromium binary');
  return found[0].binary;
};
const executablePath = findChromium();

const corpusPath = join(dir, 'engine.txt.corpus');
if (!existsSync(corpusPath)) fail(corpusPath + ' is missing');
let cases = readFileSync(corpusPath, 'utf8')
  .split('\n')
  .filter(Boolean)
  .map((line) => {
    const [name, cols, rows, steps] = line.split('\t');
    return { name, cols: Number(cols), rows: Number(rows), steps: steps ? steps.split(';') : [] };
  });
if (options.only) {
  const known = new Set(cases.map((one) => one.name));
  const unknown = [...options.only].filter((name) => !known.has(name));
  if (unknown.length) fail('not in the corpus: ' + unknown.join(' '));
  cases = cases.filter((one) => options.only.has(one.name));
}

// The colors of the scheme a dark window starts with (client/src/terminal/palette.ts, vscodeDark:
// DEFAULT_SCHEME, and the terminalScheme of the first dark theme in client/src/appearance.ts). The
// colors are what OSC 4, 10, 11 and 12 answer and what a sixel fills its background with.
const theme = (() => {
  const copy = {
    background: '#181818',
    foreground: '#cccccc',
    cursor: '#cccccc',
    cursorAccent: '#181818',
    selectionBackground: '#264f78',
    black: '#000000',
    red: '#cd3131',
    green: '#0dbc79',
    yellow: '#e5e510',
    blue: '#2472c8',
    magenta: '#bc3fbc',
    cyan: '#11a8cd',
    white: '#e5e5e5',
    brightBlack: '#666666',
    brightRed: '#f14c4c',
    brightGreen: '#23d18b',
    brightYellow: '#f5f543',
    brightBlue: '#3b8eea',
    brightMagenta: '#d670d6',
    brightCyan: '#29b8db',
    brightWhite: '#e5e5e5',
  };
  try {
    const source = readFileSync(join(muxus, 'client', 'src', 'terminal', 'palette.ts'), 'utf8');
    const body = /const vscodeDark: ITheme = \{([^}]*)\}/.exec(source)?.[1];
    const colors = Object.fromEntries([...(body ?? '').matchAll(/(\w+):\s*'([^']+)'/g)].map((match) => [match[1], match[2]]));
    return colors.background && colors.foreground ? colors : copy;
  } catch {
    return copy;
  }
})();

// client/src/state/prefs.ts: terminalFontStack('JetBrains Mono') is MONO_FONT_FALLBACK.
const fontFamily = '"JetBrains Mono", "Muxus Box Drawing", "Pure Nerd Font", "Noto Sans Mono", "DejaVu Sans Mono", "Liberation Mono", monospace';

const settings = {
  fontSize: options.fontSize,
  fontFamily,
  lineHeight: options.lineHeight,
  scrollback: options.scrollback,
  theme,
  webgl: options.renderer === 'webgl',
  stepTimeoutMs: 30_000,
};

// Runs in the page. Defines window.oracle: fonts(), probe() and run(case).
const installOracle = (settings) => {
  const { Terminal, ImageAddon, Unicode11Addon, WebglAddon } = window.oraclePackages;
  const stage = document.getElementById('stage');
  const LETTERS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz';
  const turn = () => new Promise((done) => setTimeout(done, 0));
  const hex = (text) => Array.from(new TextEncoder().encode(text), (byte) => byte.toString(16).padStart(2, '0')).join('');
  const size = (one) => (one ? one.width + 'x' + one.height : '-');

  // What the addon says on the console while a step runs.
  const warnings = [];
  for (const level of ['warn', 'error']) {
    const original = console[level].bind(console);
    console[level] = (...args) => {
      warnings.push(args.map((arg) => (arg instanceof Error ? arg.message : String(arg))).join(' ').replace(/\s+/g, ' '));
      original(...args);
    };
  }

  // client/src/components/terminal/terminal-fonts.ts: the faces are loaded before the cell is
  // measured, so the terminals here measure the bundled font from the start.
  const fonts = async () => {
    const stack = settings.fontFamily;
    const sample = '[15:58:10] root@rocker1:~';
    const loaded = await Promise.all([
      document.fonts.load(settings.fontSize + 'px ' + stack, sample),
      document.fonts.load('bold ' + settings.fontSize + 'px ' + stack, sample),
      document.fonts.load(settings.fontSize + 'px "Muxus Box Drawing"', '\u{2500}\u{2588}'),
      document.fonts.load(settings.fontSize + 'px "Pure Nerd Font"', '\u{e0b0}\u{f015}\u{f31b}\u{276f}'),
    ]);
    return {
      text: loaded[0].map((face) => face.family.replaceAll('"', '') + ' ' + face.weight),
      bold: loaded[1].map((face) => face.family.replaceAll('"', '') + ' ' + face.weight),
      box: loaded[2].length,
      symbols: loaded[3].length,
    };
  };

  const open = async (cols, rows) => {
    const element = document.createElement('div');
    stage.replaceChildren(element);
    // useTerminalDisplay.ts, mount(): the options, then the addons in its order (the fit, find and
    // serialize addons do not reach the buffer and are left out), then open.
    const term = new Terminal({
      cols,
      rows,
      fontSize: settings.fontSize,
      fontFamily: settings.fontFamily,
      lineHeight: settings.lineHeight,
      cursorBlink: true,
      cursorStyle: 'block',
      scrollback: settings.scrollback,
      scrollOnEraseInDisplay: true,
      allowProposedApi: true,
      allowTransparency: true,
      theme: settings.theme,
      minimumContrastRatio: 4.5,
      scrollbar: { width: 14 },
      windowOptions: { getWinSizePixels: true, getCellSizePixels: true, getWinSizeChars: true },
      vtExtensions: { kittyKeyboard: true },
    });
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = '11';
    const image = new ImageAddon({ kittySizeLimit: 64 * 1024 * 1024, storageLimit: 64 });
    term.loadAddon(image);
    term.open(element);
    // useLiveTerminalDisplay: the WebGL renderer takes over after the mount; where it cannot start
    // the DOM renderer stays.
    const state = { term, image, element, renderer: 'dom', webglError: undefined, contextLost: false, placed: new Map(), answered: '' };
    term.onData((data) => {
      state.answered += data;
    });
    // client/src/terminal/osc52-clipboard.ts (attached to every session by terminal-input.ts): a
    // query of the clipboard is answered with nothing in it, where the other answers go.
    term.parser.registerOscHandler(52, (data) => {
      const separator = data.indexOf(';');
      if (separator === -1 || data.slice(separator + 1) !== '?') return false;
      state.answered += '\x1b]52;' + data.slice(0, separator) + ';\x07';
      return true;
    });
    if (settings.webgl) {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => {
        state.contextLost = true;
      });
      try {
        term.loadAddon(webgl);
        state.renderer = 'webgl';
      } catch (error) {
        webgl.dispose();
        state.webglError = String(error?.message ?? error);
      }
    }
    // The sixel decoder is compiled in the background; until it is there a sixel is dropped.
    const sixel = image._handlers.get('sixel');
    for (let waited = 0; sixel && !sixel._dec; waited += 5) {
      if (waited > 10_000) throw new Error('the sixel decoder of the image addon did not start');
      await new Promise((done) => setTimeout(done, 5));
    }
    // Note the protocol and the rows of every picture as it is stored.
    const storage = image._storage;
    const kitty = image._handlers.get('kitty')?._kittyStorage;
    let kittyId;
    if (kitty) {
      const kittyAdd = kitty.addImage.bind(kitty);
      kitty.addImage = (id, ...rest) => {
        kittyId = id;
        try {
          return kittyAdd(id, ...rest);
        } finally {
          kittyId = undefined;
        }
      };
    }
    const add = storage.addImage.bind(storage);
    storage.addImage = (bitmap, opts) => {
      let cell = image._renderer.cellSize;
      if (cell.width === -1 || cell.height === -1) cell = { width: 7, height: 14 };
      const noted = {
        proto: kittyId !== undefined ? 'kitty' : opts.cursorPos === 'vt340' ? 'sixel' : 'iterm',
        rows: opts.rows ?? Math.ceil(bitmap.height / cell.height),
        kitty: kittyId,
      };
      const id = add(bitmap, opts);
      state.placed.set(id, noted);
      return id;
    };
    return state;
  };

  const close = (state) => {
    state.term.dispose();
    state.element.remove();
  };

  const view = (state) => {
    const dimensions = state.term._core._renderService.dimensions;
    return { cell: state.image._renderer.cellSize, canvas: dimensions.css.canvas, device: dimensions.device.cell };
  };

  const tile = (line, x) => {
    const payload = line.getExtended(x)?.payload;
    return payload && payload.placement && typeof payload.tileId === 'number' ? payload : undefined;
  };

  // The rows of one buffer that carry tiles.
  const rowsOf = (buffer, cols, letters, keyword) => {
    let out = '';
    for (let y = 0; y < buffer.lines.length; y++) {
      const line = buffer.lines.get(y);
      if (!line) continue;
      let mask = '';
      let first;
      let last;
      const runs = [];
      let run;
      for (let x = 0; x < cols; x++) {
        const found = x < line.length ? tile(line, x) : undefined;
        if (!found) {
          mask += '.';
          run = undefined;
          continue;
        }
        const id = found.placement.id;
        const letter = id === -1 ? '~' : (letters.get(id) ?? '?');
        mask += letter;
        first ??= found.tileId;
        last = found.tileId;
        if (run && run.id === id && found.tileId === run.tile + run.count) run.count++;
        else runs.push((run = { x, id, letter, tile: found.tileId, count: 1 }));
      }
      if (first === undefined) continue;
      out += '  ' + keyword + ' ' + y + ' |' + mask + '| first=' + first + ' last=' + last + ' runs=';
      out += runs.map((one) => one.x + ':' + one.letter + one.tile + '+' + one.count).join(',') + '\n';
    }
    return out;
  };

  const imagesOf = (state) => {
    const { term, image } = state;
    const seen = view(state);
    const buffers = term._core.buffers;
    const shown = buffers.active;
    const hidden = shown === buffers.alt ? buffers.normal : buffers.alt;
    let out = '  view cell=' + size(seen.cell) + ' canvas=' + size(seen.canvas) + ' buffer=' + (shown === buffers.alt ? 'alternate' : 'normal') + '\n';
    const specs = image._storage._images;
    const ids = [...specs.keys()].sort((a, b) => a - b);
    const letters = new Map(ids.map((id, at) => [id, LETTERS[at] ?? '+']));
    const kitty = image._handlers.get('kitty')?._kittyStorage;
    for (const id of ids) {
      const spec = specs.get(id);
      const noted = state.placed.get(id) ?? {};
      out += '  img ' + letters.get(id) + ' id=' + id + ' proto=' + (noted.proto ?? '?') + ' buf=' + spec.bufferType;
      out += ' layer=' + spec.layer + ' z=' + spec.zIndex + ' cols=' + spec.cols + ' rows=' + (noted.rows ?? '?');
      out += ' tiles=' + spec.tileCount + ' marker=' + (spec.marker && !spec.marker.isDisposed ? spec.marker.line : -1);
      out += ' orig=' + size(spec.orig) + ' origcell=' + size(spec.origCellSize);
      out += ' actual=' + size(spec.actual) + ' actualcell=' + size(spec.actualCellSize);
      const kittyId = kitty?._storageIdToKittyId.get(id) ?? noted.kitty;
      if (kittyId !== undefined) out += ' kitty=' + kittyId + ' current=' + (kitty?._kittyIdToStorageId.get(kittyId) === id ? 1 : 0);
      out += '\n';
    }
    if (kitty) {
      for (const [id, data] of [...kitty._images].sort((a, b) => a[0] - b[0])) {
        out += '  kimg i=' + id + ' format=' + data.format + ' size=' + data.width + 'x' + data.height + ' bytes=' + data.data.size;
        out += ' o=' + (data.compression || '-') + ' shown=' + (kitty._kittyIdToStorageId.get(id) ?? '-') + '\n';
      }
    }
    out += rowsOf(shown, term.cols, letters, 'row');
    out += rowsOf(hidden, term.cols, letters, 'other');
    for (const warning of warnings) out += '  warn ' + warning + '\n';
    return out;
  };

  // The text as hack/term-oracle.mjs prints it.
  const gridOf = (term) => {
    const buffer = term.buffer.active;
    // A pending wrap is the column past the last one in xterm.js and the last one in the engine.
    let out = '  cur ' + (buffer.baseY + buffer.cursorY) + ' ' + buffer.cursorX + '\n';
    for (let y = 0; y < buffer.length; y++) {
      const row = buffer.getLine(y);
      let text = '';
      for (let x = 0; x < term.cols; x++) {
        const cell = row.getCell(x);
        const chars = cell ? cell.getChars() : '';
        if (cell && cell.getWidth() === 0) text += '<' + chars;
        else if (chars === '') text += '.';
        else text += chars.replaceAll(' ', '_');
      }
      out += '  ' + (row.isWrapped ? 'w' : ' ') + '|' + text + '|\n';
    }
    return out;
  };

  const probe = async () => {
    const state = await open(80, 24);
    const seen = view(state);
    const charSize = state.term._core._charSizeService;
    const result = {
      dpr: window.devicePixelRatio,
      cell: seen.cell,
      canvas: { width: seen.canvas.width, height: seen.canvas.height },
      device: { width: seen.device.width, height: seen.device.height },
      char: { width: charSize.width, height: charSize.height },
      renderer: state.renderer,
      webglError: state.webglError,
      letterSpacing: state.term.options.letterSpacing,
      userAgent: navigator.userAgent,
    };
    close(state);
    return result;
  };

  const run = async ({ name, cols, rows, steps }) => {
    const state = await open(cols, rows);
    const { term } = state;
    let grid = '== ' + name + '\n';
    let images = '== ' + name + '\n';
    let replies = '';
    let pictures = 0;
    try {
      for (let index = 0; index < steps.length; index++) {
        const step = steps[index];
        warnings.length = 0;
        if (step.startsWith('w:')) {
          const bytes = Uint8Array.from(step.slice(2).match(/../g) ?? [], (pair) => parseInt(pair, 16));
          let timer;
          await Promise.race([
            new Promise((done) => term.write(bytes, done)),
            new Promise((_, reject) => {
              timer = setTimeout(() => reject(new Error(name + ' step ' + index + ': the write did not finish')), settings.stepTimeoutMs);
            }),
          ]);
          clearTimeout(timer);
        } else {
          const [newCols, newRows] = step.slice(2).split('x').map(Number);
          term.resize(newCols, newRows);
        }
        // Answers leave on a later turn of the loop.
        await turn();
        if (state.answered) {
          replies += name + '\t' + index + '\t' + hex(state.answered) + '\n';
          state.answered = '';
        }
        grid += ' step ' + index + '\n' + gridOf(term);
        images += ' step ' + index + '\n' + imagesOf(state);
        pictures = Math.max(pictures, state.image._storage._images.size);
      }
    } finally {
      close(state);
    }
    return { grid, replies, images, pictures, renderer: state.renderer, contextLost: state.contextLost };
  };

  window.oracle = { fonts, probe, run };
};

const page = [
  '<!doctype html>',
  '<html><head><meta charset="utf-8">',
  // client/src/components/TerminalViewImpl.tsx and client/src/main.tsx import these.
  '<link rel="stylesheet" href="/xterm/css/xterm.css">',
  '<link rel="stylesheet" href="/pure-nerd-font/pure-nerd-font.css">',
  '<link rel="stylesheet" href="/jetbrains-mono/400.css">',
  '<link rel="stylesheet" href="/jetbrains-mono/500.css">',
  '<link rel="stylesheet" href="/client-fonts/box-drawing.css">',
  '<style>html, body { margin: 0; background: ' + theme.background + '; } #stage { position: absolute; left: 0; top: 0; }</style>',
  '</head><body><div id="stage"></div>',
  '<script type="module">',
  "import { Terminal } from '/xterm/lib/xterm.mjs';",
  "import { ImageAddon } from '/addon-image/lib/addon-image.mjs';",
  "import { Unicode11Addon } from '/addon-unicode11/lib/addon-unicode11.mjs';",
  "import { WebglAddon } from '/addon-webgl/lib/addon-webgl.mjs';",
  'window.oraclePackages = { Terminal, ImageAddon, Unicode11Addon, WebglAddon };',
  '</script>',
  '</body></html>',
].join('\n');
const contentTypes = {
  '.mjs': 'text/javascript',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.woff2': 'font/woff2',
  '.woff': 'font/woff',
  '.ttf': 'font/ttf',
};

let chromium;
try {
  ({ chromium } = await import(pathToFileURL(join(playwright, 'index.mjs')).href));
} catch (error) {
  fail('playwright-core does not load from ' + playwright + ': ' + error.message);
}

// A profile of its own, made for this run under --profile-dir and removed with it, so that the
// browser of this run is told from any other by its command line and nothing is kept in the home
// directory.
if (!existsSync(options.profileDir)) fail('--profile-dir names ' + options.profileDir + ', which does not exist', 2);
const profile = mkdtempSync(join(options.profileDir, 'term-oracle-browser-'));
let context;
let cleaned = false;
const cleanUp = async () => {
  if (cleaned) return;
  cleaned = true;
  await context?.close().catch(() => undefined);
  // Whatever of this browser is still running: the processes whose command line names the profile.
  if (process.platform === 'linux') {
    for (const entry of readdirSync('/proc')) {
      if (!/^\d+$/.test(entry) || Number(entry) === process.pid) continue;
      let commandLine;
      try {
        commandLine = readFileSync(join('/proc', entry, 'cmdline'), 'utf8');
      } catch {
        continue;
      }
      if (!commandLine.split('\0').includes('--user-data-dir=' + profile)) continue;
      try {
        process.kill(Number(entry), 'SIGKILL');
        console.error('term-oracle-browser: stopped a Chromium process that was left over, pid ' + entry);
      } catch {
        // It ended by itself.
      }
    }
  }
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
};
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    cleanUp().finally(() => process.exit(130));
  });
}

let failure;
try {
  try {
    context = await chromium.launchPersistentContext(profile, {
      executablePath,
      headless: true,
      deviceScaleFactor: options.dpr,
      viewport: { width: 1600, height: 1000 },
    });
  } catch (error) {
    throw new Error('Chromium does not start (' + executablePath + '): ' + String(error.message).split('\n')[0]);
  }
  await context.route('**/*', async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === '/') return route.fulfill({ contentType: 'text/html', body: page });
    const [, root, ...rest] = pathname.split('/');
    const base = roots[root];
    const file = base && resolve(base, decodeURIComponent(rest.join('/')));
    if (!file || !file.startsWith(base + sep) || !existsSync(file)) return route.fulfill({ status: 404, body: 'not here' });
    return route.fulfill({ contentType: contentTypes[extname(file)] ?? 'application/octet-stream', body: readFileSync(file) });
  });
  const tab = context.pages()[0] ?? (await context.newPage());
  const pageErrors = [];
  tab.on('pageerror', (error) => pageErrors.push(String(error.message ?? error)));
  // No server listens there: the route above answers. A name under localhost is a secure context.
  await tab.goto('http://term-oracle.localhost/');
  await tab.waitForFunction(() => !!window.oraclePackages, undefined, { timeout: 30_000 }).catch(() => {
    throw new Error('xterm.js and its addons do not load in the page: ' + (pageErrors.join('; ') || 'no error was reported'));
  });
  await tab.evaluate(installOracle, settings);

  const faces = await tab.evaluate(() => window.oracle.fonts());
  if (!faces.text.some((face) => face.startsWith('JetBrains Mono'))) {
    throw new Error('the page did not load JetBrains Mono from ' + roots['jetbrains-mono']);
  }
  if (!faces.box || !faces.symbols) throw new Error('the page did not load the box drawing or the symbol font of the client');
  const measured = await tab.evaluate(() => window.oracle.probe());

  const header =
    [
      'oracle xterm.js in Chromium, hack/term-oracle-browser.mjs',
      'dpr ' + measured.dpr,
      'cell ' + measured.cell.width + ' ' + measured.cell.height,
      'device-cell ' + measured.device.width + ' ' + measured.device.height,
      'char ' + measured.char.width + ' ' + measured.char.height,
      'font-size ' + options.fontSize,
      'font-family ' + fontFamily,
      'line-height ' + options.lineHeight,
      'letter-spacing ' + measured.letterSpacing,
      'renderer ' + measured.renderer + (measured.webglError ? ' (WebGL did not start: ' + measured.webglError + ')' : ''),
      'scrollback ' + options.scrollback,
      'theme background ' + theme.background + ' foreground ' + theme.foreground,
      'xterm ' + versionOf(roots.xterm) + ' addon-image ' + versionOf(roots['addon-image']) + ' addon-webgl ' + versionOf(roots['addon-webgl']),
      'chromium ' + (/Chrome\/([\d.]+)/.exec(measured.userAgent)?.[1] ?? '?'),
    ]
      .map((line) => '# ' + line)
      .join('\n') + '\n';

  let grid = header;
  let replies = header;
  let images = header;
  const withPictures = [];
  const changed = [];
  for (const one of cases) {
    const result = await tab.evaluate((given) => window.oracle.run(given), one);
    grid += result.grid;
    replies += result.replies;
    images += result.images;
    // What the page did not catch while the case ran, a rejected promise of the addon's say:
    // the app would log it and go on, so it is noted with the case and the run goes on.
    for (const error of pageErrors.splice(0)) images += '  warn uncaught: ' + error.replace(/\s+/g, ' ') + '\n';
    if (result.pictures) withPictures.push(one.name);
    if (result.contextLost || result.renderer !== measured.renderer) changed.push(one.name);
  }
  if (changed.length) throw new Error('the renderer changed while these cases ran, so their cell is not the one of the header: ' + changed.join(' '));
  writeFileSync(join(dir, options.out + '.grid'), grid);
  writeFileSync(join(dir, options.out + '.replies'), replies);
  writeFileSync(join(dir, options.out + '.images'), images);
  console.log(
    cases.length + ' cases through xterm.js in Chromium: dpr ' + measured.dpr + ', cell ' + measured.cell.width + ' x ' + measured.cell.height +
      ' CSS px, ' + measured.renderer + ' renderer' + (measured.webglError ? ' (WebGL did not start: ' + measured.webglError + ')' : ''),
  );
  console.log('pictures in ' + withPictures.length + ' cases: ' + withPictures.join(' '));
  console.log('written: ' + ['grid', 'replies', 'images'].map((kind) => join(dir, options.out + '.' + kind)).join(' '));
} catch (error) {
  failure = error;
} finally {
  await cleanUp();
}
if (failure) fail(String(failure.message ?? failure).split('\n')[0]);
