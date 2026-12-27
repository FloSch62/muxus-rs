// Monaco's own diff as the oracle for the diff of the comparison views
// (crates/muxus-app/src/features/compare/monaco_diff).
//
//   node hack/monaco-diff-golden.mjs MONACO_EDITOR [--scratch DIR] [--case N]
//                                    [--out DIR] [--seed N] [--generated EDITED,LONG,SMALL]
//
// MONACO_EDITOR is the folder of the monaco-editor package Muxus ships (0.58.0 in v0.18.0:
// ../muxus/node_modules/.pnpm/monaco-editor@0.58.0/node_modules/monaco-editor). Its ESM sources
// import each other with relative paths and run in node once a copy of them lies beside a
// package.json that says "type": "module". The copy goes to DIR (kept, and used again when it is
// there) or to a folder under the system's temporary folder that is removed at the end.
//
// Nothing of the diff is written again here. Two texts are given to the diff editor's own view
// model (DiffEditorViewModel), which asks WorkerBasedDocumentDiffProvider, which asks the editor
// worker's $computeDiff (DefaultLinesDiffComputer) through EditorWorkerService.computeDiff; what
// the view model then holds in diff.mappings is what the fixtures record, with the stretches
// UnchangedRegion.fromDiffs folds away for a minimum of 5 lines and a context of 3 (what Muxus
// sets) and for Monaco's defaults of 3 and 3. Only the text models are stand-ins: they hand out
// the lines they were given, so a line may hold a carriage return a real model would split at.
//
// It writes, the same bytes every time, into the port's fixtures folder:
//   cases.json      the cases written out below and the texts of the comparison scenes
//                   (crates/muxus-app/examples/scenes/texts), with Monaco's result in full, for
//                   ignoreTrimWhitespace off and on;
//   generated.json  some thousand generated pairs of texts as digests of the texts and of the
//                   results. The texts are made from the corpus below by a generator that
//                   computes with whole numbers only; the Rust tests hold the same generator
//                   (monaco_diff/tests.rs), so the file needs the corpus and no texts.
// With --case N it writes nothing and prints generated case N in full: its texts and Monaco's
// results, to compare with what a failing test printed.
//
// For a longer run than the one that is checked in, --out, --seed and --generated write other
// and more cases somewhere else (--generated 40000,100,5520 --seed 7 --out DIR), and the test
// reads that file instead of its own when MUXUS_MONACO_DIFF_GENERATED names it:
//   MUXUS_MONACO_DIFF_GENERATED=DIR/generated.json hack/cargo-gate.sh test -p muxus-app --lib -- monaco_diff
//
// Monaco checks its results as it goes, and a check that fails changes nothing of what its
// editor shows. Such results are fixtures like the others; the run names them at its end (the
// last six of the cases written out are there for that).
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const usage = 'usage: node hack/monaco-diff-golden.mjs MONACO_EDITOR [--scratch DIR] [--case N] [--out DIR] [--seed N] [--generated EDITED,LONG,SMALL]';
const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, '..');
const args = process.argv.slice(2);
let packageDir;
let scratch;
let onlyCase;
let fixtures = join(repository, 'crates', 'muxus-app', 'src', 'features', 'compare', 'monaco_diff', 'fixtures');
// What the generated texts start from, and how many there are of each kind: texts of 1 to 400
// lines with a few edits; texts of 2000 lines and more, which Monaco aligns with the Myers
// algorithm; and letters and short lines of small alphabets in sizes around the places where
// that algorithm's arrays grow.
let seed = 0x20261227;
let families = [3000, 24, 552];
while (args.length > 0) {
  const arg = args.shift();
  if (arg === '--scratch') scratch = args.shift();
  else if (arg === '--case') onlyCase = Number(args.shift());
  else if (arg === '--out') fixtures = resolve(args.shift() ?? '');
  else if (arg === '--seed') seed = Number(args.shift());
  else if (arg === '--generated') families = (args.shift() ?? '').split(',').map(Number);
  else if (!packageDir && !arg.startsWith('--')) packageDir = arg;
  else packageDir = undefined, args.length = 0;
}
const whole = (value) => Number.isInteger(value) && value >= 0;
if (!packageDir || (onlyCase !== undefined && !whole(onlyCase)) || !whole(seed) || seed > 0xffffffff || families.length !== 3 || !families.every(whole)) {
  console.error(usage);
  process.exit(2);
}
const [EDITED, LONG, SMALL] = families;
const scenes = join(repository, 'crates', 'muxus-app', 'examples', 'scenes', 'texts');

// ---- The texts ------------------------------------------------------------------------------

