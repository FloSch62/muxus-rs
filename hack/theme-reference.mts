// Rebuild the values the theme tests of muxus-ui compare with
// (crates/muxus-ui/src/theme/reference/*.tsv) from the Muxus client itself.
//
//   cd ../muxus/client
//   CHROME=~/.cache/ms-playwright/chromium-*/chrome-linux64/chrome \
//     node ../node_modules/.pnpm/tsx@*/node_modules/tsx/dist/cli.mjs ../../muxus-rs/hack/theme-reference.mts
//
// theme.tsv: for each of the eight window themes, what `buildTheme` (client/src/theme.ts,
// with MUI's createTheme behind it) resolves every token to.
//
// tab_style.tsv: the colors of client/src/components/tab-style.ts. The client writes them
// as CSS `color-mix()` and relative `oklch()` expressions; Chromium resolves them here and
// a canvas reads back the color it paints.
//
// Run from the client directory of an upstream checkout with its dependencies installed:
// the client's modules are loaded from the working directory.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const client = process.cwd();
const out = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..', 'crates', 'muxus-ui', 'src', 'theme', 'reference');
const load = (file: string) => import(pathToFileURL(path.join(client, 'src', file)).href);
const { ALL_APP_THEMES } = await load('appearance.ts');
const { buildTheme, statusTextColor, titleBarColors, sheetTheme } = await load('theme.ts');
const tabStyle = await load('components/tab-style.ts');

const TONES = ['primary', 'secondary', 'success', 'warning', 'error', 'info'] as const;

const themeRows: string[] = [];
for (const c of ALL_APP_THEMES) {
  const theme = buildTheme(c);
  const p = theme.palette;
  const overrides = theme.components as any;
  const row = (token: string, value: unknown) => themeRows.push(`${c.id}\t${token}\t${value}`);
  for (const tone of TONES) {
    for (const shade of ['main', 'light', 'dark', 'contrastText'] as const) row(`${tone}.${shade}`, p[tone][shade]);
    row(`statusText.${tone}`, statusTextColor(tone)(theme));
  }
  for (const token of ['divider', 'sidebar', 'sidebarInk', 'sidebarSheet', 'sidebarEdge'] as const) row(token, p[token]);
  row('background.default', p.background.default);
  row('background.paper', p.background.paper);
  for (const token of ['primary', 'secondary', 'disabled'] as const) row(`text.${token}`, p.text[token]);
  for (const token of [
    'active', 'hover', 'selected', 'disabled', 'disabledBackground', 'focus',
    'hoverOpacity', 'selectedOpacity', 'disabledOpacity', 'focusOpacity', 'activatedOpacity',
  ] as const) row(`action.${token}`, p.action[token]);
  const bars = { titleBar: titleBarColors(c), 'titleBar[1]': titleBarColors(c, [1]), 'titleBar[1,0.5]': titleBarColors(c, [1, 0.5]) };
  for (const [name, colors] of Object.entries(bars)) {
    row(`${name}.color`, colors.color);
    row(`${name}.symbolColor`, colors.symbolColor);
  }
  row('sheetTheme.sidebar', sheetTheme(theme).palette.sidebar);
  const thumb = overrides.MuiCssBaseline.styleOverrides['*::-webkit-scrollbar-thumb'];
  row('scrollThumb', thumb.backgroundColor);
  row('scrollThumbHover', thumb['&:hover'].backgroundColor);
  row('selection', overrides.MuiCssBaseline.styleOverrides['::selection'].backgroundColor);
  row('tooltipBg', overrides.MuiTooltip.styleOverrides.tooltip.backgroundColor);
  row('inputHoverBorder', overrides.MuiOutlinedInput.styleOverrides.root['&:hover .MuiOutlinedInput-notchedOutline'].borderColor);
  const item = overrides.MuiListItemButton.styleOverrides.root;
  row('listItem.hover', item['&:hover'].backgroundColor);
  row('listItem.selected', item['&.Mui-selected'].backgroundColor);
  row('listItem.selectedHover', item['&.Mui-selected']['&:hover'].backgroundColor);
  row('progressTrack', overrides.MuiLinearProgress.styleOverrides.root.backgroundColor);
  row('menuShadow', overrides.MuiMenu.styleOverrides.paper.boxShadow.replace('0 8px 28px ', ''));
}

