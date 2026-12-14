// Backups between the Electron build and the native app, checked with the TypeScript code itself.
//
//   export <file>  createBackupDocument over the data below, as Electron 0.16.6 writes it.
//   import <file>  parseTransferDocument and restoreTransferDocument of a native-app backup into
//                  an empty Electron backend: every request is checked against the schema of
//                  its server route, and every setting must come back.
//
// Bundled and run by run.sh; the backend is the handler installed on `globalThis.__apiFetch`.
import { readFileSync, writeFileSync } from 'node:fs';
import { strict as assert } from 'node:assert';
import {
  PREFERENCE_KEYS,
  createBackupDocument,
  parseTransferDocument,
  restoreTransferDocument,
  sanitizePreferences,
} from './src/client/data-transfer.ts';
import { usePrefsStore } from './src/client/state/prefs.ts';
import {
  createSchema,
  metadataPatchSchema,
  savedProfileSchema,
  savedRequestSchema,
  scriptSchema,
  workspaceSaveSchema,
} from './src/server-schemas.ts';

type Handler = (route: string, init?: RequestInit) => unknown;
const api = globalThis as unknown as { __apiFetch: (route: string, init?: RequestInit) => Promise<unknown> };
function serve(handler: Handler): void {
  api.__apiFetch = async (route, init) => handler(route, init);
}

const stamps = { createdAt: '2026-11-22T00:00:00.000Z', updatedAt: '2026-11-22T00:00:00.000Z' };
const entryRef = { sourceId: 'kp', entryId: 'entry-1', title: 'Edge router', username: 'admin' };

const profiles = [
  {
    id: 'edge',
    kind: 'telnet',
    name: 'Edge',
    // The server writes a saved host's own ID last (`savedHostFromRow`).
    profile: { kind: 'telnet', host: 'edge.example.test', port: 23, profileId: 'edge' },
    metadata: { profileId: 'edge', color: '#4285f4', icon: 'nokia', passwordRef: entryRef, connectCount: 3 },
    ...stamps,
  },
  {
    id: 'route-server',
    kind: 'ssh',
    name: 'Route server',
    profile: {
      kind: 'ssh',
      target: 'route-server.example.test',
      useConfig: false,
      kexAlgorithms: '+diffie-hellman-group14-sha1',
      hostKeyAlgorithms: '+ssh-rsa',
      profileId: 'route-server',
    },
    metadata: { profileId: 'route-server', connectCount: 0 },
    ...stamps,
  },
];

const terminal = (id: string, target: string) => ({
  id,
  kind: 'terminal',
  title: target,
  profile: { kind: 'ssh', target },
  offerReconnect: true,
});
const workspaces = [
  {
    id: 'ops',
    name: 'Operations',
    layout: {
      version: 1,
      root: {
        id: 'split-1',
        type: 'split',
        direction: 'horizontal',
        ratio: 0.55,
        children: [
          { id: 'pane-1', type: 'pane', tabs: [terminal('t1', 'web-01'), terminal('t2', 'web-02')], activeTabId: 't1' },
          {
            id: 'pane-2',
            type: 'pane',
            tabs: [
              { id: 'monitor-1', kind: 'monitor', title: 'Host monitor', pinned: true },
              { id: 'hosts-1', kind: 'hosts', title: 'Hosts', color: '#42a5f5' },
            ],
            activeTabId: 'monitor-1',
          },
        ],
      },
      activePaneId: 'pane-1',
      tiling: 'rows',
    },
    multiExecGroups: [{ id: 'group-1', name: 'Web', tabIds: ['t1', 't2'] }],
    isLocked: true,
    isStartup: true,
    ...stamps,
    lastOpenedAt: '2026-11-22T10:00:00.000Z',
  },
  {
    id: 'lab',
    name: 'Lab',
    layout: { version: 1, root: { id: 'pane-1', type: 'pane', tabs: [terminal('tab-1', 'leaf-1')], activeTabId: 'tab-1' } },
    multiExecGroups: [],
    isLocked: false,
    isStartup: false,
    ...stamps,
  },
];

