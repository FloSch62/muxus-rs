// Prints a module with the request schemas of the routes a restore writes through, cut
// verbatim out of the server's route files.
import { readFileSync } from 'node:fs';
import path from 'node:path';

const dir = process.argv[2];
const read = (file) => readFileSync(path.join(dir, file), 'utf8');
/** The text from the line starting with `from` up to the line before the one starting with `to`. */
const slice = (text, from, to) => {
  const start = text.indexOf(`\n${from}`);
  const end = text.indexOf(`\n${to}`, start + 1);
  if (start < 0 || end < 0) throw new Error(`cannot find ${from} … ${to}`);
  return text.slice(start + 1, end + 1);
};

console.log(`import { z } from 'zod';
import { MAX_SCRIPT_BYTES, PASSWORD_MANAGER_KINDS } from '@muxus/shared';
import {
  gnmiProfileSchema,
  netconfProfileSchema,
  rdpProfileSchema,
  serialProfileSchema,
  sessionProfileSchema,
  sshProfileSchema,
  telnetProfileSchema,
  vncProfileSchema,
  webProfileSchema,
} from '@muxus/shared/ws-protocol';
export { metadataPatchSchema } from './server/routes/metadata-schema.ts';
`);
console.log(slice(read('profiles.ts'), 'export const savedHostSessionProfileSchema', '/** Muxus-owned'));
console.log(slice(read('workspaces.ts'), 'const connectionRefSchema', 'export function'));
console.log(slice(read('password-managers.ts'), 'const configSchema', 'const unlockSchema'));
console.log(slice(read('management-requests.ts'), 'const protocolSchema', '/** Largest request'));
console.log('const MAX_BODY = MAX_SCRIPT_BYTES;');
console.log(slice(read('scripts.ts'), 'const scriptSchema', 'const runSchema'));
console.log('export { createSchema, savedProfileSchema, savedRequestSchema, scriptSchema, workspaceSaveSchema };');