type Job = { key: string; vars: Record<string, string>; expr: string };
const jobs: Job[] = [];
const COLORS = ['#ef5350', '#ffa726', '#ffee58', '#66bb6a', '#26c6da', '#42a5f5', '#ab47bc', '#ec407a', '#1b5e20', '#ffffff', '#000000'];
const SUPPORTS = '@supports (color: oklch(from red l c h))';
for (const c of ALL_APP_THEMES) {
  const theme = buildTheme(c);
  const ink = tabStyle.tabInkSx(theme)[SUPPORTS]['--tab-ink'];
  const job = (key: string, expr: string, vars: Record<string, string> = {}) => jobs.push({ key: `${c.id}\t${key}`, vars, expr });
  for (const color of COLORS) {
    const vars = { '--tab-color': color, '--tab-ink': ink };
    job(`ink ${color}`, 'var(--tab-ink)', vars);
    for (const mode of ['flat', 'independent'] as const) {
      for (const active of [true, false]) {
        const sx = tabStyle.tabSurfaceSx(theme, { active, colored: true, mode });
        job(`tab ${mode} ${active ? 'active' : 'rest'} ${color}`, sx['--tab-bg'], vars);
        if (sx['&:hover']) job(`tab ${mode} hover ${color}`, sx['&:hover']['--tab-bg'], vars);
      }
    }
    for (const current of [true, false]) {
      for (const expanded of [true, false]) {
        const sx = tabStyle.groupSurfaceSx(theme, { current, colored: true, expanded });
        const name = `group ${current ? 'current' : 'rest'} ${expanded ? 'open' : 'folded'}`;
        job(`${name} bg ${color}`, sx['--group-bg'], vars);
        job(`${name} label ${color}`, sx['--group-label-bg'], vars);
      }
    }
  }
  for (const current of [true, false]) {
    const group = tabStyle.groupSurfaceSx(theme, { current, colored: false, expanded: true });
    const name = current ? 'current' : 'rest';
    job(`group ${name} open bg -`, group['--group-bg']);
    for (const active of [true, false]) {
      const sx = tabStyle.tabSurfaceSx(theme, { active, colored: false, mode: 'grouped' });
      const vars = { '--group-bg': group['--group-bg'] };
      job(`tab grouped-${name} ${active ? 'active' : 'rest'} -`, sx['--tab-bg'], vars);
      if (sx['&:hover']) job(`tab grouped-${name} hover -`, sx['&:hover']['--tab-bg'], vars);
    }
  }
  for (const mode of ['flat', 'independent'] as const) {
    for (const active of [true, false]) {
      const sx = tabStyle.tabSurfaceSx(theme, { active, colored: false, mode });
      job(`tab ${mode} ${active ? 'active' : 'rest'} -`, sx['--tab-bg']);
      if (sx['&:hover']) job(`tab ${mode} hover -`, sx['&:hover']['--tab-bg']);
      if (mode === 'flat' && !active) {
        const tile = tabStyle.tileSurfaceSx(theme, { number: 1 }, false, true);
        job('flat-rest -', tile.backgroundColor, { '--tab-bg': sx['--tab-bg'] });
      }
    }
  }
  // In the sidebar's panel the strip is the sheet.
  const inner = sheetTheme(theme);
  for (const color of COLORS.slice(0, 3)) {
    const sx = tabStyle.tabSurfaceSx(inner, { active: false, colored: true, mode: 'independent' });
    job(`sheet-tab independent rest ${color}`, sx['--tab-bg'], { '--tab-color': color, '--tab-ink': ink });
  }
  for (const index of [0, 3, 9]) job(`accent ${index}`, tabStyle.layoutAccent(theme, index));
}

const { chromium } = await import(pathToFileURL(path.join(client, 'node_modules', 'playwright-core', 'index.mjs')).href).catch(
  () => import(pathToFileURL(path.join(client, '..', 'node_modules', 'playwright-core', 'index.mjs')).href),
);
const browser = await chromium.launch({ executablePath: process.env.CHROME, args: ['--no-sandbox'] });
const page = await browser.newPage();
await page.setContent('<!doctype html><canvas id="c" width="1" height="1"></canvas>');
const painted: string[] = await page.evaluate((jobs: Job[]) => {
  const context = (document.getElementById('c') as HTMLCanvasElement).getContext('2d', { willReadFrequently: true })!;
  return jobs.map((job) => {
    const probe = document.createElement('div');
    for (const [name, value] of Object.entries(job.vars)) probe.style.setProperty(name, value);
    probe.style.backgroundColor = job.expr;
    document.body.appendChild(probe);
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = getComputedStyle(probe).backgroundColor;
    context.fillRect(0, 0, 1, 1);
    probe.remove();
    const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
    return '#' + [red, green, blue].map((value) => value.toString(16).padStart(2, '0')).join('');
  });
}, jobs);
await browser.close();

fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(path.join(out, 'theme.tsv'), themeRows.join('\n') + '\n');
fs.writeFileSync(path.join(out, 'tab_style.tsv'), jobs.map((job, index) => `${job.key}\t${painted[index]}`).join('\n') + '\n');
console.log(`${themeRows.length} theme tokens and ${jobs.length} tab colors written to ${out}`);
