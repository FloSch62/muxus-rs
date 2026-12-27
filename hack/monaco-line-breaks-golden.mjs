// Writes the fixture of the rows Monaco breaks long lines into, from Monaco's own code
// (`MonospaceLineBreaksComputerFactory` of monaco-editor 0.58.0), for the test of
// `monaco_breaks` in crates/muxus-app/src/features/compare/diff_layout.rs.
//
//   node hack/monaco-line-breaks-golden.mjs <dir> > crates/muxus-app/src/features/compare/fixtures/line_breaks.json
//
// <dir> holds a copy of monaco-editor's `esm` folder beside a package.json that says
// {"type":"module"}: node runs Monaco's modules only that way.
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const root = process.argv[2];
if (!root) {
  console.error('usage: node hack/monaco-line-breaks-golden.mjs <dir with esm/ and package.json>');
  process.exit(2);
}
const load = (file) => import(pathToFileURL(path.join(root, 'esm/vs/editor', file)).href);
const { MonospaceLineBreaksComputerFactory } = await load('common/viewModel/monospaceLineBreaksComputer.js');
const { EditorOptions } = await load('common/config/editorOptions.js');

const factory = new MonospaceLineBreaksComputerFactory(
  EditorOptions.wordWrapBreakBeforeCharacters.defaultValue,
  EditorOptions.wordWrapBreakAfterCharacters.defaultValue,
);
// A letter of the editor's font is 0.6 of its size wide, a wide character two letters.
const fontInfo = { typicalHalfwidthCharacterWidth: 7.5, typicalFullwidthCharacterWidth: 15, fontSize: 12.5 };

function breaks(text, columns, tabSize) {
  // WrappingIndent.Indent is 2; the compare dialog asks for it.
  const context = { getLineContent: () => text, getLineInjectedText: () => null };
  const computer = factory.createLineBreaksComputer(context, fontInfo, tabSize, columns, 2, 'normal', false, false);
  computer.addRequest(1, null);
  const [data] = computer.finalize();
  return data ? data.breakOffsets.slice(0, -1) : [];
}

// The same numbers every run.
let seed = 0x2f6e2b1;
const random = (below) => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed % below;
};
const pick = (list) => list[random(list.length)];
const words = ['alpha', 'beta', 'gamma', 'delta', 'epsilon', 'zeta', 'eta', 'theta', 'iota', 'kappa', 'x', 'of', 'interval:', 'http://cache-01:6379/path/to/a/thing.json', '--flag=value', '"quoted",', '(a+b)', '{key}', '[0]', 'a.b.c.d', 'user@host', '50%', 'C:\\dir\\file', 'über', 'naïve', '日本語', 'テスト', '漢字かな', '（全角）', '😀', '👍🏽', 'ａｂｃ', '\x01', 'supercalifragilisticexpialidocious-and-then-some-more-letters-without-a-blank'];
const blanks = [' ', ' ', ' ', '  ', '\t', ' \t', ''];
const cases = [];
const add = (text, columns, tabSize = 2) => cases.push({ text, columns, tab: tabSize, breaks: breaks(text, columns, tabSize) });

const fixed = [
  '', 'a', 'ab', '  ', 'short line',
  '  command: run alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega',
  '  args: ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu", "nu", "xi", "omicron", "pi", "rho", "sigma", "tau", "upsilon", "phi", "chi", "psi", "omega"]',
  'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
  '                                        deep indent with words that go on and on and on and on',
  '\t\ttabs first then words that go on and on and on and on and on and on and on and on',
  'a\tb\tc\td\te\tf\tg\th\ti\tj\tk\tl\tm\tn\to\tp\tq\tr\ts\tt\tu\tv\tw\tx\ty\tz',
  'https://example.org/a/very/long/path/with/many/parts/and?query=string&other=value&more=things#fragment',
  'word,word,word,word,word,word,word,word,word,word,word,word,word,word,word,word,word,word,word',
  'f(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)(m)(n)(o)(p)(q)(r)(s)(t)(u)(v)(w)(x)(y)(z)(a)(b)(c)(d)',
  '日本語のテキストが折り返されるときの位置を確かめるための長い行です。日本語のテキストが折り返されるときの位置を確かめるための長い行です。',
  '😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀',
  '😀 starts with a pair and goes on with words words words words words words words words words',
  '    trailing blanks at the break                                                  and more',
];
for (const text of fixed) for (const columns of [1, 2, 5, 12, 20, 40, 64, 66, 80, 144]) add(text, columns);
for (const text of fixed.slice(5, 12)) for (const columns of [20, 66]) add(text, columns, 4);
for (let n = 0; n < 400; n++) {
  let text = pick(['', '', '  ', '    ', '\t', '      ', '\t\t  ']);
  const count = 1 + random(40);
  for (let w = 0; w < count; w++) text += pick(words) + pick(blanks);
  add(text, pick([8, 16, 24, 33, 40, 64, 66, 80, 120, 144]), pick([2, 2, 2, 4, 8]));
}
process.stdout.write(JSON.stringify(cases) + '\n');