// What the generated texts are made of: lines as they stand in configuration, code and prose.
const CORPUS = [
  // A compose file.
  `# Edge stack for the lab
services:
  proxy:
    image: traefik:v3.1
    restart: unless-stopped
    command:
      - --providers.docker=true
      - --entrypoints.web.address=:80
      - --entrypoints.websecure.address=:443
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - ./letsencrypt:/letsencrypt
    networks:
      - edge

  api:
    image: registry.example.net/lab/api:1.14.2
    restart: unless-stopped
    environment:
      DATABASE_URL: postgres://api:secret@db:5432/api
      LOG_LEVEL: info
      REQUEST_TIMEOUT: 10s
      MAX_RETRIES: "3"
    depends_on:
      db:
        condition: service_healthy
    healthcheck:
      test: ["CMD", "curl", "-f", "http://localhost:8080/healthz"]
      interval: 30s
      timeout: 5s
      retries: 3
    networks:
      - edge
      - internal

  db:
    image: postgres:16-alpine
    restart: unless-stopped
    environment:
      POSTGRES_USER: api
      POSTGRES_PASSWORD: secret
      POSTGRES_DB: api
    volumes:
      - pgdata:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U api"]
      interval: 10s
      timeout: 3s
      retries: 5
    networks:
      - internal

networks:
  edge:
  internal:
    internal: true

volumes:
  pgdata:`,
  // The configuration of a router.
  `!
version 17.9
service timestamps debug datetime msec
service timestamps log datetime msec
service password-encryption
!
hostname core-rtr-01
!
boot-start-marker
boot-end-marker
!
vrf definition MGMT
 !
 address-family ipv4
 exit-address-family
!
no aaa new-model
ip domain name lab.example.net
ip name-server 10.0.0.53 10.0.1.53
!
interface Loopback0
 description Router ID
 ip address 10.255.0.1 255.255.255.255
!
interface GigabitEthernet0/0/0
 description Uplink to dist-sw-01 Gi1/0/48
 ip address 10.10.0.1 255.255.255.252
 ip ospf network point-to-point
 negotiation auto
 no shutdown
!
interface GigabitEthernet0/0/1
 description Uplink to dist-sw-02 Gi1/0/48
 ip address 10.10.0.5 255.255.255.252
 ip ospf network point-to-point
 negotiation auto
 no shutdown
!
interface GigabitEthernet0/0/2
 description Spare
 no ip address
 shutdown
!
interface GigabitEthernet0
 vrf forwarding MGMT
 ip address 192.168.100.11 255.255.255.0
 negotiation auto
!
router ospf 1
 router-id 10.255.0.1
 passive-interface default
 no passive-interface GigabitEthernet0/0/0
 no passive-interface GigabitEthernet0/0/1
 network 10.10.0.0 0.0.0.7 area 0
 network 10.255.0.1 0.0.0.0 area 0
!
router bgp 65010
 bgp router-id 10.255.0.1
 bgp log-neighbor-changes
 neighbor 10.255.0.2 remote-as 65010
 neighbor 10.255.0.2 update-source Loopback0
 neighbor 203.0.113.1 remote-as 64496
 neighbor 203.0.113.1 description Transit A
 !
 address-family ipv4
  network 198.51.100.0 mask 255.255.255.0
  neighbor 10.255.0.2 activate
  neighbor 203.0.113.1 activate
  neighbor 203.0.113.1 prefix-list TRANSIT-OUT out
 exit-address-family
!
ip prefix-list TRANSIT-OUT seq 5 permit 198.51.100.0/24
ip prefix-list TRANSIT-OUT seq 10 deny 0.0.0.0/0 le 32
!
ip access-list extended MGMT-IN
 10 permit tcp 192.168.100.0 0.0.0.255 any eq 22
 20 permit icmp 192.168.100.0 0.0.0.255 any
 30 deny ip any any log
!
line con 0
 exec-timeout 15 0
 logging synchronous
line vty 0 4
 access-class MGMT-IN in vrf-also
 transport input ssh
!
ntp server 10.0.0.123 prefer
ntp server 10.0.1.123
!
end`,
  // Rust.
  `use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a session may stay idle before it is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: u64,
    pub host: String,
    pub port: u16,
    last_seen: Instant,
}

impl Session {
    pub fn new(id: u64, host: impl Into<String>, port: u16) -> Self {
        Self {
            id,
            host: host.into(),
            port,
            last_seen: Instant::now(),
        }
    }

    pub fn touch(&mut self) {
        self.last_seen = Instant::now();
    }

    pub fn is_idle(&self, now: Instant) -> bool {
        now.duration_since(self.last_seen) > IDLE_TIMEOUT
    }
}

#[derive(Default)]
pub struct SessionTable {
    sessions: HashMap<u64, Session>,
    next_id: u64,
}

impl SessionTable {
    pub fn open(&mut self, host: &str, port: u16) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.sessions.insert(id, Session::new(id, host, port));
        id
    }

    pub fn close(&mut self, id: u64) -> Option<Session> {
        self.sessions.remove(&id)
    }

    /// Closes the sessions nobody used for a while and returns how many there were.
    pub fn sweep(&mut self, now: Instant) -> usize {
        let before = self.sessions.len();
        self.sessions.retain(|_, session| !session.is_idle(now));
        before - self.sessions.len()
    }

    pub fn by_host<'a>(&'a self, host: &'a str) -> impl Iterator<Item = &'a Session> + 'a {
        self.sessions
            .values()
            .filter(move |session| session.host == host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_session_is_gone() {
        let mut table = SessionTable::default();
        let id = table.open("core-rtr-01", 22);
        assert!(table.close(id).is_some());
        assert!(table.close(id).is_none());
    }

    #[test]
    fn sessions_of_a_host_are_found() {
        let mut table = SessionTable::default();
        table.open("core-rtr-01", 22);
        table.open("core-rtr-02", 22);
        table.open("core-rtr-01", 830);
        assert_eq!(table.by_host("core-rtr-01").count(), 2);
    }
}`,
  // TypeScript.
  `import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { HostRecord, SessionStatus } from '../shared/types';
import { fetchHosts, openSession } from '../api/client';

interface UseHostsOptions {
  refreshIntervalMs?: number;
  includeArchived?: boolean;
}

const DEFAULT_REFRESH_INTERVAL_MS = 15_000;

export function useHosts({ refreshIntervalMs = DEFAULT_REFRESH_INTERVAL_MS, includeArchived = false }: UseHostsOptions = {}) {
  const [hosts, setHosts] = useState<HostRecord[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const requestId = useRef(0);

  const reload = useCallback(async () => {
    const currentRequest = ++requestId.current;
    try {
      const nextHosts = await fetchHosts({ includeArchived });
      if (currentRequest !== requestId.current) {
        return;
      }
      setHosts(nextHosts);
      setError(null);
    } catch (cause) {
      if (currentRequest === requestId.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (currentRequest === requestId.current) {
        setIsLoading(false);
      }
    }
  }, [includeArchived]);

  useEffect(() => {
    void reload();
    const timer = window.setInterval(() => void reload(), refreshIntervalMs);
    return () => window.clearInterval(timer);
  }, [reload, refreshIntervalMs]);

  const hostsByFolder = useMemo(() => {
    const grouped = new Map<string, HostRecord[]>();
    for (const host of hosts) {
      const folder = host.folder ?? '';
      const list = grouped.get(folder) ?? [];
      list.push(host);
      grouped.set(folder, list);
    }
    return grouped;
  }, [hosts]);

  return { hosts, hostsByFolder, error, isLoading, reload };
}

export async function connect(host: HostRecord, onStatus: (status: SessionStatus) => void): Promise<string> {
  onStatus({ kind: 'connecting', hostId: host.id });
  const session = await openSession(host.id, { cols: 120, rows: 32 });
  onStatus({ kind: 'connected', hostId: host.id, sessionId: session.id });
  return session.id;
}

export function formatLatency(milliseconds: number | undefined): string {
  if (milliseconds === undefined) {
    return '–';
  }
  if (milliseconds < 1) {
    return '<1 ms';
  }
  return milliseconds < 1000 ? Math.round(milliseconds) + ' ms' : (milliseconds / 1000).toFixed(1) + ' s';
}`,
  // JSON.
  `{
  "name": "lab-inventory",
  "version": "2.3.0",
  "private": true,
  "sites": [
    {
      "id": "fra1",
      "city": "Frankfurt am Main",
      "contact": "noc-fra@example.net",
      "devices": [
        { "name": "core-rtr-01", "role": "core", "address": "10.255.0.1", "ports": 24 },
        { "name": "core-rtr-02", "role": "core", "address": "10.255.0.2", "ports": 24 },
        { "name": "dist-sw-01", "role": "distribution", "address": "10.255.1.1", "ports": 48 }
      ]
    },
    {
      "id": "zrh2",
      "city": "Zürich",
      "contact": "noc-zrh@example.net",
      "devices": [
        { "name": "edge-fw-01", "role": "firewall", "address": "10.254.0.1", "ports": 8 },
        { "name": "acc-sw-07", "role": "access", "address": "10.254.2.7", "ports": 48 }
      ]
    }
  ],
  "defaults": {
    "username": "netops",
    "port": 22,
    "keepAliveSeconds": 30,
    "retry": { "attempts": 3, "backoffMs": [250, 1000, 4000] },
    "tags": ["lab", "managed"]
  },
  "notes": null
}`,
  // Prose with long lines and letters that are not ASCII.
  `# Moving the lab to the new racks

The move is planned for the second weekend of March. Nothing in this note is final until the facilities team has confirmed the power budget for row C, which they promised for Thursday.

## What has to happen before

- Label every cable at both ends. The last move cost us half a day because two uplinks looked alike and nobody had written down which was which.
- Export the running configuration of every device and keep the copies somewhere that does not depend on the lab itself.
- Tell the people who use the lab remotely; a short mail is enough, but it has to go out a week ahead, not the evening before.

## The order of things

1. Friday, 18:00 – freeze changes. From here on nobody touches a configuration without saying so in the channel.
2. Saturday, 08:00 – power down the access layer first, then distribution, then the two core routers. Take photos of the front and the back of each rack before anything is unplugged.
3. Saturday, afternoon – everything goes into the new racks in the same order, bottom to top, heavy things low.
4. Sunday – bring the core up, check that OSPF and BGP sessions come back, and only then power the rest.

If the core does not come back within an hour, we stop and put the old cabling plan back; a half-working lab on Monday is worse than a late one.

## Open questions

Who has the key to the cage on a weekend? Jürgen says the porter does, Zoë thinks it is with security, and the wiki page (« Accès au bâtiment ») has not been touched since 2021. Someone should simply ask. 🙂

The coffee machine moves too – 引越しの日にコーヒーがないと誰も働かない, as Kenji put it.`,
  // A shell script, indented with tabs.
  `#!/usr/bin/env bash
# Backs up the configuration of every device named in hosts.txt.
set -euo pipefail

backup_dir="/var/backups/lab/$(date +%Y-%m-%d)"
hosts_file="$(dirname "$0")/hosts.txt"
ssh_options=(-o BatchMode=yes -o ConnectTimeout=10)

usage() {
\techo "usage: $0 [-n] [-d DIR]" >&2
\techo "  -n      say what would be done, do nothing" >&2
\techo "  -d DIR  where the copies go (default: $backup_dir)" >&2
\texit 2
}

dry_run=0
while getopts "nd:" option; do
\tcase "$option" in
\t\tn) dry_run=1 ;;
\t\td) backup_dir="$OPTARG" ;;
\t\t*) usage ;;
\tesac
done

mkdir -p "$backup_dir"
failed=0
while read -r host address; do
\t[[ -z "$host" || "$host" == \\#* ]] && continue
\ttarget="$backup_dir/$host.cfg"
\tif (( dry_run )); then
\t\techo "would copy the configuration of $host ($address) to $target"
\t\tcontinue
\tfi
\tif ssh "\${ssh_options[@]}" "backup@$address" 'show running-config' > "$target.tmp"; then
\t\tmv "$target.tmp" "$target"
\t\techo "ok      $host"
\telse
\t\trm -f "$target.tmp"
\t\techo "FAILED  $host" >&2
\t\tfailed=$((failed + 1))
\tfi
done < "$hosts_file"

if (( failed > 0 )); then
\techo "$failed device(s) could not be backed up" >&2
\texit 1
fi`,
  // A configuration file of keys and values.
  `# This is the sshd server system-wide configuration file.
Port 22
AddressFamily any
ListenAddress 0.0.0.0
ListenAddress ::

HostKey /etc/ssh/ssh_host_ed25519_key
HostKey /etc/ssh/ssh_host_rsa_key

# Logging
SyslogFacility AUTH
LogLevel INFO

# Authentication:
LoginGraceTime 2m
PermitRootLogin prohibit-password
StrictModes yes
MaxAuthTries 6
MaxSessions 10

PubkeyAuthentication yes
AuthorizedKeysFile\t.ssh/authorized_keys .ssh/authorized_keys2
PasswordAuthentication no
PermitEmptyPasswords no
KbdInteractiveAuthentication no

AllowAgentForwarding yes
AllowTcpForwarding yes
X11Forwarding no
PrintMotd no
ClientAliveInterval 30
ClientAliveCountMax 3
UseDNS no

# override default of no subsystems
Subsystem\tsftp\t/usr/lib/openssh/sftp-server

Match User backup
\tAllowTcpForwarding no
\tForceCommand /usr/local/bin/backup-shell`,
].map((text) => text.split('\n'));

