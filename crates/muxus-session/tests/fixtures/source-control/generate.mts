// Writes the golden cases for source control: the scripts the TypeScript writes for a set of
// requests, and what it reads from a set of outputs. Expects the TypeScript checkout at
// MUXUS_TS (default ../muxus beside this repository); run from its server directory, with a
// scratch HOME:
//   MUXUS_TS=<checkout> node --import tsx <this file> <this directory>/golden.json
import { writeFileSync } from 'node:fs';
import path from 'node:path';

const checkout = process.env.MUXUS_TS ?? path.resolve(import.meta.dirname, '../../../../../../muxus');
const git = await import(path.join(checkout, 'server/src/source-control/git-script.ts'));

const stash = { ref: 'stash@{2}', hash: '0123456789abcdef0123456789abcdef01234567' };
const operations = ['merge', 'rebase', 'cherry-pick', 'revert', 'bisect'];
const actions: unknown[] = [
  { kind: 'stage', paths: 'all' },
  { kind: 'stage', paths: [] },
  { kind: 'stage', paths: ['a.txt', '-rf', "it's *", 'dir/', ':colon', 'ümlaut $HOME.txt'] },
  { kind: 'unstage', paths: 'all' },
  { kind: 'unstage', paths: [] },
  { kind: 'unstage', paths: ['a b.txt', 'c.txt'] },
  { kind: 'discard', tracked: 'all', untracked: 'all' },
  { kind: 'discard', tracked: [], untracked: [] },
  { kind: 'discard', tracked: ['a.txt'], untracked: [] },
  { kind: 'discard', tracked: [], untracked: ['new/', 'b c'] },
  { kind: 'discard', tracked: ['a.txt', 'b.txt'], untracked: 'all' },
  { kind: 'discard', tracked: 'all', untracked: ['x'] },
  { kind: 'commit', message: 'plain' },
  { kind: 'commit', message: 'it\'s "quoted" $(id) \`id\`\n\n# not a comment\nbody\n', all: true },
  { kind: 'commit', message: '', amend: true },
  { kind: 'commit', message: ' \n\t', all: true, amend: true, push: true },
  { kind: 'commit', message: 'and push', push: true },
  { kind: 'commit', message: 'and publish', push: true, remote: 'origin' },
  { kind: 'commit', message: 'remote without push', remote: 'origin' },
  { kind: 'undo-commit' },
  { kind: 'fetch' },
  { kind: 'pull' },
  { kind: 'push' },
  { kind: 'push', remote: 'origin' },
  { kind: 'push', remote: 'fork/one.two_three-four' },
  { kind: 'sync' },
  { kind: 'stash' },
  { kind: 'stash', untracked: true },
  { kind: 'stash', message: 'work in progress' },
  { kind: 'stash', untracked: true, message: "  it's -u  " },
  { kind: 'stash', message: '--all' },
  { kind: 'stash', untracked: false, message: '   ' },
  { kind: 'stash-apply', stash },
  { kind: 'stash-pop', stash },
  { kind: 'stash-drop', stash },
  ...operations.map((operation) => ({ kind: 'continue', operation })),
  ...operations.map((operation) => ({ kind: 'abort', operation })),
];

const folderSets: string[][] = [
  [],
  ['/srv/app'],
  ["/home/o'neil/my repo", '/srv/app', 'C:/Users/me/src', '~/x', '/tmp/a$b'],
];

const marked = (...sections: (string | string[])[]) =>
  sections.map((section) => (Array.isArray(section) ? section.join('\n') : '\n@@muxus-git:' + section)).join('\n') +
  '\n';

