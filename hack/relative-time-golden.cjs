// What Chromium prints for 'Intl.RelativeTimeFormat(undefined, { numeric: 'auto', style: 'short' })'
// (the age of a commit, 'commitAge' of client/src/source-control.ts), taken from the Electron
// the app is built on. Run it with that Electron:
//
//   electron --no-sandbox --ozone-platform=headless hack/relative-time-golden.cjs locale
//       the locale a page formats in under this environment (LANGUAGE, LC_ALL, LC_MESSAGES, LANG)
//   electron --no-sandbox --ozone-platform=headless hack/relative-time-golden.cjs data <locales dir> <out.json>
//       how every locale of Electron's 'locales' folder says each age: the data of
//       crates/muxus-app/src/features/source_control/relative_time.json
//   electron --no-sandbox --ozone-platform=headless hack/relative-time-golden.cjs golden <locales dir> <out.json>
//       ages said by the engine itself, for the test of the Rust reading of that data
//       (crates/muxus-app/tests/fixtures/source-control/relative-time.json)
//
// <locales dir> is the 'locales' folder beside the Electron binary. The answers of 'locale' for
// every locale glibc knows and for other settings of the four variables are the pairs of
// crates/muxus-app/tests/fixtures/source-control/application-locales.json; its answers with
// LANG set to every language code and to each shipped language with every region are in
// application-locales-sweep.json beside it (the usual answer of a language, and the regions
// that have another).
//
// 'data' fails when the engine says an age otherwise than the data would be read.
const { app, BrowserWindow } = require('electron');
const fs = require('node:fs');

const [mode, localesDir, outPath] = process.argv.slice(process.argv.indexOf(__filename) + 1);