const passwordManagers = [
  {
    id: 'kp',
    kind: 'keepass',
    name: 'Work',
    config: { path: '/home/test/work.kdbx' },
    state: 'locked',
    message: 'Locked.',
    ...stamps,
  },
];
const scripts = [{ id: 's1', name: 'uptime', body: 'uptime\n', ...stamps }];
const requests = [
  { id: 'r1', protocol: 'gnmi', profileId: 'route-server', name: 'interfaces', request: { path: '/interfaces' }, ...stamps },
  { id: 'r2', protocol: 'netconf', name: 'running', request: { operation: 'get-config' }, ...stamps },
];

/** Settings away from their defaults, the two that stay on one computer among them. */
const chosen = {
  themeMode: 'dark',
  keybindings: { 'app.quick-launcher': ['Mod+J'], 'app.sidebar': [] },
  discoverEnvironments: false,
  environmentRefreshSeconds: 60,
  autoReconnectRemote: false,
  sshKeepaliveIntervalSeconds: 45,
  restoreScrollback: false,
  splitInheritsSession: false,
  tabNumberVisibility: 'always',
  macOptionAsMeta: 'left',
  x11Enabled: true,
  x11ClipboardSharing: true,
  monitorColumns: ['cpu', 'memory', 'load'],
  monitorSort: { key: 'cpu', descending: true },
  monitorIntervalMs: 10_000,
  monitorKeptHosts: ['ssh:web-01', 'profile:edge'],
  sidebarRailPinned: true,
  sidebarHostView: 'list',
  sidebarHostGrouping: 'name',
  hostsTabView: 'table',
  hostsTabSort: { column: 'address', descending: true },
  environmentsPanelWidth: 520,
  interfaceZoom: 1.25,
  debugMode: true,
};

function electronBackend(): Handler {
  return (route) => {
    const path = route.split('?')[0];
    switch (path) {
      case '/api/ssh/config':
        return { hosts: [] };
      case '/api/profiles':
        return { profiles };
      case '/api/tunnels':
        return { tunnels: [] };
      case '/api/session-history/policy':
        return { profileKey: decodeURIComponent(route.split('profileKey=')[1] ?? ''), overridden: false };
      case '/api/session-history/storage':
        return { settings: { maxTotalBytes: 5 * 1024 ** 3, minFreeBytes: 2 * 1024 ** 3, minFreePercent: 5 } };
      case '/api/session-history/log-files':
        return { settings: { filenamePattern: '{date}/{host}.log', timestamps: false } };
      case '/api/folders/settings':
        return { folders: [] };
      case '/api/shared-sessions':
        return { sources: [] };
      case '/api/password-managers':
        return { sources: passwordManagers, installed: ['keepass'] };
      case '/api/workspaces':
        return { workspaces: workspaces.map(({ layout: _l, multiExecGroups: _m, ...summary }) => summary) };
      case '/api/scripts':
        return { scripts };
      case '/api/management/requests/all':
        return { requests };
      default: {
        const workspace = workspaces.find((entry) => path === `/api/workspaces/${entry.id}`);
        if (workspace) return workspace;
        throw new Error(`unexpected request ${route}`);
      }
    }
  };
}

async function exportBackup(file: string): Promise<void> {
  usePrefsStore.setState(chosen as never);
  serve(electronBackend());
  const document = await createBackupDocument('0.16.6');
  assert.equal('interfaceZoom' in document.data.preferences, false);
  writeFileSync(file, `${JSON.stringify(document, null, 2)}\n`);
  console.log(`wrote ${file}: ${PREFERENCE_KEYS.length} settings, ${document.data.workspaces?.length} workspaces`);
}

/**
 * An empty Electron backend that checks each write against its route's schema. A restore
 * leaves out a workspace or manager the backend refuses, so refusals are also collected.
 */
