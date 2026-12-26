// Writes golden.json: what client/src/source-control.ts of Muxus v0.18.0 answers for the cases
// below, which the Rust port must answer too. Run from the upstream checkout's server folder:
//   LANG=en_US.UTF-8 MUXUS_TS=<upstream checkout> node --import tsx generate.mts golden.json
import { writeFileSync } from 'node:fs';

const root = process.env.MUXUS_TS;
if (!root) throw new Error('MUXUS_TS is not set');
const m = await import(root + '/client/src/source-control.ts');

const NOW = Date.UTC(2026, 0, 10, 12, 0, 0);
const DAY = 86400;
const ages = [
  -100, 0, 30, 59, 60, 61, 119, 120, 3599, 3600, 7199, 7200, DAY - 1, DAY, 2 * DAY, 6 * DAY, 7 * DAY,
  13 * DAY, 14 * DAY, 29 * DAY, 30 * DAY, 59 * DAY, 60 * DAY, 364 * DAY, 365 * DAY, 729 * DAY, 730 * DAY,
  20 * 365 * DAY,
];

const areas = ['staged', 'unstaged', 'untracked', 'conflict'];
const kinds = ['modified', 'added', 'deleted', 'renamed', 'copied', 'type-changed', 'untracked', 'conflict'];
const changes = [];
for (const area of areas) {
  for (const kind of kinds) {
    changes.push({ path: 'src/deep/a.ts', area, kind });
  }
}
changes.push(
  { path: 'b.ts', origPath: 'old/a.ts', area: 'staged', kind: 'renamed', additions: 3, deletions: 1 },
  { path: 'c.ts', area: 'conflict', kind: 'conflict', conflict: 'both modified' },
  { path: 'build/', area: 'untracked', kind: 'untracked' },
  { path: 'vendor/lib', area: 'unstaged', kind: 'modified', submodule: true },
  { path: 'image.png', area: 'unstaged', kind: 'modified', binary: true },
  { path: 'ünï "q"\\x.txt', area: 'unstaged', kind: 'modified', additions: 0, deletions: 7 },
);

