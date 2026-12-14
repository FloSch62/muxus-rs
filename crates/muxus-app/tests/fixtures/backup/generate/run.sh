#!/bin/sh
# Runs cross-check.mts against the Muxus TypeScript sources, with no package install.
#   MUXUS_TS_ROOT  the TypeScript checkout (default: ../../../../../../../../muxus from here)
#   ESBUILD        an esbuild binary (the one tsx uses)
#   NODE_PATH      a node_modules holding zod and zustand
#   SCRATCH        a writable folder (default: a new one under $TMPDIR)
# Usage: run.sh export <out.muxus> | run.sh import <in.muxus>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
ts=${MUXUS_TS_ROOT:-$here/../../../../../../../muxus}
work=${SCRATCH:-$(mktemp -d "${TMPDIR:-/tmp}/backup-check.XXXXXX")}
mkdir -p "$work/src" "$work/node_modules/@mui/icons-material" "$work/node_modules/@tanstack/react-query"
for part in client shared server; do
  rm -rf "$work/src/$part"
  cp -R "$ts/$part/src" "$work/src/$part"
done
# The transfer code reaches the backend only through apiFetch: send it to the check's handler.
cat > "$work/src/client/api/http.ts" <<'TS'
export async function apiFetch<T>(route: string, init?: RequestInit): Promise<T> {
  return (globalThis as unknown as { __apiFetch: (r: string, i?: RequestInit) => Promise<T> }).__apiFetch(route, init);
}
TS
# Icons and query hooks are imported by modules the transfer code uses, never called by it.
echo '{ "name": "@mui/icons-material", "type": "module", "exports": { ".": "./stub.js", "./*": "./stub.js" } }' \
  > "$work/node_modules/@mui/icons-material/package.json"
echo 'export default {};' > "$work/node_modules/@mui/icons-material/stub.js"
echo '{ "name": "@tanstack/react-query", "type": "module", "exports": "./stub.js" }' \
  > "$work/node_modules/@tanstack/react-query/package.json"
echo 'export const useMutation = () => ({}); export const useQueryClient = () => ({});' \
  > "$work/node_modules/@tanstack/react-query/stub.js"
# The request schemas of the server routes a restore writes through, cut out of the route files.
node "$here/schemas.mjs" "$work/src/server/routes" > "$work/src/server-schemas.ts"
cp "$here/cross-check.mts" "$work/cross-check.mts"
"${ESBUILD:-esbuild}" "$work/cross-check.mts" --bundle --platform=node --format=esm \
  --alias:@muxus/shared/ws-protocol="$work/src/shared/ws-protocol.ts" \
  --alias:@muxus/shared="$work/src/shared/index.ts" \
  --outfile="$work/cross-check.mjs" --log-level=warning
node "$work/cross-check.mjs" "$@"