// Runs in the page.
function page(mode, locales) {
  const UNITS = ['year', 'month', 'week', 'day', 'hour', 'minute'];
  const CATEGORIES = ['zero', 'one', 'two', 'few', 'many', 'other'];
  const numeric = (part) => part.type === 'integer' || part.type === 'group';
  // The counts whose age the tests ask for.
  const SAMPLES = {
    year: [1, 2, 3, 4, 5, 10, 11, 12, 20, 21, 22, 25, 57, 100, 101, 102, 111, 999, 1000, 1001, 1234, 10000,
      54321, 1000000, 2000000, 123456789, 292471208677],
    month: [1, 2, 3, 4, 5, 11, 12],
    week: [1, 2, 3, 4],
    day: [1, 2, 3, 4, 5, 6],
    hour: [1, 2, 3, 4, 5, 11, 21, 22, 23],
    minute: [1, 2, 3, 4, 5, 10, 11, 12, 20, 21, 22, 25, 59],
  };
  if (mode === 'golden') {
    const out = {};
    for (const locale of locales) {
      const auto = new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'short' });
      out[locale] = UNITS.map((unit) => SAMPLES[unit].map((count) => auto.format(-count, unit)));
    }
    return { counts: UNITS.map((unit) => SAMPLES[unit]), ages: out };
  }

  const plurals = [];
  const data = {};
  for (const locale of locales) {
    const auto = new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'short' });
    const always = new Intl.RelativeTimeFormat(locale, { numeric: 'always', style: 'short' });
    if (auto.resolvedOptions().locale !== locale) throw new Error(locale + ' is read as ' + auto.resolvedOptions().locale);
    const rules = new Intl.PluralRules(locale);
    const category = (count) => CATEGORIES.indexOf(rules.select(count));
    // The category of a count: of each up to 200, then by its last two digits, and of the
    // whole millions where those have one of their own.
    const small = Array.from({ length: 201 }, (_, count) => category(count)).join('');
    const modulo = Array.from({ length: 100 }, (_, rest) => category(1000 + rest)).join('');
    const million = category(1000000) === Number(modulo[0]) ? null : category(1000000);
    const plural = JSON.stringify({ small, modulo, million });
    if (!plurals.includes(plural)) plurals.push(plural);
    const categoryOf = (count) =>
      count <= 200 ? Number(small[count]) : million !== null && count % 1000000 === 0 ? million : Number(modulo[count % 100]);

    // How a number is written: the digits, what stands between the groups, how long the
    // groups are and from how many digits on there are groups at all.
    const written = (count) => always.formatToParts(-count, 'year').filter(numeric);
    const long = written(1234567890123);
    const digitsOf = long.filter((part) => part.type === 'integer').map((part) => part.value).join('');
    const digits = Array.from({ length: 10 }, (_, digit) => [...digitsOf]['1234567890'.indexOf(String(digit))]);
    const groups = long.filter((part) => part.type === 'integer').map((part) => [...part.value].length);
    const separator = (long.find((part) => part.type === 'group') || { value: '' }).value;
    const grouped = (count) => written(count).some((part) => part.type === 'group');
    const number = {
      digits: digits.join(''),
      separator,
      primary: groups.length > 1 ? groups[groups.length - 1] : 0,
      secondary: groups.length > 2 ? groups[groups.length - 2] : groups.length > 1 ? groups[groups.length - 1] : 0,
      from: grouped(1000) ? 4 : grouped(10000) ? 5 : 0,
    };
    const write = (count) => {
      const plain = [...String(count)].map((digit) => digits[Number(digit)]);
      if (!number.primary || !number.from || plain.length < number.from) return plain.join('');
      const out = [];
      let end = plain.length;
      let size = number.primary;
      while (end > 0) {
        out.unshift(plain.slice(Math.max(0, end - size), end).join(''));
        end -= size;
        size = number.secondary;
      }
      return out.join(separator);
    };

    const units = {};
    for (const unit of UNITS) {
      // What stands before and after the number, for each category a count can have.
      const patterns = {};
      const represent = (count) => {
        const index = categoryOf(count);
        if (patterns[index]) return;
        const parts = always.formatToParts(-count, unit);
        const first = parts.findIndex(numeric);
        if (first < 0) {
          patterns[index] = [parts.map((part) => part.value).join('')];
          return;
        }
        const last = parts.length - 1 - [...parts].reverse().findIndex(numeric);
        patterns[index] = [
          parts.slice(0, first).map((part) => part.value).join(''),
          parts.slice(last + 1).map((part) => part.value).join(''),
        ];
      };
      for (let count = 1200; count >= 1; count--) represent(count);
      represent(1000000);
      const read = (count) => {
        const pattern = patterns[categoryOf(count)];
        return pattern.length === 1 ? pattern[0] : pattern[0] + write(count) + pattern[1];
      };
      // The ages that have a word of their own ("yesterday"), or that are not said as the
      // rest are.
      const special = {};
      for (let count = 1; count <= 20000; count++) {
        const said = auto.format(-count, unit);
        if (said !== read(count)) special[count] = said;
      }
      if (Object.keys(special).length > 6) throw new Error(locale + ' ' + unit + ': ' + JSON.stringify(special).slice(0, 300));
      const far = [1000000, 2000000, 3000000, 10000000, 100000000, 123456789, 1000000000, 292471208677, 99999999999, 100000000000];
      let seed = 12345;
      for (let index = 0; index < 3000; index++) {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        far.push(20001 + (seed % 1000) * 292471 + (seed % 7919) * 1000003 + index * 97);
      }
      for (const count of far) {
        const said = auto.format(-count, unit);
        if (said !== read(count)) throw new Error(locale + ' ' + unit + ' ' + count + ': ' + said + ' is not ' + read(count));
      }
      units[unit] = [
        CATEGORIES.map((_, index) => patterns[index] || null),
        Object.entries(special).map(([count, said]) => [Number(count), said]),
      ];
    }
    data[locale] = { plural: plurals.indexOf(plural), number, units: UNITS.map((unit) => units[unit]) };
  }
  return { plurals: plurals.map((plural) => JSON.parse(plural)), locales: data };
}

app.whenReady().then(async () => {
  const window = new BrowserWindow({ show: false });
  await window.loadURL('about:blank');
  try {
    if (mode === 'locale') {
      const locale = await window.webContents.executeJavaScript(
        "new Intl.RelativeTimeFormat(undefined, { numeric: 'auto', style: 'short' }).resolvedOptions().locale",
      );
      fs.writeSync(1, locale + ' ' + app.getLocale() + '\n');
    } else {
      const locales = fs
        .readdirSync(localesDir)
        .filter((name) => name.endsWith('.pak'))
        .map((name) => name.slice(0, -4))
        .sort();
      const result = await window.webContents.executeJavaScript(
        '(' + page.toString() + ')(' + JSON.stringify(mode) + ',' + JSON.stringify(locales) + ')',
      );
      fs.writeFileSync(outPath, JSON.stringify(result) + '\n');
    }
  } catch (error) {
    fs.writeSync(2, String(error && error.message ? error.message : error) + '\n');
    process.exitCode = 1;
  }
  app.quit();
});