const targets = [{ kind: 'local' }, { kind: 'ssh', connId: 'conn-1' }];
const discardSets = [
  [changes[8]],
  [changes[10]],
  [{ path: 'new.txt', area: 'untracked', kind: 'untracked' }],
  [changes[34]],
  [changes[8], { path: 'new.txt', area: 'untracked', kind: 'untracked' }, changes[34]],
  [changes[8], changes[9]],
  [changes[8], { path: 'new.txt', area: 'untracked', kind: 'untracked' }],
  [{ path: 'new.txt', area: 'untracked', kind: 'untracked' }, changes[34]],
  [changes[32], changes[8]],
];
const operations = [undefined, 'merge', 'rebase', 'cherry-pick', 'revert', 'bisect'];
const planSets = [
  [],
  [changes[0]],
  [changes[8]],
  [changes[0], changes[8]],
  [changes[33]],
  [changes[0], changes[33]],
  [{ path: 'new.txt', area: 'untracked', kind: 'untracked' }],
];
const heads = [
  {},
  { oid: 'abc' },
  { branch: 'feat' },
  { branch: 'main', upstream: 'origin/main' },
  { branch: 'main', upstream: 'origin/main', ahead: 2, behind: 0 },
  { branch: 'main', upstream: 'origin/main', ahead: 1, behind: 0 },
  { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 1 },
  { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 5 },
  { branch: 'main', upstream: 'origin/main', ahead: 1, behind: 1 },
  { branch: 'main', upstream: 'origin/main', ahead: 3, behind: 2 },
];
const stash = { ref: 'stash@{0}', hash: 'a'.repeat(40) };
const actions = [
  { kind: 'stage', paths: ['a'] },
  { kind: 'unstage', paths: 'all' },
  { kind: 'discard', tracked: ['a'], untracked: [] },
  { kind: 'commit', message: 'm' },
  { kind: 'commit', message: 'm', all: true, push: true },
  { kind: 'commit', message: 'm', push: true, remote: 'origin' },
  { kind: 'undo-commit' },
  { kind: 'fetch' },
  { kind: 'pull' },
  { kind: 'push' },
  { kind: 'push', remote: 'origin' },
  { kind: 'sync' },
  { kind: 'stash' },
  { kind: 'stash', untracked: true, message: 'wip' },
  { kind: 'stash-apply', stash },
  { kind: 'stash-pop', stash },
  { kind: 'stash-drop', stash },
  { kind: 'continue', operation: 'rebase' },
  { kind: 'abort', operation: 'merge' },
];
const outputs = [
  '',
  'To github.com:me/repo.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs\nhint: Updates were rejected',
  'hint: something\nnothing to commit, working tree clean',
  'FATAL:   not a git repository\n',
  'hint: only\nHint: hints',
  '  Error: spaced  \r\nfatal: second',
  'warning: LF will be replaced\nerror:no space',
];
const paths = ['src/deep/a.ts', 'build/', 'a', '', '/', 'a/b/', 'x//y'];
const joins = [
  ['/srv/app', 'src/a.ts', false],
  ['C:/repo', 'src/a.ts', true],
  ['C:\\repo\\', 'dir/', true],
  ['/srv/app//', 'build/', false],
  ['/', 'a', false],
];
const remoteSets = [
  [{ upstream: 'origin/main' }, [{ name: 'Kentrow', url: 'k' }, { name: 'origin', url: 'o' }]],
  [{ upstream: 'Kentrow/fix/deploy' }, [{ name: 'Kentrow', url: 'k' }, { name: 'origin', url: 'o' }]],
  [{ upstream: 'team/fork/main' }, [{ name: 'team', url: 't' }, { name: 'origin', url: 'o' }, { name: 'team/fork', url: 'n' }]],
  [{}, [{ name: 'Kentrow', url: 'k' }, { name: 'origin', url: 'o' }]],
  [{}, [{ name: 'Kentrow', url: 'k' }]],
  [{}, []],
  [{ upstream: 'gone/main' }, [{ name: 'b', url: 'b' }, { name: 'a', url: 'a' }]],
];
const sorted = [
  { path: 'z.txt', area: 'untracked', kind: 'untracked' },
  { path: 'b.txt', area: 'unstaged', kind: 'modified' },
  { path: 'B2.txt', area: 'unstaged', kind: 'modified' },
  { path: 'a.txt', area: 'staged', kind: 'modified' },
  { path: 'ä.txt', area: 'unstaged', kind: 'modified' },
  { path: 'c.txt', area: 'conflict', kind: 'conflict' },
  { path: 'src/z.ts', area: 'unstaged', kind: 'modified' },
  { path: 'src/a.ts', area: 'staged', kind: 'added' },
  { path: '.env', area: 'untracked', kind: 'untracked' },
  { path: '_x', area: 'unstaged', kind: 'modified' },
];
const tab = (id, patch) => ({ id, title: id, status: 'connected', ...patch });
const tabs = [
  [tab('a', { profile: { kind: 'ssh', target: 'web-01' }, connId: 'conn1', terminalCwd: '/srv/app', sftpPlace: { path: '/etc' } }), false],
  [tab('b', { profile: { kind: 'local' }, terminalCwd: '/home/me', sftpPlace: { path: '/home/me' } }), false],
  [tab('c', { profile: { kind: 'local' } }), false],
  [tab('d', { profile: { kind: 'ssh', target: 'web-01' }, connId: 'conn1', status: 'connecting', terminalCwd: '/srv' }), false],
  [tab('e', { profile: { kind: 'ssh', target: 'web-01' } }), false],
  [tab('f', { profile: null, terminalCwd: '/x' }), false],
  [tab('g', { profile: { kind: 'local' }, sftpPlace: { path: '/C:/Users/me/repo' } }), true],
  [tab('h', { profile: { kind: 'local' }, terminalCwd: 'C:\\Users\\me', sftpPlace: { path: '/C:/Users/me' } }), true],
  [tab('i', { profile: { kind: 'local' }, terminalCwd: 'C:\\Users\\me', sftpPlace: { path: '/' } }), true],
  [tab('j', { profile: { kind: 'local' }, terminalCwd: '', sftpPlace: { path: '' } }), false],
  [tab('k', { profile: { kind: 'ssh', target: 'admin@10.0.0.7:2222' }, connId: 'c2', terminalCwd: '/a', sftpPlace: { path: '/a' } }), true],
  [tab('l', { profile: { kind: 'rdp', host: 'h' }, connId: 'c3', terminalCwd: '/a' }), false],
];