const fullStatus = marked(
  'begin',
  'version',
  ['git version 2.43.0'],
  'folder',
  ['/srv/app/sub'],
  'folder-root',
  ['/srv/app'],
  'repo',
  ['/srv/app'],
  'state',
  ['MERGE_HEAD', 'BISECT_LOG'],
  'status',
  [
    '# branch.oid 1234567890abcdef1234567890abcdef12345678',
    '# branch.head feature/with space',
    '# branch.upstream origin/feature/with space',
    '# branch.ab +12 -3',
    '1 M. N... 100644 100644 100644 aaa bbb src/a.ts',
    '1 MM N... 100644 100644 100644 aaa bbb src/both.ts',
    '1 .D N... 100644 100644 000000 aaa aaa gone.txt',
    '1 A. N... 000000 100644 100644 aaa aaa image.png',
    '1 .T N... 100644 100644 120000 aaa aaa link',
    '1 .M SC.. 160000 160000 160000 aaa aaa vendor/lib',
    '2 R. N... 100644 100644 100644 aaa aaa R100 new name.txt\told name.txt',
    '2 C. N... 100644 100644 100644 aaa aaa C75 copy.txt\tsource.txt',
    '2 .R N... 100644 100644 100644 aaa aaa R100 later.txt\tearlier.txt',
    '2 R. N... 100644 100644 100644 aaa aaa R100 no-tab',
    'u UU N... 100644 100644 100644 100644 a b c conflict.txt',
    'u AA N... 100644 100644 100644 100644 a b c both added.txt',
    'u XY N... 100644 100644 100644 100644 a b c odd.txt',
    '? "quote\\"d \\303\\274.txt"',
    '? build/',
    '! ignored.txt',
    '1 short',
  ],
  'numstat-staged',
  ['3\t1\tsrc/a.ts', '1\t0\tsrc/both.ts', '-\t-\timage.png', '5\t0\tnew name.txt', 'garbage'],
  'numstat',
  ['2\t2\tsrc/both.ts', '0\t7\tgone.txt', '1\t1\tvendor/lib'],
  'stashes',
  [
    'stash@{0}\t0123456789abcdef0123456789abcdef01234567\t1700000100\tWIP on main: abc1234 subject',
    'stash@{1}\tfedcba9876543210fedcba9876543210fedcba98\tnot-a-time\tOn main: with\ta tab',
    'stash@{2}\tnothex\t1\tskipped',
    '\tabcdef1\t1\tno ref',
  ],
  'log',
  [
    '1234567890abcdef1234567890abcdef12345678\t1234567\t1700000000\tSome One\tHEAD -> main, origin/main, tag: v1.0\tsubject with\ta tab',
    'abcdef1234567890abcdef1234567890abcdef12\tabcdef1\t1699990000\t\t\t',
    'abcdef1',
    'not a commit\tx\t1\ty\t\tz',
  ],
  'remotes',
  [
    'origin\thttps://user:token@github.com/a/b.git (fetch)',
    'origin\thttps://user:token@github.com/a/b.git (push)',
    'fork\tgit@github.com:me/b.git (fetch)',
    'local\t/srv/git/b (fetch).git (fetch)',
    'bad name\thttps://example.com/x.git (fetch)',
  ],
  'folder',
  ['/srv/app'],
  'folder-root',
  ['/srv/app'],
  'folder',
  ['/srv/projects'],
  'folder-root',
  ['/srv/projects/one'],
  'repo',
  ['/srv/projects/one'],
  'state',
  ['rebase-merge', 'MERGE_HEAD'],
  'status',
  ['# branch.oid (initial)', '# branch.head main'],
  'numstat-staged',
  'numstat',
  'stashes',
  'log',
  'remotes',
  'folder-root',
  ['/srv/app'],
  'children-truncated',
  'folder',
  ['/srv/refused'],
  'folder-error',
  ["fatal: detected dubious ownership in repository at '/srv/refused'", 'To add an exception for this directory, call:', '', '\tgit config --global --add safe.directory /srv/refused'],
  'folder',
  ['/tmp'],
  'folder-error',
  ['fatal: not a git repository (or any of the parent directories): .git'],
  'folder',
  ['/srv/missing'],
  'folder-error',
  ['The folder cannot be opened.'],
  'end',
);