// A text is split into its lines as Monaco's text model splits it.
const lines = (text) => (Array.isArray(text) ? text : text.split(/\r\n|\r|\n/));
const rows = (count, row) => Array.from({ length: count }, (_, index) => row(index)).join('\n');
const WORDS = ['alpha', 'beta', 'gamma', 'delta', 'epsilon', 'zeta', 'eta', 'theta', 'iota', 'kappa', 'lambda', 'mu'];
const wordy = (words, count) =>
  Array.from({ length: count }, (_, index) => words[index % words.length] + (index % 7 === 3 ? ',' : '')).join(' ');

// The cases written by hand: a name, the original and the modified text. A text given as a list
// is its lines as they are.
const CASES = [
  // Empty texts, one side empty, identical texts.
  ['empty, empty', '', ''],
  ['empty, one line', '', 'hello'],
  ['one line, empty', 'hello', ''],
  ['empty, lines', '', 'a\nb\nc'],
  ['lines, empty', 'a\nb\nc', ''],
  ['empty, lines with a last line break', '', 'a\nb\n'],
  ['lines with a last line break, empty', 'a\nb\n', ''],
  ['empty, a line break', '', '\n'],
  ['a line break, empty', '\n', ''],
  ['empty, a space', '', ' '],
  ['a space, empty', ' ', ''],
  ['a space, a tab', ' ', '\t'],
  ['identical line', 'the same', 'the same'],
  ['identical lines', 'a\nb\nc\nd', 'a\nb\nc\nd'],
  ['identical lines with a last line break', 'a\nb\n', 'a\nb\n'],
  ['one line, another', 'a', 'b'],
  ['one line, two lines', 'a', 'a\nb'],
  // Only whitespace differs.
  ['whitespace at the start', 'key: value', '  key: value'],
  ['whitespace at the end', 'key: value', 'key: value   '],
  ['whitespace at both ends', '  key: value', 'key: value  '],
  ['whitespace inside', 'a  b', 'a b'],
  ['tabs for spaces', '    indented\n    twice', '\tindented\n\ttwice'],
  ['an empty line, a line of spaces', 'a\n\nb', 'a\n   \nb'],
  ['whitespace in some lines of many', 'one\ntwo\nthree\nfour\nfive\nsix', 'one\n two\nthree\nfour \nfive\n\tsix'],
  ['whitespace and a change', '  if (a) {\n    b();\n  }', 'if (a) {\n  c();\n}'],
  ['a no-break space at the end', 'value\u{a0}', 'value'],
  ['a byte order mark at the start', '\u{feff}value', 'value'],
  ['a next-line character at the end', 'value\u{85}', 'value'],
  ['a line separator inside', 'a\u{2028}b', 'a b'],
  ['an ideographic space at the start', '\u{3000}value', 'value'],
  // A change at the very end, with and without a last line break.
  ['last line changed', 'a\nb\nc', 'a\nb\nd'],
  ['last line changed before a last line break', 'a\nb\nc\n', 'a\nb\nd\n'],
  ['a last line break put in', 'a\nb', 'a\nb\n'],
  ['a last line break taken out', 'a\nb\n', 'a\nb'],
  ['a line put in at the end', 'a\nb', 'a\nb\nc'],
  ['a line put in at the end before a last line break', 'a\nb\n', 'a\nb\nc\n'],
  ['a line taken out at the end', 'a\nb\nc', 'a\nb'],
  ['a line taken out at the end before a last line break', 'a\nb\nc\n', 'a\nb\n'],
  ['lines put in at the end after a change', 'a\nb\nc', 'a\nB\nc\nd\ne'],
  ['the last line gets longer', 'a\nb\nlast', 'a\nb\nlast and more'],
  ['empty lines put in at the end', 'a\nb', 'a\nb\n\n\n'],
  ['empty lines taken out at the end', 'a\nb\n\n\n', 'a\nb'],
  // Lines put in, taken out, changed.
  ['a line put in at the start', 'b\nc', 'a\nb\nc'],
  ['a line taken out at the start', 'a\nb\nc', 'b\nc'],
  ['a line put in in the middle', 'a\nb\nd\ne', 'a\nb\nc\nd\ne'],
  ['a line taken out in the middle', 'a\nb\nc\nd\ne', 'a\nb\nd\ne'],
  ['a line changed in the middle', 'a\nb\nc\nd\ne', 'a\nb\nX\nd\ne'],
  ['first line changed', 'first\nb\nc', 'FIRST\nb\nc'],
  ['every line changed', 'one\ntwo\nthree', 'uno\ndos\ntres'],
  ['lines changed and put in', 'alpha\nbeta\ngamma\ndelta', 'alpha\nBETA\nbeta two\ngamma\nnew\ndelta'],
  ['two lines swapped', 'first\nsecond\nthird', 'second\nfirst\nthird'],
  ['a block moved down', 'a\nb\nc\nd\ne\nf\ng\nh', 'a\ne\nf\ng\nb\nc\nd\nh'],
  ['changes far apart', rows(40, (i) => 'line ' + i), rows(40, (i) => (i === 4 ? 'line four' : i === 30 ? 'line thirty' : 'line ' + i))],
  ['changes one line apart', 'a\nb\nc\nd\ne', 'a\nB\nc\nD\ne'],
  // Repeated lines: braces and empty lines.
  ['a function put in between functions',
    'fn a() {\n    one();\n}\n\nfn c() {\n    three();\n}',
    'fn a() {\n    one();\n}\n\nfn b() {\n    two();\n}\n\nfn c() {\n    three();\n}'],
  ['a function taken out between functions',
    'fn a() {\n    one();\n}\n\nfn b() {\n    two();\n}\n\nfn c() {\n    three();\n}',
    'fn a() {\n    one();\n}\n\nfn c() {\n    three();\n}'],
  ['a block put in before a closing brace', 'if (x) {\n  a();\n}\n', 'if (x) {\n  a();\n  if (y) {\n    b();\n  }\n}\n'],
  ['an empty line put in among empty lines', 'a\n\n\nb', 'a\n\n\n\nb'],
  ['an empty line taken out among empty lines', 'a\n\n\n\nb', 'a\n\n\nb'],
  ['a repeated line put in', 'x\nx\nx', 'x\nx\nx\nx'],
  ['a repeated line taken out', 'x\nx\nx\nx', 'x\nx'],
  ['changed blocks with a brace between them',
    'function a() {\n  return 1;\n  // one\n  // two\n  // three\n}\nfunction b() {\n  return 2;\n}',
    'function a() {\n  const value = compute();\n  log(value);\n  return value;\n  // done\n}\nfunction b() {\n  const other = compute();\n  return other;\n}'],
  ['short lines between long changes',
    'aaa\nbbb\nccc\n}\nddd\neee\nfff\n{\nggg',
    'AAA1\nBBB1\nCCC1\n}\nDDD1\nEEE1\nFFF1\n{\nGGG1'],
  ['items put in a list', '- one\n- two\n- five', '- one\n- two\n- three\n- four\n- five'],
  ['an entry put in among similar entries',
    '[a]\nname = 1\n\n[c]\nname = 3\n',
    '[a]\nname = 1\n\n[b]\nname = 2\n\n[c]\nname = 3\n'],
  // Words and parts of words.
  ['a number with its unit', 'timeout: 10s', 'timeout: 5s'],
  ['a letter of a word', 'the quick brown fox', 'the quick brawn fox'],
  ['most of a word', 'const value = 1;', 'const result = 1;'],
  ['the end of a camel case word', 'getUserName(id)', 'getUserId(id)'],
  ['the middle of a camel case word', 'fooBarBaz', 'fooQuxBaz'],
  ['a part of a snake case word', 'max_retry_count = 3', 'max_attempt_count = 3'],
  ['a part of a version', 'version 1.2.3', 'version 1.2.4'],
  ['a digit of a number', 'port 8080', 'port 8081'],
  ['a word put in', 'import { Baz, Bar } from "foo";', 'import { Baz, Bar, Foo } from "foo";'],
  ['a word put in before a similar word', 'import { IBar } from "foo";', 'import { IArr, IBar } from "foo";'],
  ['an argument put in', 'collectBrackets(level + 1, levelPerBracketType);', 'collectBrackets(level + 1, levelPerBracket + 1, levelPerBracketType);'],
  ['words taken out', 'the very quick brown fox jumps', 'the quick fox jumps'],
  ['words swapped', 'alpha beta gamma', 'gamma beta alpha'],
  ['punctuation only', 'f(a, b)', 'f(a; b)'],
  ['case only', 'Hello World', 'hello world'],
  ['a quote style', "print('hello')", 'print("hello")'],
  ['a word that grows', 'log', 'logger'],
  ['two changes two letters apart', 'abcdefgh', 'aXcdYfgh'],
  ['two changes three letters apart', 'abcdefghij', 'aXcdeYghij'],
  ['a sentence rewritten', 'The server restarts at night when nobody is using it.', 'The service is restarted every night, while nobody uses it.'],
  // Long lines.
  ['a word changed in a long line', wordy(WORDS, 120), wordy(WORDS, 120).replace('epsilon zeta eta theta', 'epsilon ZETA eta theta')],
  ['words changed in a long line', wordy(WORDS, 160), wordy(WORDS, 160).replaceAll('kappa', 'KAPPA').replace('alpha beta', 'beta alpha')],
  ['a long line cut in two', wordy(WORDS, 90), wordy(WORDS, 90).replace(' eta theta iota, kappa', ' eta\ntheta iota, kappa')],
  ['two long lines joined', wordy(WORDS, 50) + '\n' + wordy(WORDS.slice().reverse(), 50), wordy(WORDS, 50) + ' ' + wordy(WORDS.slice().reverse(), 50)],
  ['a long line rewritten', wordy(WORDS, 80), wordy(WORDS.slice().reverse(), 85)],
  ['a long change with a scrap left before it', 'x = ' + wordy(WORDS, 30) + ';', 'x = ' + wordy(WORDS.slice(3).reverse(), 34) + ';'],
  ['long changes with little between them',
    wordy(WORDS, 14) + ' = ' + wordy(WORDS.slice(5), 14),
    wordy(WORDS.slice().reverse(), 15) + ' = ' + wordy(WORDS.slice(2).reverse(), 16)],
  ['a minified line',
    '{"a":1,"b":[1,2,3],"c":{"d":"e","f":null},"g":true,"h":"' + 'x'.repeat(300) + '","i":[' + Array.from({ length: 60 }, (_, i) => i).join(',') + ']}',
    '{"a":1,"b":[1,2,4],"c":{"d":"E","f":null},"g":false,"h":"' + 'x'.repeat(299) + 'y","i":[' + Array.from({ length: 60 }, (_, i) => (i === 41 ? 410 : i)).join(',') + ']}'],
  // Lines that kept a carriage return (a text split at line feeds only).
  ['a carriage return at one line end', ['a', 'b\r', 'c'], ['a', 'b', 'c']],
  ['carriage returns taken out of all lines', ['a\r', 'b\r', 'c\r', ''], ['a', 'b', 'c', '']],
  ['carriage returns on both sides and a change', ['key: 1\r', 'other: 2\r', 'last: 3\r'], ['key: 1\r', 'other: 20\r', 'last: 3\r']],
  ['a line put in among lines with carriage returns', ['a\r', 'c\r'], ['a\r', 'b\r', 'c\r']],
  ['a carriage return alone on a line', ['a', '\r', 'b'], ['a', '', 'b']],
  ['a carriage return inside a line', ['one\rtwo'], ['one two']],
  // Tabs.
  ['one more tab', '\tfoo();', '\t\tfoo();'],
  ['a tab for a space inside', 'a\tb', 'a b'],
  ['tabs in a table', 'name\tport\tstate\nssh\t22\topen\nhttp\t80\tclosed', 'name\tport\tstate\nssh\t22\topen\nhttp\t8080\topen'],
  ['a makefile rule changed', 'build:\n\tcargo build\n\tcargo test\n', 'build:\n\tcargo build --release\n\tcargo test\n'],
  // Letters that are not ASCII, and characters outside the Basic Multilingual Plane.
  ['an accent taken off', 'café au lait', 'cafe au lait'],
  ['an umlaut word', 'Die Größe ändern', 'Die Grösse ändern'],
  ['a combining accent for a letter', 'e\u{301}cole', '\u{e9}cole'],
  ['a CJK character taken out', '日本語のテキスト', '日本語テキスト'],
  ['a CJK word changed', '設定を保存しました', '設定を削除しました'],
  ['right to left text', 'שלום עולם', 'שלום לכולם'],
  ['typographic quotes', '"quoted" text', '\u{201c}quoted\u{201d} text'],
  ['a change after wide characters', 'ÄÖÜ: value one', 'ÄÖÜ: value two'],
  ['an emoji for another of its block', '😀', '😁'],
  ['an emoji for another among letters', 'a😀b', 'a😁b'],
  ['an emoji for one of another block', 'ok 👍 done', 'ok 🚀 done'],
  ['an emoji put in', 'deploy done', 'deploy 🚀 done'],
  ['an emoji taken out', 'deploy 🚀 done', 'deploy done'],
  ['one of two emoji taken out', '😀😀', '😀'],
  ['an emoji put in after the same emoji', '😀', '😀😁'],
  ['a family emoji loses a member', '👨‍👩‍👧‍👦', '👨‍👩‍👧'],
  ['a flag for another', '🇩🇪 Berlin', '🇫🇷 Berlin'],
  ['a mathematical letter', '𝒳 = 1', '𝒴 = 1'],
  ['a change after an emoji', '😀 status: ok', '😀 status: failed'],
  ['a change before an emoji', 'status: ok 😀', 'status: failed 😀'],
  ['lines with emoji, one changed', '😀 one\n😁 two\n😂 three', '😀 one\n😁 TWO\n😂 three'],
  ['an old italic letter and a word', '𐌀𐌁𐌂 abc', '𐌀𐌂 abd'],
  // What is folded away: unchanged stretches around the least number of lines that fold.
  ['a change after 8 lines and before 8', rows(17, (i) => 'row ' + i), rows(17, (i) => (i === 8 ? 'ROW' : 'row ' + i))],
  ['a change after 7 lines and before 6', rows(14, (i) => 'row ' + i), rows(14, (i) => (i === 7 ? 'ROW' : 'row ' + i))],
  ['a change after 6 lines and before 5', rows(12, (i) => 'row ' + i), rows(12, (i) => (i === 6 ? 'ROW' : 'row ' + i))],
  ['changes 11 lines apart', rows(13, (i) => 'row ' + i), rows(13, (i) => (i === 0 || i === 12 ? 'ROW' : 'row ' + i))],
  ['changes 10 lines apart', rows(12, (i) => 'row ' + i), rows(12, (i) => (i === 0 || i === 11 ? 'ROW' : 'row ' + i))],
  ['changes 9 lines apart', rows(11, (i) => 'row ' + i), rows(11, (i) => (i === 0 || i === 10 ? 'ROW' : 'row ' + i))],
  ['changes 8 lines apart', rows(10, (i) => 'row ' + i), rows(10, (i) => (i === 0 || i === 9 ? 'ROW' : 'row ' + i))],
  ['a line put in in the middle of many', rows(30, (i) => 'row ' + i), rows(31, (i) => (i === 15 ? 'new' : 'row ' + (i > 15 ? i - 1 : i)))],
  ['lines taken out in the middle of many', rows(30, (i) => 'row ' + i), rows(30, (i) => 'row ' + i).replace('row 14\nrow 15\nrow 16\n', '')],
  ['many identical lines', rows(25, (i) => 'row ' + i), rows(25, (i) => 'row ' + i)],
  ['a line put in at the end of many', rows(20, (i) => 'row ' + i), rows(21, (i) => 'row ' + i)],
  ['a line put in at the start of many', rows(20, (i) => 'row ' + (i + 1)), rows(21, (i) => 'row ' + i)],
  // Where Monaco's result does not add up. Both texts end in an empty line, lines are put in or
  // taken out before it, and the line next to them differs in its whitespace only: with that
  // whitespace counted, the line ranges of the change leave one line more in one text than in
  // the other. Monaco's check of its own result fails (lineRangeMappingFromRangeMappings) and
  // the editor shows the result all the same.
  ['a blank last line taken out', 'foo\n  \n', 'foo\n'],
  ['a blank last line put in', 'foo\n', 'foo\n  \n'],
  ['a space taken out before the last line break', ';\n\n\n \n', ';\n\n\n'],
  ['a space put in before the last line break', 'xy\n\t \n\n\t\n', 'xy\n\t \n\n\t\n \n'],
  ['lines put in at the end, the first of them blank', 'intro\n', 'intro\n    \nmore\nand more\n'],
  ['lines taken out at the end, the first of them blank', rows(12, (i) => 'row ' + i) + '\n\t\nmore\n', rows(12, (i) => 'row ' + i) + '\n'],
];