const golden = {
  now: NOW,
  commitAge: ages.map((elapsed) => [NOW / 1000 - elapsed, m.commitAge(NOW / 1000 - elapsed, NOW)]),
  changes: changes.map((change) => ({
    change,
    letter: m.changeLetter(change),
    description: m.changeDescription(change),
    color: m.changeColor(change.kind),
    canDiff: m.canDiff(change),
    canStage: m.canStage(change),
    canUnstage: m.canUnstage(change),
    canDiscard: m.canDiscard(change),
    working: m.workingDiff(change),
    commit: m.commitDiff(change, 'abcdef1234567890', '1234567890abcdef'),
    root: m.commitDiff(change, 'abcdef1234567890', undefined),
    tabs: targets.map((target) => {
      const diff = { target, root: '/srv/"app"', request: m.workingDiff(change) };
      const path = m.diffTabPath(diff);
      return { target, path, file: m.diffTabFile(m.parseDiffTabPath(path)) };
    }),
  })),
  changePaths: m.changePaths(changes),
  discardAll: m.discardAction(changes),
  counts: { files: m.changedFileCount({ changes }), totals: m.lineTotals({ changes }) ?? null },
  discard: discardSets.map((set) => ({ changes: set, action: m.discardAction(set), question: m.discardQuestion(set) })),
  commitPlans: planSets.flatMap((set) =>
    operations.flatMap((operation) =>
      ['', '  \n', 'msg'].map((message) => ({
        changes: set,
        operation: operation ?? null,
        message,
        plan: m.commitPlan({ changes: set, operation }, message),
      })),
    ),
  ),
  syncPlans: heads.flatMap((head) =>
    [undefined, 'origin'].map((remote) => ({
      head,
      remote: remote ?? null,
      plan: m.syncPlan({ head, remotes: [] }, remote) ?? null,
    })),
  ),
  actions: actions.map((action) => ({
    action,
    progress: m.actionProgress(action) ?? null,
    failure: m.actionFailure(action),
    success: [m.actionSuccess(action, undefined) ?? null, m.actionSuccess(action, 'main') ?? null],
  })),
  operations: operations.filter(Boolean).map((operation) => ({
    operation,
    label: m.operationLabel(operation),
    actions: m.operationActions(operation),
  })),
  outputs: outputs.map((output) => [output, m.gitOutputSummary(output)]),
  split: paths.map((path) => [path, m.splitChangePath(path)]),
  joins: joins.map(([base, path, windows]) => [base, path, windows, m.repositoryFilePath(base, path, windows)]),
  remotes: remoteSets.map(([head, remotes]) => ({ head, remotes, preferred: m.preferredRemote({ head, remotes })?.name ?? null })),
  groups: { changes: sorted, groups: m.changeGroups({ changes: sorted }).map((group) => [group.id, group.label, group.changes.map((change) => change.path)]) },
  scopes: tabs.map(([t, windows]) => ({ tab: t, windows, scope: m.sessionScope(t, windows) ?? null })),
};
writeFileSync(process.argv[2], JSON.stringify(golden) + '\n');
