// Fails when a key from the environment, or anything shaped like one, is in the project.
// Run: set -a; . <env file>; set +a; node scripts/scan-secrets.mjs
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const root = new URL('..', import.meta.url).pathname;
const names = ['TMDB_READ_TOKEN', 'TMDB_API_KEY', 'TVDB_API_KEY'];
const values = names.map((n) => [n, process.env[n]]).filter(([, v]) => v);
if (!values.some(([n]) => n === 'TMDB_READ_TOKEN')) { console.error('Load the key file first, there is nothing to compare with.'); process.exit(1); }

const walk = (dir) => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)]));
const files = walk(root);
let found = 0;
for (const file of files) {
  const bytes = readFileSync(file);
  for (const [name, value] of values) if (bytes.includes(value)) { console.error(`${name} found in ${file}`); found++; }
  if (/\.(js|mjs|json|html|css|svg|txt)$/.test(file) && /eyJ[\w-]{10,}\.[\w-]{10,}|api_key=\w/.test(bytes.toString())) { console.error(`key-shaped text in ${file}`); found++; }
}
console.log(`${files.length} files, ${values.length} keys, ${found} found`);
process.exit(found ? 1 : 0);