// ---- The generator ----------------------------------------------------------------------------
//
// Whole numbers and strings only, each step in a fixed order: monaco_diff/tests.rs has the same
// functions under the same names and must make the same texts (each case's digest says so).

// mulberry32.
class Random {
  constructor(seed) {
    this.state = seed >>> 0;
  }
  next() {
    this.state = (this.state + 0x6d2b79f5) >>> 0;
    let t = this.state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return (t ^ (t >>> 14)) >>> 0;
  }
  below(count) {
    return this.next() % count;
  }
}

const corpusLine = (random) => {
  const text = CORPUS[random.below(CORPUS.length)];
  return text[random.below(text.length)];
};

// A text of count lines: stretches of up to 60 lines from anywhere in the corpus.
function corpusText(random, count) {
  const text = [];
  while (text.length < count) {
    const source = CORPUS[random.below(CORPUS.length)];
    const start = random.below(source.length);
    const take = 1 + random.below(Math.min(60, source.length - start));
    for (let i = 0; i < take && text.length < count; i++) text.push(source[start + i]);
  }
  return text;
}

const CHARACTERS = ['a', 'e', 'x', 'Z', '0', '7', ' ', '_', '-', '.', ',', ';', '(', ')', '\t', '\u{e9}', '\u{df}', '\u{65e5}', '\u{1f600}', '\u{1f601}', '\u{1d4b3}'];
const WRAPS = [['# ', ''], ['// ', ''], ['- ', ''], ['', ';'], ['', ','], ['', ' {'], ['', ' \\'], ['(', ')']];
const TRAILS = [' ', '  ', '\t'];

