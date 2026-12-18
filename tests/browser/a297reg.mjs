// A-297: runs every tests/e2e/regression/*.spec.mjs against the relay run.sh started, so the Forge browser row
// (which picks tests/browser/<name>.mjs by name) can carry the regression suite. Known-broken checks print XFAIL
// and do not fail the run; any FAIL does.
import { spawnSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
const dir = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'e2e', 'regression');
const base = process.argv[2];
let rc = 0;
for (const f of readdirSync(dir).filter((n) => n.endsWith('.spec.mjs')).sort()) {
  console.log(`== ${f}`);
  const r = spawnSync(process.execPath, [path.join(dir, f), base], { stdio: 'inherit' });
  if (r.status !== 0) rc = 1;
}
console.log(`A297REG rc=${rc}`);
process.exit(rc);