function emptyBackend(
  writes: Array<{ method: string; route: string; body: unknown }>,
  refusals: string[],
): Handler {
  const check = (schema: { safeParse: (v: unknown) => { success: boolean; error?: unknown } }, body: unknown, route: string) => {
    const parsed = schema.safeParse(body);
    if (!parsed.success) {
      refusals.push(`${route} refuses ${JSON.stringify(body)}: ${JSON.stringify(parsed.error)}`);
      throw new Error(`${route}: invalid body`);
    }
  };
  return (route, init) => {
    const method = init?.method ?? 'GET';
    const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
    const path = route.split('?')[0];
    if (method === 'GET') {
      switch (path) {
        case '/api/ssh/config':
          return { hosts: [] };
        case '/api/profiles':
          return { profiles: [] };
        case '/api/tunnels':
          return { tunnels: [] };
        case '/api/session-history/storage':
          return { settings: { maxTotalBytes: 1, minFreeBytes: 1, minFreePercent: 1 } };
        case '/api/session-history/log-files':
          return { settings: { filenamePattern: '{host}.log', timestamps: false, directory: '/logs' } };
        case '/api/folders/settings':
          return { folders: [] };
        case '/api/shared-sessions':
          return { sources: [] };
        case '/api/password-managers':
          return { sources: [], installed: [] };
        case '/api/workspaces':
          return { workspaces: [] };
        case '/api/scripts':
          return { scripts: [] };
        case '/api/management/requests/all':
          return { requests: [] };
        default:
          throw new Error(`unexpected read ${route}`);
      }
    }
    if (path === '/api/password-managers') check(createSchema, body, path);
    if (path === '/api/profiles') check(savedProfileSchema, body, path);
    if (/^\/api\/profiles\/[^/]+\/metadata$/.test(path)) check(metadataPatchSchema, body, path);
    if (path === '/api/scripts') check(scriptSchema, body, path);
    if (path === '/api/management/requests') check(savedRequestSchema, body, path);
    if (path === '/api/workspaces') check(workspaceSaveSchema, body, path);
    writes.push({ method, route: path, body });
    if (path === '/api/workspaces') return { ...body, isLocked: false, isStartup: false, ...stamps };
    return body ?? {};
  };
}

async function importBackup(file: string): Promise<void> {
  const document = parseTransferDocument(readFileSync(file, 'utf8'));
  const preferences = document.data.preferences as Record<string, unknown>;
  assert.deepEqual(Object.keys(preferences), [...PREFERENCE_KEYS]);
  assert.deepEqual(Object.keys(sanitizePreferences(document.data.preferences)).sort(), [...PREFERENCE_KEYS].sort());

  const writes: Array<{ method: string; route: string; body: unknown }> = [];
  const refusals: string[] = [];
  serve(emptyBackend(writes, refusals));
  const result = await restoreTransferDocument(
    document,
    { preferences: true, connections: true, tunnels: true, logging: true, workspaces: true, library: true },
    'keep',
  );
  assert.deepEqual(refusals, []);
  assert.equal(result.skipped, 0);
  const state = usePrefsStore.getState() as unknown as Record<string, unknown>;
  for (const key of PREFERENCE_KEYS) assert.deepEqual(state[key], preferences[key], key);

  const written = (method: string, route: string) =>
    writes.filter((write) => write.method === method && write.route === route).map((write) => write.body);
  assert.deepEqual(written('POST', '/api/password-managers'), document.data.passwordManagers);
  assert.deepEqual(
    written('PUT', '/api/workspaces').map((body) => (body as { id: string }).id),
    document.data.workspaces?.map((workspace) => workspace.id),
  );
  assert.equal(written('PUT', '/api/scripts').length, document.data.scripts?.length);
  assert.equal(written('PUT', '/api/management/requests').length, document.data.managementRequests?.length);
  const links = writes
    .filter((write) => write.route.endsWith('/metadata'))
    .map((write) => [write.route, (write.body as { passwordRef?: unknown }).passwordRef]);
  console.log(JSON.stringify({ result, links, startup: written('PUT', '/api/workspaces/startup') }, null, 2));
}

const [mode, file] = process.argv.slice(2);
if (mode === 'export' && file) await exportBackup(file);
else if (mode === 'import' && file) await importBackup(file);
else throw new Error('usage: export <file> | import <file>');