const statusOutputs: string[] = [
  fullStatus,
  fullStatus.replace(/\n/g, '\r\n'),
  'Welcome!\n\n@@muxus-git:begin\n\n@@muxus-git:no-git\n\n@@muxus-git:end\n',
  '% Unknown command',
  '',
  marked('begin', 'version', ['git version '], 'end'),
  marked('begin', 'version', ['1.8.3.1'], 'repo', ['/no/folder'], 'status', ['? a'], 'end'),
  marked('begin', 'folder', [], 'repo', [], 'folder-root', [], 'end'),
  // Changes only, as the count on the rail reads them.
  marked('begin', 'version', ['git version 2.39.5'], 'folder', ['/srv/app'], 'folder-root', ['/srv/app'], 'repo', ['/srv/app'], 'status', ['1 .M N... 100644 100644 100644 aaa bbb a.txt', '? new.txt'], 'end'),
  '@@muxus-git:begin\n@@muxus-git:NotAMarker\n@@muxus-git:folder \n/srv/trailing space\n@@muxus-git:folder-error\nerror:   spaced out  \nwarning: second line\n',
];

const actionOutputs: [string, string][] = [
  [marked('begin', 'action-exit', ['0'], 'action-output', ['|'], 'version', ['git version 2.43.0'], 'end'), 'timed out'],
  [marked('begin', 'action-exit', ['1'], 'action-output', ['|error: something', '|@@muxus-git:repo', '|/fake', 'not behind a bar', '|  '], 'end'), 'timed out'],
  [marked('begin', 'action-exit', ['128'], 'action-output', ['|fatal: no'], 'version', ['git version 2.43.0']), 'timed out'],
  ['\n@@muxus-git:begin\n', 'timed out'],
  ['\n@@muxus-git:begin\n\n@@muxus-git:action-output\n|Enumerating objects\n|\n', 'timed out'],
  ['\n@@muxus-git:begin\n\n@@muxus-git:action-output\n|\n', 'timed out'],
  ['\n@@muxus-git:begin\n\n@@muxus-git:action-gone\n', 'timed out'],
  ['\n@@muxus-git:begin\n\n@@muxus-git:no-git\n', 'timed out'],
  ['nothing at all', 'timed out'],
  [marked('begin', 'action-exit', [''], 'action-output', ['|x'], 'end'), 'timed out'],
  [marked('begin', 'action-exit', ['zero'], 'action-output', ['|x'], 'end'), 'timed out'],
  [marked('begin', 'action-exit', [' 0 '], 'end'), 'timed out'],
  [marked('begin', 'action-exit', ['1'], 'action-exit', ['0'], 'action-output', ['|first'], 'action-output', ['|last'], 'end'), 'timed out'],
];

const commitOutputs: [string, string][] = [
  [
    marked(
      'begin',
      'meta',
      ['1234567890abcdef1234567890abcdef12345678\t1700000000\tSome One\tfedcba9876543210fedcba9876543210fedcba98 abcdef1234567890abcdef1234567890abcdef12'],
      'parent',
      ['fedcba9876543210fedcba9876543210fedcba98'],
      'files',
      ['M\ta.txt', 'A\timage.png', 'R087\told name.txt\tnew name.txt', 'C100\tsource.txt\tcopy.txt', 'D\t"quote\\"d.txt"', 'T\tlink', 'X\tunknown', 'R100\tonly-one', 'M'],
      'numstat',
      ['2\t1\ta.txt', '-\t-\timage.png', '9\t9\tnew name.txt', '0\t3\t"quote\\"d.txt"'],
      'message',
      ['', '', 'Subject line', '', 'Body, with a trailing blank.', '  ', ''],
      'end',
    ),
    '1234567',
  ],
  [marked('begin', 'meta', ['1234567890abcdef1234567890abcdef12345678\tnope'], 'files', 'numstat', 'message', 'end'), '1234567'],
  [marked('begin', 'meta', 'files', 'message', 'end'), 'abcdef1'],
  [marked('begin', 'gone'), 'abcdef1'],
  ['no markers', 'abcdef1'],
];