// The text with a number of edits of the kinds a person makes.
function edited(random, original, edits) {
  const text = original.slice();
  for (let edit = 0; edit < edits; edit++) {
    const kind = random.below(36);
    const at = random.below(Math.max(text.length, 1));
    if (kind < 4) {
      // Lines taken out.
      text.splice(at, 1 + random.below(3));
    } else if (kind < 8) {
      // Lines put in.
      const count = 1 + random.below(3);
      const fresh = [];
      for (let i = 0; i < count; i++) fresh.push(corpusLine(random));
      text.splice(at, 0, ...fresh);
    } else if (kind < 10) {
      // A line replaced.
      const line = corpusLine(random);
      if (at < text.length) text[at] = line;
    } else if (kind < 16) {
      // A word replaced.
      const others = corpusLine(random).split(' ');
      const word = others[random.below(others.length)];
      if (at < text.length) {
        const words = text[at].split(' ');
        words[random.below(words.length)] = word;
        text[at] = words.join(' ');
      }
    } else if (kind < 18) {
      // Indented more, or less.
      const more = random.below(2) === 0;
      if (at < text.length) {
        const line = text[at];
        if (more) text[at] = '  ' + line;
        else if (line.startsWith('\t')) text[at] = line.slice(1);
        else if (line.startsWith('  ')) text[at] = line.slice(2);
        else if (line.startsWith(' ')) text[at] = line.slice(1);
      }
    } else if (kind < 20) {
      // Whitespace at the end of a line, put there or taken away.
      const trail = TRAILS[random.below(TRAILS.length)];
      const add = random.below(2) === 0;
      if (at < text.length) text[at] = add ? text[at] + trail : text[at].replace(/[ \t]+$/, '');
    } else if (kind < 22) {
      // Lines repeated somewhere else.
      const count = 1 + random.below(3);
      const block = text.slice(at, at + count);
      text.splice(random.below(text.length + 1), 0, ...block);
    } else if (kind < 24) {
      // Lines moved.
      const block = text.splice(at, 1 + random.below(4));
      text.splice(random.below(text.length + 1), 0, ...block);
    } else if (kind < 28) {
      // A character put in, taken out or replaced.
      const character = CHARACTERS[random.below(CHARACTERS.length)];
      const what = random.below(3);
      if (at < text.length) {
        const characters = Array.from(text[at]);
        const place = random.below(characters.length + 1);
        if (what === 0) characters.splice(place, 0, character);
        else if (place < characters.length) {
          if (what === 1) characters.splice(place, 1);
          else characters[place] = character;
        }
        text[at] = characters.join('');
      }
    } else if (kind < 30) {
      // A number changed, or added.
      const number = String(random.below(1000));
      if (at < text.length) {
        const line = text[at];
        const digits = /[0-9]+/.exec(line);
        text[at] = digits ? line.slice(0, digits.index) + number + line.slice(digits.index + digits[0].length) : line + ' ' + number;
      }
    } else if (kind < 32) {
      // An empty line put in, or taken out.
      if (at < text.length && text[at] === '') text.splice(at, 1);
      else text.splice(at, 0, '');
    } else if (kind < 35) {
      // Something before or after a line.
      const [before, after] = WRAPS[random.below(WRAPS.length)];
      if (at < text.length) text[at] = before + text[at] + after;
    } else if (at < text.length && !text[at].endsWith('\r')) {
      // A carriage return left at the end of a line.
      text[at] += '\r';
    }
  }
  if (text.length === 0) text.push('');
  return text;
}

