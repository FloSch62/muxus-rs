// Writes golden.json: what the TypeScript's WSL code builds (the scripts it runs in a
// distribution, how a watcher is started, its words for a failure, the environment of a
// terminal), for the Rust port to match byte for byte. Expects the built TypeScript checkout:
//   node generate.mjs <muxus checkout> <out file>
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [root, out] = process.argv.slice(2);
const load = (file) => import(pathToFileURL(path.join(root, 'server/dist', file)).href);
const wsl = await load('local/wsl.js');
const hosts = await load('local/wsl-hosts.js');
const probes = await load('environments/probe-runner.js');

const NOT_FOUND = 'Keine Distribution mit diesem Namen.\r\nFehlercode: Wsl/Service/WSL_E_DISTRO_NOT_FOUND\r\n';
const failures = [
  [NOT_FOUND, 'Containerlab'],
  [NOT_FOUND, undefined],
  ['Wsl/Service/WSL_E_DEFAULT_DISTRO_NOT_FOUND', undefined],
  ['Error code: Wsl/Service/CreateInstance/WSL_E_USER_NOT_FOUND', 'Ubuntu'],
  ['Wsl/WSL_E_WSL_OPTIONAL_COMPONENT_REQUIRED', 'Ubuntu'],
  ['Wsl/Service/CreateVm/WSL_E_VIRTUAL_MACHINE_PLATFORM_REQUIRED', 'Ubuntu'],
  ['Wsl/Service/CreateInstance/CreateVm/HCS/HCS_E_HYPERV_NOT_INSTALLED', undefined],
  ['Wsl/Service/CreateInstance/CreateVm/HCS/HCS_E_SERVICE_NOT_AVAILABLE', 'Ubuntu'],
  ['Wsl/Service/CreateInstance/MountDisk/HCS/ERROR_SHARING_VIOLATION', 'Ubuntu'],
  ['Etwas ging schief.\r\nFehlercode: Wsl/Service/E_FAIL\r\n', 'Ubuntu'],
  ['  \r\n ', 'Ubuntu'],
  ['', undefined],
  ['x'.repeat(600), 'Ubuntu'],
].map(([output, distribution]) => ({
  output,
  ...(distribution ? { distribution } : {}),
  message: wsl.wslFailureMessage(output, distribution),
}));

const watchEnv = { SystemRoot: 'C:\\Windows', WSLENV: 'FOO/p' };
const watchLaunches = [
  ['Ubuntu-24.04', wsl.WSL_SESSION_WATCH, watchEnv],
  ['Ubuntu', 'true', { SystemRoot: 'C:\\Windows' }],
  ['My & Distro', 'true', watchEnv],
  ['Ubuntu', 'true', { windir: 'D:\\WINNT' }],
  ['Ubuntu', 'true', {}],
  ['Ubuntu', 'true', { SystemRoot: 'C:\\100%' }],
].map(([distribution, script, env]) => ({ distribution, script, env, launch: wsl.wslWatchLaunch(distribution, script, env) }));

const terminalEnvironments = [
  [
    { COLORTERM: 'truecolor', TERM_PROGRAM: 'muxus-kitty', WSLENV: 'GOPATH/l:COLORTERM' },
    { distribution: 'Ubuntu', home: '/h', cwd: '/h', integration: { ZDOTDIR: 'C:\\shims\\zsh' } },
  ],
  [{ COLORTERM: 'truecolor', PI_HYPERLINKS: '1' }, undefined],
  [{ WSLENV: 'PS0:A/u::PROMPT_COMMAND/w' }, { distribution: 'Ubuntu', home: '/h', cwd: '/h', integration: { PROMPT_COMMAND: 'p', PS0: 's' } }],
  [{}, undefined],
].map(([env, session]) => ({ env, ...(session ? { integration: Object.entries(session.integration) } : {}), result: wsl.wslTerminalEnvironment(env, session) }));

// What a shell is asked when a distribution is entered, and what its login shell is given.
const asked = [];
const answers = [];
const tools = {
  run: async (args, options) => {
    asked.push({ args, options });
    return { code: 0, stdout: answers.shift(), stderr: '' };
  },
  hold: () => ({ release() {}, onExit() {} }),
  watch: () => ({ release() {}, onExit() {} }),
};
const distributions = new wsl.WslDistributions(tools, async () => [{ name: 'Ubuntu', isDefault: true }], () => '/shims');
const enter = { distribution: 'Ubuntu', options: ['-d', 'Ubuntu', '--cd', '~'], command: false };
const probe = (...lines) => 'a banner\n' + lines.map((line) => 'muxus:' + line).join('\n') + '\n';
answers.push(probe('Ubuntu', '/home/me', '/srv', '/bin/bash'));
const bash = await distributions.prepare(enter);
answers.push(probe('Ubuntu', '/home/me', '/home/me', '/usr/bin/zsh', 'shim'));
const zsh = await distributions.prepare(enter);

writeFileSync(
  out,
  JSON.stringify(
    {
      hostToolPath: probes.HOST_TOOL_PATH,
      sessionWatch: wsl.WSL_SESSION_WATCH,
      relays: hosts.WSL_SOCKET_RELAYS,
      relayScript: hosts.wslRelayScript(),
      relayScriptPerl: hosts.wslRelayScript(['perl']),
      failures,
      watchLaunches,
      terminalEnvironments,
      probe: asked[0],
      bashIntegration: Object.entries(bash.integration),
      zshIntegration: Object.entries(zsh.integration),
      executables: [{ SystemRoot: 'C:\\Windows' }, { windir: 'D:\\WINNT' }, { SystemRoot: '', windir: 'E:\\Win' }, {}].map((env) => ({
        env,
        file: wsl.wslExecutable(env),
      })),
    },
    null,
    2,
  ) + '\n',
);
