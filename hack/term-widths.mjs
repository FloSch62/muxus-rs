#!/usr/bin/env node
// The width xterm.js gives every character with the Unicode 11 tables Muxus loads.
//
//   node hack/term-widths.mjs [path to the Muxus checkout, default ../muxus]
//
// Writes crates/muxus-term/src/engine/xterm_widths.txt: runs of characters of one width as
// "first last width" (hexadecimal, hexadecimal, decimal), the surrogates left out. The test in
// crates/muxus-term/src/engine/width.rs holds the engine against it.
import { readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const muxus = resolve(process.argv[2] ?? join(here, '..', '..', 'muxus'));
const pnpm = join(muxus, 'node_modules', '.pnpm');
const packageDir = (prefix, name) => {
  const entry = readdirSync(pnpm).find((candidate) => candidate.startsWith(prefix));
  if (!entry) throw new Error(prefix + ' is not installed under ' + pnpm);
  return join(pnpm, entry, 'node_modules', '@xterm', name, 'lib');
};
const { Terminal } = await import(pathToFileURL(join(packageDir('@xterm+xterm@', 'xterm'), 'xterm.mjs')));
const { Unicode11Addon } = await import(
  pathToFileURL(join(packageDir('@xterm+addon-unicode11@', 'addon-unicode11'), 'addon-unicode11.mjs'))
);
const term = new Terminal({ allowProposedApi: true });
term.loadAddon(new Unicode11Addon());
term.unicode.activeVersion = '11';
const service = term._core.unicodeService;

let out = '';
let first = 0;
let width = null;
const surrogate = (code) => code >= 0xd800 && code <= 0xdfff;
for (let code = 0; code <= 0x110000; code++) {
  const now = code === 0x110000 || surrogate(code) ? null : service.wcwidth(code);
  if (now !== width) {
    if (width !== null) out += first.toString(16) + ' ' + (code - 1).toString(16) + ' ' + width + '\n';
    first = code;
    width = now;
  }
}
writeFileSync(join(here, '..', 'crates', 'muxus-term', 'src', 'engine', 'xterm_widths.txt'), out);