function editedCase(random) {
  const kind = random.below(20);
  const count = kind < 2 ? 1 + random.below(6) : kind < 10 ? 4 + random.below(60) : kind < 17 ? 40 + random.below(140) : 150 + random.below(251);
  const original = corpusText(random, count);
  return [original, edited(random, original, 1 + random.below(1 + Math.min(12, count >> 2)))];
}

function longCase(random) {
  const original = corpusText(random, 2000 + random.below(1200));
  return [original, edited(random, original, 20 + random.below(180))];
}

const ALPHABETS = ['ab', 'abc', 'ab ', 'aAb1,; ', 'xy\t ', 'a\u{e9}\u{1f600}\u{1f601}', 'a.b,c;d ', '01'].map((letters) => Array.from(letters));
const SIZES = [1, 5, 9, 10, 11, 19, 20, 21, 39, 40, 41, 79, 80, 81, 159, 160, 161, 319, 320, 321, 639, 640, 641];
const LETTER_SIZES = [70, 500, 1280];
const LINE_SIZES = [40, 1700];

// What the small case of a number is made of: letters of one line (0, 1) or short lines (2, 3),
// unrelated (0, 2) or one made from the other (1, 3), and the two sizes.
function smallShape(index) {
  const mode = index % 4;
  let step = (index - mode) / 4;
  const size = SIZES[step % SIZES.length];
  step = (step - (step % SIZES.length)) / SIZES.length;
  const others = mode < 2 ? LETTER_SIZES : LINE_SIZES;
  const other = others[step % others.length];
  step = (step - (step % others.length)) / others.length;
  return step % 2 === 0 ? [mode, size, other] : [mode, other, size];
}

function letters(random, alphabet, count) {
  let text = '';
  for (let i = 0; i < count; i++) text += alphabet[random.below(alphabet.length)];
  return text;
}

// Items put in, taken out or replaced at random places.
function changed(random, items, changes, fresh) {
  const result = items.slice();
  for (let change = 0; change < changes; change++) {
    const place = random.below(result.length + 1);
    const what = random.below(3);
    const item = fresh();
    if (what === 0) result.splice(place, 0, item);
    else if (place < result.length) {
      if (what === 1) result.splice(place, 1);
      else result[place] = item;
    }
  }
  return result;
}

