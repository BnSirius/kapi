// Runs inside scripts/agent-safe-run.py (no network, read-only app/). Builds into the private
// tmpfs and streams every output file to stdout as one JSON line {path, b64}; the host-side
// scripts/app-build.py validates the paths and writes app/dist. Vite's own logs go to stderr.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { build } from 'vite';

const out = '/tmp/kapi-app-dist';
await build({ root: new URL('..', import.meta.url).pathname, logLevel: 'warn', configLoader: 'runner',
  build: { outDir: out } });

function* walk(dir) {
  for (const name of readdirSync(dir).sort()) {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) yield* walk(full);
    else yield full;
  }
}
for (const file of walk(out)) {
  const path = relative(out, file);
  if (path.split('/').some((part) => part.startsWith('.'))) continue;
  process.stdout.write(JSON.stringify({ path, b64: readFileSync(file).toString('base64') }) + '\n');
}
