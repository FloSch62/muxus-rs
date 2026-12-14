// Extract the host icon artwork the Muxus client vendors into assets/icons as SVG.
//
//   node hack/extract_host_icons.mjs ../muxus
//
// client/scripts/build-host-icons.mjs pins the marks and glyphs a host can show
// (Simple Icons and Material Design Icons, one path in a 24x24 box each) into
// client/src/vendor/host-icons/{logos,glyphs}.ts. Those files are read here, so
// no package is needed: each logo becomes host-<id>.svg, the inset ones drawn at
// 20px in the middle of the box as host-icon.tsx draws them, and each glyph
// Host<Name>.svg under the name host-icon.tsx gives it. The general icons that
// are Material icons come from hack/extract_icons.mjs.
import fs from 'node:fs';
import path from 'node:path';

const muxus = path.resolve(process.argv[2] ?? '../muxus');
const out = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..', 'assets', 'icons');
const vendor = path.join(muxus, 'client', 'src', 'vendor', 'host-icons');
fs.mkdirSync(out, { recursive: true });

/** host-icon.tsx: `const INSET_TRANSFORM = 'translate(2 2) scale(0.8333)';` */
const INSET_TRANSFORM = 'translate(2 2) scale(0.8333)';

/** host-icon.tsx names each glyph's component: `glyph('database', 'HostDatabase')`. */
function glyphNames() {
  const source = fs.readFileSync(path.join(muxus, 'client', 'src', 'components', 'host-icon.tsx'), 'utf8');
  return new Map([...source.matchAll(/glyph\('([a-z0-9-]+)', '(\w+)'\)/g)].map((match) => [match[1], match[2]]));
}

const ENTRY = /^ {2}(?:([a-z][a-z0-9]*)|'([^']+)'): (.*),$/;

/** The `key: value,` lines of the one object literal a generated file exports. */
function entries(file) {
  const lines = fs.readFileSync(path.join(vendor, file), 'utf8').split('\n');
  const result = [];
  for (const line of lines) {
    const match = ENTRY.exec(line);
    if (match) result.push({ id: match[1] ?? match[2], value: match[3] });
  }
  return result;
}

function quoted(value) {
  const match = /^'([^'\\]*)'$/.exec(value);
  if (!match) throw new Error(`Unexpected path literal: ${value.slice(0, 40)}`);
  return match[1];
}

const svg = (body) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="currentColor">${body}</svg>\n`;

const logos = entries('logos.ts').map(({ id, value }) => {
  const match = /^\{ path: ('[^']*')(, inset: true)? \}$/.exec(value);
  if (!match) throw new Error(`Unexpected logo entry for "${id}".`);
  return { id, path: quoted(match[1]), inset: Boolean(match[2]) };
});
for (const { id, path: d, inset } of logos) {
  const transform = inset ? ` transform="${INSET_TRANSFORM}"` : '';
  fs.writeFileSync(path.join(out, `host-${id}.svg`), svg(`<path d="${d}"${transform}/>`));
}

const names = glyphNames();
const glyphs = entries('glyphs.ts');
for (const { id, value } of glyphs) {
  const name = names.get(id);
  if (!name) throw new Error(`host-icon.tsx draws no glyph "${id}".`);
  fs.writeFileSync(path.join(out, `${name}.svg`), svg(`<path d="${quoted(value)}"/>`));
}

fs.copyFileSync(path.join(vendor, 'LICENSE-SIMPLE-ICONS.md'), path.join(out, 'LICENSE-simple-icons.md'));
fs.copyFileSync(
  path.join(vendor, 'LICENSE-MATERIAL-DESIGN-ICONS'),
  path.join(out, 'LICENSE-material-design-icons.txt'),
);
fs.copyFileSync(path.join(vendor, 'README.md'), path.join(out, 'README-host-icons.md'));
console.log(`${logos.length} logos and ${glyphs.length} glyphs written to ${out}`);
