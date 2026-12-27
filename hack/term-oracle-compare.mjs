#!/usr/bin/env node
// The engine's states against the browser oracle's, case by case.
//
//   node hack/term-oracle-compare.mjs DIR [--with PREFIX, default browser] [--pictures] [--show N]
//
// DIR holds what the states writer wrote (engine.txt.grid, engine.txt.replies and
// engine.txt.images; crates/muxus-term/tests/it/engine_states.rs) and what
// hack/term-oracle-browser.mjs wrote for the same corpus (PREFIX.grid, PREFIX.replies and
// PREFIX.images). The engine has to have run with the cell the browser measured, which the
// header of the oracle's files names:
//
//   MUXUS_TERM_CELL=8x18.4 MUXUS_TERM_DPR=1.25 MUXUS_TERM_STATES=DIR/engine.txt cargo test ...
//
// For every case the grid with the wrap flags and the cursor, the answers and the pictures are
// compared line for line. Of the oracle's files the header lines ('# ...') are left out, and of
// its pictures the 'warn' lines, which are what the addon wrote to the console and nothing the
// terminal holds. --pictures looks only at the cases in which either side has a picture, a tile
// or a refused picture; --show prints the first N differing lines of each case (default 3).
// The exit status is 1 when anything differs.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const args = process.argv.slice(2);
let dir;
let prefix = 'browser';
let picturesOnly = false;
let show = 3;
for (let at = 0; at < args.length; at++) {
  if (args[at] === '--with') prefix = args[++at];
  else if (args[at] === '--pictures') picturesOnly = true;
  else if (args[at] === '--show') show = Number(args[++at]);
  else if (!dir && !args[at].startsWith('--')) dir = args[at];
  else dir = undefined;
}
if (!dir || !prefix || !Number.isFinite(show)) {
  console.error('usage: node hack/term-oracle-compare.mjs DIR [--with PREFIX] [--pictures] [--show N]');
  process.exit(2);
}

const read = (name) => readFileSync(join(dir, name), 'utf8').split('\n');
// The lines of each case, by its name, in the order of the file.
const byCase = (lines, keep = () => true) => {
  const cases = new Map();
  let current;
  for (const line of lines) {
    if (line.startsWith('#') || line === '') continue;
    if (line.startsWith('== ')) cases.set(line.slice(3), (current = []));
    else if (current && keep(line)) current.push(line);
  }
  return cases;
};
// The answers of each case: 'step hex' lines.
const answers = (lines) => {
  const cases = new Map();
  for (const line of lines) {
    if (line.startsWith('#') || line === '') continue;
    const [name, step, hex] = line.split('\t');
    if (!cases.has(name)) cases.set(name, []);
    cases.get(name).push(step + ' ' + hex);
  }
  return cases;
};
const header = (lines, key) => lines.find((line) => line.startsWith('# ' + key + ' '))?.slice(key.length + 3);

const oracleImages = read(prefix + '.images');
const kinds = [
  ['grid', byCase(read('engine.txt.grid')), byCase(read(prefix + '.grid'))],
  ['replies', answers(read('engine.txt.replies')), answers(read(prefix + '.replies'))],
  ['images', byCase(read('engine.txt.images')), byCase(oracleImages, (line) => !line.startsWith('  warn '))],
];
const [, engineImages, browserImages] = kinds[2];

// The cell the two ran with.
const measured = (header(oracleImages, 'cell') ?? '').replace(' ', 'x');
const engineCell = /cell=(\S+)/.exec([...engineImages.values()].flat().find((line) => line.startsWith('  view ')) ?? '')?.[1];
console.log('oracle ' + prefix + ': dpr ' + header(oracleImages, 'dpr') + ', cell ' + measured + ', line height ' + header(oracleImages, 'line-height') + '; engine: cell ' + engineCell);
let failed = false;
if (measured !== engineCell) {
  console.log('THE ENGINE RAN WITH ANOTHER CELL THAN THE BROWSER MEASURED: set MUXUS_TERM_CELL=' + measured + ' and MUXUS_TERM_DPR=' + header(oracleImages, 'dpr'));
  failed = true;
}

const picture = /^  (img|kimg|row|other) /;
const withPictures = (name) => [engineImages, browserImages].some((cases) => (cases.get(name) ?? []).some((line) => picture.test(line)));
// A refused picture shows in the oracle's warnings only.
const warned = new Set();
{
  let current;
  for (const line of oracleImages) {
    if (line.startsWith('== ')) current = line.slice(3);
    else if (line.startsWith('  warn ')) warned.add(current);
  }
}
const names = [...kinds[0][2].keys()].filter((name) => !picturesOnly || withPictures(name) || warned.has(name));
const missing = [...kinds[0][1].keys()].filter((name) => !kinds[0][2].has(name));
if (missing.length) console.log('not in the oracle\'s files (run it on this corpus): ' + missing.join(' '));

const differing = new Map(kinds.map(([kind]) => [kind, []]));
for (const name of names) {
  for (const [kind, engine, browser] of kinds) {
    const ours = engine.get(name) ?? [];
    const theirs = browser.get(name) ?? [];
    if (ours.length === theirs.length && ours.every((line, at) => line === theirs[at])) continue;
    differing.get(kind).push(name);
    console.log('-- ' + name + ': ' + kind + ' differs');
    let shown = 0;
    let step = '';
    for (let at = 0; at < Math.max(ours.length, theirs.length) && shown < show; at++) {
      if (/^ step /.test(ours[at] ?? '') && ours[at] === theirs[at]) step = ours[at];
      if (ours[at] === theirs[at]) continue;
      console.log('  ' + step.trim() + '\n    engine ' + (ours[at] ?? '(nothing)') + '\n    oracle ' + (theirs[at] ?? '(nothing)'));
      shown++;
    }
  }
}
console.log(names.length + ' cases' + (picturesOnly ? ' with pictures' : '') + ' compared with ' + prefix + ':');
for (const [kind, list] of differing) {
  console.log('  ' + kind + ': ' + (list.length ? list.length + ' differ: ' + list.join(' ') : 'equal'));
  if (list.length) failed = true;
}
if (missing.length) failed = true;
process.exit(failed ? 1 : 0);
