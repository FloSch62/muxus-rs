#!/usr/bin/env node
// xterm.js as the oracle for the terminal engine.
//
//   MUXUS_TERM_STATES=DIR/engine.txt cargo test -p muxus-term --test it engine_states:: -- --ignored
//   node hack/term-oracle.mjs DIR [path to the Muxus checkout, default ../muxus]
//
// Feeds the streams of DIR/engine.txt.corpus to xterm.js as Muxus sets it up (the build in the
// Muxus checkout's node_modules; Unicode 11 widths, ED 2 scrolling into the scrollback), writes
// the text grids to DIR/xterm.grid and names the cases whose grid, wrap flags or cursor differ
// from the engine's (DIR/engine.txt.grid). Images are the image addon's, which needs a browser:
// for the image cases only the text and the cursor are compared. It also writes what xterm.js
// answered to DIR/xterm.replies and lists the answers that differ from the engine's
// (DIR/engine.txt.replies).
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const dir = process.argv[2];
if (!dir) {
  console.error('usage: node hack/term-oracle.mjs DIR [MUXUS_CHECKOUT]');
  process.exit(2);
}
const here = dirname(fileURLToPath(import.meta.url));
const muxus = resolve(process.argv[3] ?? join(here, '..', '..', 'muxus'));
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

let out = '';
// What xterm.js answered in each step, as the engine's file has it: case, step, the bytes in hex.
let replies = '';
for (const line of readFileSync(join(dir, 'engine.txt.corpus'), 'utf8').split('\n')) {
  if (!line) continue;
  const [name, cols, rows, steps] = line.split('\t');
  // The options of client/src/components/terminal/useTerminalDisplay.ts that reach the buffer.
  const term = new Terminal({
    cols: Number(cols),
    rows: Number(rows),
    scrollback: Number(process.env.MUXUS_TERM_SCROLLBACK ?? 50),
    scrollOnEraseInDisplay: true,
    allowProposedApi: true,
    vtExtensions: { kittyKeyboard: true },
    windowOptions: { getWinSizePixels: true, getCellSizePixels: true, getWinSizeChars: true },
  });
  term.loadAddon(new Unicode11Addon());
  term.unicode.activeVersion = '11';
  let answered = '';
  term.onData((data) => {
    answered += data;
  });
  out += '== ' + name + '\n';
  let index = 0;
  for (const step of steps.split(';')) {
    if (step.startsWith('w:')) {
      const bytes = Uint8Array.from(step.slice(2).match(/../g).map((hex) => parseInt(hex, 16)));
      await new Promise((done) => term.write(bytes, done));
    } else {
      const [newCols, newRows] = step.slice(2).split('x').map(Number);
      term.resize(newCols, newRows);
    }
    // Answers leave on a later turn of the loop.
    await new Promise((done) => setTimeout(done, 0));
    if (answered) {
      replies += name + '\t' + index + '\t' + Buffer.from(answered, 'utf8').toString('hex') + '\n';
      answered = '';
    }
    const buffer = term.buffer.active;
    out += ' step ' + index++ + '\n';
    // A pending wrap is the column past the last one in xterm.js and the last one in the engine.
    out += '  cur ' + (buffer.baseY + buffer.cursorY) + ' ' + Math.min(buffer.cursorX, term.cols - 1) + '\n';
    for (let y = 0; y < buffer.length; y++) {
      const row = buffer.getLine(y);
      let text = '';
      for (let x = 0; x < term.cols; x++) {
        const cell = row.getCell(x);
        const chars = cell ? cell.getChars() : '';
        if (cell && cell.getWidth() === 0) text += '<';
        else if (chars === '') text += '.';
        else text += chars.replaceAll(' ', '_');
      }
      out += '  ' + (row.isWrapped ? 'w' : ' ') + '|' + text + '|\n';
    }
  }
  term.dispose();
}
writeFileSync(join(dir, 'xterm.grid'), out);
writeFileSync(join(dir, 'xterm.replies'), replies);

const cases = (text) => {
  const found = new Map();
  let name;
  for (const line of text.split('\n')) {
    if (line.startsWith('== ')) found.set((name = line.slice(3)), '');
    else if (name !== undefined) found.set(name, found.get(name) + line + '\n');
  }
  return found;
};
const engine = cases(readFileSync(join(dir, 'engine.txt.grid'), 'utf8'));
const differing = [...cases(out)].filter(([name, grid]) => engine.get(name) !== grid).map(([name]) => name);
console.log(engine.size - differing.length + ' of ' + engine.size + ' cases read as in xterm.js');
console.log('differing: ' + differing.join(' '));

// The answers, sequence by sequence. This xterm.js has no renderer, no theme and no image addon, so
// it has no answer where the app's has one: the sizes in pixels (CSI 14 t, CSI 16 t), the colors
// (OSC 4, 10, 11, 12), OSC 52, the color stack (CSI # R), the kitty graphics replies, and DA1,
// which the image addon answers in the app (CSI ? 62 ; 4 ; 9 ; 22 c).
const sequences = (hex) => Buffer.from(hex, 'hex').toString('utf8').split(/(?=\x1b[\[P\]_])/).filter(Boolean);
const answers = (text) => {
  const found = new Map();
  for (const line of text.split('\n')) {
    if (!line) continue;
    const [name, step, hex] = line.split('\t');
    found.set(name + ' step ' + step, sequences(hex));
  }
  return found;
};
let engineReplies;
try {
  engineReplies = answers(readFileSync(join(dir, 'engine.txt.replies'), 'utf8'));
} catch {
  engineReplies = undefined;
}
if (engineReplies) {
  const xtermReplies = answers(replies);
  const steps = [...new Set([...engineReplies.keys(), ...xtermReplies.keys()])];
  let same = 0;
  const lines = [];
  const show = (list) => list.map((sequence) => JSON.stringify(sequence)).join(' ');
  for (const step of steps) {
    const engineSaid = engineReplies.get(step) ?? [];
    const xtermSaid = xtermReplies.get(step) ?? [];
    const onlyXterm = xtermSaid.filter((sequence) => !engineSaid.includes(sequence));
    const onlyEngine = engineSaid.filter((sequence) => !xtermSaid.includes(sequence));
    if (onlyXterm.length === 0 && onlyEngine.length === 0) {
      same++;
      continue;
    }
    lines.push(step + '\n  only xterm.js: ' + show(onlyXterm) + '\n  only the engine: ' + show(onlyEngine));
  }
  console.log(same + ' of ' + steps.length + ' steps with answers are answered as in xterm.js');
  for (const line of lines) console.log(line);
}