function smallCase(random, index) {
  const [mode, size1, size2] = smallShape(index);
  const alphabet = ALPHABETS[random.below(ALPHABETS.length)];
  const shortLine = () => letters(random, alphabet, random.below(3));
  if (mode === 0) return [[letters(random, alphabet, size1)], [letters(random, alphabet, size2)]];
  if (mode === 1) {
    const line = letters(random, alphabet, size1);
    const changes = 1 + random.below(1 + (size1 >> 3));
    return [[line], [changed(random, Array.from(line), changes, () => alphabet[random.below(alphabet.length)]).join('')]];
  }
  const original = [];
  for (let i = 0; i < size1; i++) original.push(shortLine());
  if (mode === 2) {
    const modified = [];
    for (let i = 0; i < size2; i++) modified.push(shortLine());
    return [original, modified];
  }
  const modified = changed(random, original, 1 + random.below(1 + (size1 >> 3)), shortLine);
  if (modified.length === 0) modified.push('');
  return [original, modified];
}

function generatedCase(index) {
  const random = new Random(seed ^ Math.imul(index + 1, 0x9e3779b1));
  if (index < EDITED) return editedCase(random);
  if (index < EDITED + LONG) return longCase(random);
  return smallCase(random, index - EDITED - LONG);
}

// A digest of whole numbers: two 32-bit sums as 16 hex digits.
class Digest {
  constructor() {
    this.a = 0x811c9dc5;
    this.b = 0x9e3779b9;
  }
  add(value) {
    this.a = Math.imul(this.a ^ value, 0x01000193) >>> 0;
    this.b = Math.imul(((this.b << 5) | (this.b >>> 27)) ^ value, 0x9e3779b1) >>> 0;
  }
  hex() {
    return this.a.toString(16).padStart(8, '0') + this.b.toString(16).padStart(8, '0');
  }
}

// The UTF-16 code units of a text's lines, 0x10000 after each line.
function addText(digest, text) {
  for (const line of text) {
    for (let i = 0; i < line.length; i++) digest.add(line.charCodeAt(i));
    digest.add(0x10000);
  }
  digest.add(0x10001);
}

function textDigest(original, modified) {
  const digest = new Digest();
  addText(digest, original);
  addText(digest, modified);
  return digest.hex();
}

// A result as numbers: the count of changes, each with its four line numbers, the count of its
// inner changes and their eight numbers; then each list of folded stretches with its count.
function resultDigest([changes, ...regionLists]) {
  const digest = new Digest();
  digest.add(changes.length);
  for (const [o1, o2, m1, m2, inner] of changes) {
    for (const value of [o1, o2, m1, m2, inner.length]) digest.add(value);
    for (const numbers of inner) for (const value of numbers) digest.add(value);
  }
  for (const regions of regionLists) {
    digest.add(regions.length);
    for (const region of regions) for (const value of region) digest.add(value);
  }
  return digest.hex();
}

// Math.log of the whole numbers up to 200000, bit for bit: the alignment of lines scores with
// it and compares the sums for equality.
function logDigest() {
  const digest = new Digest();
  const double = new Float64Array(1);
  const words = new Uint32Array(double.buffer);
  for (let n = 1; n <= 200000; n++) {
    double[0] = Math.log(n);
    digest.add(words[0]);
    digest.add(words[1]);
  }
  return digest.hex();
}

// ---- Monaco -----------------------------------------------------------------------------------

function copyOfMonaco() {
  const version = JSON.parse(readFileSync(join(packageDir, 'package.json'), 'utf8')).version;
  const dir = scratch ? join(resolve(scratch), 'monaco-editor-' + version) : mkdtempSync(join(tmpdir(), 'monaco-diff-golden-'));
  if (!existsSync(join(dir, 'package.json'))) {
    mkdirSync(dir, { recursive: true });
    cpSync(join(packageDir, 'esm'), join(dir, 'esm'), { recursive: true });
    writeFileSync(join(dir, 'package.json'), '{"type":"module"}\n');
  }
  return { version, vs: join(dir, 'esm', 'vs'), remove: () => scratch || rmSync(dir, { recursive: true, force: true }) };
}