const fileOutputs: Buffer[] = [
  Buffer.from('banner\n\n@@muxus-git:begin\n\n@@muxus-git:size\n8\n\n@@muxus-git:content\nlüne\n\n@@muxus-git:content\nagain\n'),
  Buffer.concat([Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\n4\n\n@@muxus-git:content\n'), Buffer.from([0xff, 0xfe, 0x41, 0x0a])]),
  Buffer.concat([Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\n4\n\n@@muxus-git:content\n'), Buffer.from([0x61, 0x00, 0x62, 0x0a])]),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\n0\n\n@@muxus-git:content\n'),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:missing\n'),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\n8388609\n'),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\n8388608\n'),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:size\nmany\n'),
  Buffer.from('\n@@muxus-git:begin\n'),
  Buffer.from('\n@@muxus-git:begin\n\n@@muxus-git:gone\n'),
  Buffer.from('nothing'),
  Buffer.from('@@muxus-git:begin\n@@muxus-git:content\nno line before the marker\n'),
];

const quotedPaths = ['plain.txt', '"tab\\there.txt"', '"\\303\\274mlaut.txt"', '"back\\\\slash"', '""', '"', '"odd\\q"', '"\\777"', '"a\\12"', '"\\a\\b\\t\\n\\v\\f\\r\\"\\\\"', '"unterminated', '"trailing\\"'];

const remoteUrls = ['https://user:token@github.com/a/b.git', 'git@github.com:a/b.git', 'ssh://git@example.com:2222/a.git', 'HTTPS://User@Example.com/a.git', 'https://example.com/a@b.git', '/srv/git/a.git', 'file:///srv/git/a.git', 'https://@example.com/x'];

type Throwing<T> = { ok: T } | { error: string };
function attempt<T>(run: () => T): Throwing<T> {
  try {
    return { ok: JSON.parse(JSON.stringify(run())) };
  } catch (error) {
    return { error: (error as Error).message };
  }
}

const versions = [
  { kind: 'rev', rev: '' },
  { kind: 'rev', rev: 'HEAD' },
  { kind: 'rev', rev: '0123abc^1' },
  { kind: 'worktree' },
];

const golden = {
  limits: {
    maxListedChanges: git.MAX_LISTED_CHANGES,
    maxCountedChanges: git.MAX_COUNTED_CHANGES,
    maxChildRepositories: git.MAX_CHILD_REPOSITORIES,
  },
  statusScripts: folderSets.flatMap((folders) =>
    [false, true].map((changesOnly) => ({ folders, changesOnly, script: git.gitStatusScript(folders, changesOnly) })),
  ),
  actionCommands: actions.map((action) => ({ action, commands: git.actionCommands(action) })),
  // Every action's commands are above; a few whole scripts show what is around them.
  actionScripts: [0, 13, 23, 30].map((at, index) => {
    const action = actions[at];
    const root = index % 2 === 0 ? '/srv/app' : "/home/o'neil/my repo";
    const folders = folderSets[index % folderSets.length]!;
    return { root, action, folders, script: git.gitActionScript(root, action, folders) };
  }),
  fileScripts: versions.flatMap((version) =>
    [
      ['/srv/app', 'src/a.ts'],
      ["/home/o'neil/my repo", "dir/it's a file.txt"],
    ].map(([root, file]) => ({ root, path: file, version, script: git.gitFileScript(root, file, version) })),
  ),
  commitScripts: [
    ['/srv/app', '0123abc'],
    ["/home/o'neil/my repo", '1234567890abcdef1234567890abcdef12345678'],
  ].map(([root, hash]) => ({ root, hash, script: git.gitCommitScript(root, hash) })),
  statuses: statusOutputs.map((output) => ({ output, status: JSON.parse(JSON.stringify(git.parseGitStatus(output))) })),
  actionResults: actionOutputs.map(([output, timeoutMessage]) => ({
    output,
    timeoutMessage,
    result: JSON.parse(JSON.stringify(git.parseGitAction(output, timeoutMessage))),
  })),
  commits: commitOutputs.map(([output, hash]) => ({ output, hash, result: attempt(() => git.parseGitCommit(output, hash)) })),
  files: fileOutputs.map((output) => ({
    output: output.toString('base64'),
    result: attempt(() => git.parseGitFile(output)),
  })),
  quotedPaths: quotedPaths.map((quoted) => ({ quoted, path: git.unquoteGitPath(quoted) })),
  remoteUrls: remoteUrls.map((url) => ({ url, shown: git.redactRemoteUrl(url) })),
};

writeFileSync(process.argv[2]!, JSON.stringify(golden, null, 1) + '\n');