async function loadMonaco(vs) {
  // The modules of the diff editor reach for the page while they load. Nothing here is drawn, so
  // anything that answers will do.
  const anything = () =>
    new Proxy(function () {}, {
      get: (_, key) => (key === 'then' ? undefined : key === Symbol.toPrimitive ? () => '' : key === Symbol.iterator ? function* () {} : key === 'length' ? 0 : anything()),
      apply: () => anything(),
      construct: () => anything(),
      set: () => true,
      has: () => false,
    });
  globalThis.window = globalThis;
  globalThis.document = anything();
  globalThis.location = { href: 'http://localhost/', search: '', hash: '', pathname: '/', origin: 'http://localhost', protocol: 'http:', host: 'localhost' };
  globalThis.addEventListener = () => {};
  globalThis.removeEventListener = () => {};
  globalThis.matchMedia = () => ({ matches: false, addEventListener() {}, addListener() {} });
  globalThis.customElements = { define() {}, get() {} };
  globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
  globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
  for (const name of ['HTMLElement', 'Element', 'Node', 'SVGElement', 'MutationObserver', 'ResizeObserver', 'IntersectionObserver', 'Image', 'DragEvent', 'MouseEvent', 'KeyboardEvent', 'PointerEvent', 'CSSStyleSheet', 'DOMParser', 'ShadowRoot', 'HTMLIFrameElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'HTMLAnchorElement', 'HTMLDivElement', 'Worker']) {
    globalThis[name] ??= class {};
  }

  const load = (path) => import(pathToFileURL(join(vs, path)).href);
  const { DiffEditorViewModel, UnchangedRegion } = await load('editor/browser/widget/diffEditor/diffEditorViewModel.js');
  const { DiffEditorOptions } = await load('editor/browser/widget/diffEditor/diffEditorOptions.js');
  const { WorkerBasedDocumentDiffProvider } = await load('editor/browser/widget/diffEditor/diffProviderFactoryService.js');
  const { EditorWorkerService } = await load('editor/browser/services/editorWorkerService.js');
  const { EditorWorker } = await load('editor/common/services/editorWebWorker.js');
  const { URI } = await load('base/common/uri.js');
  const { Range } = await load('editor/common/core/range.js');
  const { Event } = await load('base/common/event.js');
  const { errorHandler } = await load('base/common/errors.js');

  // Monaco checks its own results as it goes. A check that fails stops nothing: it is reported
  // here (in the browser, in the console) and the result is shown as it is, so that result is
  // still what the port has to give. The run counts them. Anything else Monaco did not expect
  // ends the run.
  const failedChecks = [];
  let checked;
  errorHandler.unexpectedErrorHandler = (error) => {
    if (error?.message === 'Assertion Failed' && checked !== undefined) {
      failedChecks.push({ ...checked, where: String(error.stack).split('\n')[2]?.trim().replace(/ \(.*[\\/]/, ' (') });
      return;
    }
    console.error('Monaco reported an unexpected error:', error);
    process.exit(1);
  };

  // The worker, in this thread: the service's own computeDiff calls its $computeDiff.
  const worker = new EditorWorker();
  const workerHost = { _workerWithResources: async () => worker };
  const editorWorkerService = { computeDiff: (...args) => EditorWorkerService.prototype.computeDiff.apply(workerHost, args) };
  const telemetryService = { publicLog2() {} };
  const configurationService = { getValue: () => undefined };
  const accessibilityService = { onDidChangeScreenReaderOptimized: Event.None, isScreenReaderOptimized: () => false };
  const diffProviderFactoryService = {
    createDiffProvider: (options) => new WorkerBasedDocumentDiffProvider(options, editorWorkerService, telemetryService, configurationService),
  };

  // What the view model and the diff provider ask of a text model, over the lines as given.
  let models = 0;
  class LinesModel {
    constructor(text) {
      this.id = '$model' + ++models;
      this.uri = URI.parse('inmemory://model/' + models);
      this.text = text;
      this.decorations = new Map();
      this.decorationIds = 0;
      worker.$acceptNewModel({ url: this.uri.toString(), lines: text, EOL: '\n', versionId: 1 });
    }
    dispose() {
      worker.$acceptRemovedModel(this.uri.toString());
    }
    isDisposed() {
      return false;
    }
    getAlternativeVersionId() {
      return 1;
    }
    getLineCount() {
      return this.text.length;
    }
    getLineContent(lineNumber) {
      return this.text[lineNumber - 1];
    }
    getLineMaxColumn(lineNumber) {
      return this.text[lineNumber - 1].length + 1;
    }
    getFullModelRange() {
      return new Range(1, 1, this.text.length, this.getLineMaxColumn(this.text.length));
    }
    onDidChangeContent() {
      return { dispose() {} };
    }
    deltaDecorations(oldIds, decorations) {
      for (const id of oldIds) this.decorations.delete(id);
      return decorations.map((decoration) => {
        const id = 'decoration' + ++this.decorationIds;
        this.decorations.set(id, decoration.range);
        return id;
      });
    }
    getDecorationRange(id) {
      return this.decorations.get(id) ?? null;
    }
  }

  const change = (mapping) => [
    mapping.original.startLineNumber,
    mapping.original.endLineNumberExclusive,
    mapping.modified.startLineNumber,
    mapping.modified.endLineNumberExclusive,
    mapping.innerChanges.map(({ originalRange: o, modifiedRange: m }) => [o.startLineNumber, o.startColumn, o.endLineNumber, o.endColumn, m.startLineNumber, m.startColumn, m.endLineNumber, m.endColumn]),
  ];
  const region = (unchanged) => [unchanged.originalLineNumber, unchanged.modifiedLineNumber, unchanged.lineCount];

  // The changes and the folded stretches (for 5 and 3, for 3 and 3) of a pair of texts, as the
  // diff editor has them with Muxus's options and no limit of time.
  async function diff(name, originalText, modifiedText, ignoreTrimWhitespace) {
    checked = { case: name, ignoreTrimWhitespace };
    const original = new LinesModel(originalText);
    const modified = new LinesModel(modifiedText);
    const options = new DiffEditorOptions(
      { ignoreTrimWhitespace, maxComputationTime: 0, hideUnchangedRegions: { enabled: true, contextLineCount: 3, minimumLineCount: 5, revealLineCount: 20 } },
      accessibilityService,
    );
    const viewModel = new DiffEditorViewModel({ original, modified }, options, diffProviderFactoryService);
    await viewModel.waitForDiff();
    const state = viewModel.diff.get();
    if (state.quitEarly) throw new Error('Monaco gave up early without a limit of time');
    const mappings = state.mappings.map((mapping) => mapping.lineRangeMapping);
    const result = [
      mappings.map(change),
      UnchangedRegion.fromDiffs(mappings, originalText.length, modifiedText.length, 5, 3).map(region),
      UnchangedRegion.fromDiffs(mappings, originalText.length, modifiedText.length, 3, 3).map(region),
    ];
    // The view model's own list is the first of the two.
    if (JSON.stringify(viewModel.unchangedRegions.get().map(region)) !== JSON.stringify(result[1])) {
      throw new Error('the view model folds other stretches than UnchangedRegion.fromDiffs returns');
    }
    viewModel.dispose();
    original.dispose();
    modified.dispose();
    return result;
  }
  return { diff, failedChecks };
}

// ---- The fixtures -----------------------------------------------------------------------------

const monaco = copyOfMonaco();
const { diff, failedChecks } = await loadMonaco(monaco.vs);
const both = async (name, original, modified) => [await diff(name, original, modified, false), await diff(name, original, modified, true)];

if (onlyCase !== undefined) {
  const [original, modified] = generatedCase(onlyCase);
  console.log(JSON.stringify({ case: onlyCase, original, modified, results: await both(onlyCase, original, modified) }));
} else {
  const written = CASES.map(([name, original, modified]) => [name, lines(original), lines(modified)]);
  for (const file of readdirSync(scenes).sort()) {
    if (!file.endsWith('.before.txt')) continue;
    const name = file.slice(0, -'.before.txt'.length);
    const text = (side) => lines(readFileSync(join(scenes, name + '.' + side + '.txt'), 'utf8'));
    written.push(['scene: ' + name, text('before'), text('after')]);
  }
  const cases = [];
  for (const [name, original, modified] of written) {
    cases.push(JSON.stringify({ name, original, modified, results: await both(name, original, modified) }));
  }

  const digests = [];
  for (let index = 0; index < EDITED + LONG + SMALL; index++) {
    const [original, modified] = generatedCase(index);
    const [off, on] = await both(index, original, modified);
    digests.push(JSON.stringify(textDigest(original, modified).slice(0, 8) + ' ' + resultDigest(off) + ' ' + resultDigest(on)));
  }

  mkdirSync(fixtures, { recursive: true });
  writeFileSync(join(fixtures, 'cases.json'), '{"monaco":' + JSON.stringify(monaco.version) + ',"cases":[\n' + cases.join(',\n') + '\n]}\n');
  writeFileSync(
    join(fixtures, 'generated.json'),
    '{"monaco":' + JSON.stringify(monaco.version) + ',"log":' + JSON.stringify(logDigest()) + ',"seed":' + seed + ',"families":' + JSON.stringify(families) + ',"corpus":[\n' + CORPUS.map((text) => JSON.stringify(text)).join(',\n') + '\n],"cases":[\n' + digests.join(',\n') + '\n]}\n',
  );
  console.log(cases.length + ' cases written out, ' + digests.length + ' generated, from monaco-editor ' + monaco.version);
}
if (failedChecks.length > 0) {
  console.error(failedChecks.length + ' results failed a check of Monaco\'s own and are what it shows all the same:');
  for (const failed of failedChecks.slice(0, 20)) console.error('  case ' + JSON.stringify(failed.case) + ', ignoreTrimWhitespace ' + failed.ignoreTrimWhitespace + ', ' + failed.where);
}
monaco.remove();
