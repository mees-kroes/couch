// Writes <folder>/files.json and <folder>/version.json with a short hash over all release files in <folder>
// (excluding version.json, files.json, avatars/, t56/, art/, data/, app/ and *.apk), and the release number.
// The number also goes into js/version.js, so that a page knows which one it is itself.
// files.json is always written before version.json.
// Run: node scripts/stamp.mjs <folder> [version.json of the last release]
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

const SKIP_DIRS = new Set(['avatars', 't56', 'art', 'data', 'app']);
const SKIP_MANIFEST_FILES = new Set(['js/demo.js', 'js/old.js']); // and vendor/: only some browsers fetch that, never the app

function collectFiles(root, dir, out) {
  const entries = readdirSync(dir, { withFileTypes: true })
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  for (const entry of entries) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      collectFiles(root, join(dir, entry.name), out);
    } else if (entry.isFile()) {
      const full = join(dir, entry.name);
      const rel = relative(root, full).replace(/\\/g, '/');
      if (rel === 'version.json' || rel === 'files.json' || rel.endsWith('.apk')) continue;
      out.push([rel, full]);
    }
  }
}

export function computeBuild(folder) {
  const root = resolve(folder);
  const files = [];
  collectFiles(root, root, files);
  files.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
  const hash = createHash('sha256');
  for (const [rel, full] of files) {
    const bytes = readFileSync(full);
    hash.update(rel);
    hash.update('\0');
    hash.update(String(bytes.length));
    hash.update('\0');
    hash.update(bytes);
    hash.update('\0');
  }
  return hash.digest('hex').slice(0, 12);
}

export function buildFilesManifest(folder, { release, build }) {
  const root = resolve(folder);
  const entries = [];
  collectFiles(root, root, entries);
  const files = entries
    .filter(([rel]) => !SKIP_MANIFEST_FILES.has(rel) && !rel.startsWith('vendor/'))
    .map(([rel, full]) => {
      const buf = readFileSync(full);
      return {
        path: rel === 'index.html' ? '/' : `/${rel}`,
        bytes: buf.length,
        sha256: createHash('sha256').update(buf).digest('hex'),
      };
    })
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  // The app on a phone only compares `release`. A number can come back (going back to an older page), a build cannot.
  return { release: `${release}-${build}`, build, files };
}

const NUMBER = /RELEASE = \d+/;

export function writeVersion(folder, last = null) {
  const root = resolve(folder);
  const filesPath = join(root, 'files.json');
  const outPath = join(root, 'version.json');
  const own = join(root, 'js', 'version.js');
  const before = last?.release > 0 ? last.release : 0;
  const buildAs = (release) => {
    if (existsSync(own)) writeFileSync(own, readFileSync(own, 'utf8').replace(NUMBER, `RELEASE = ${release}`));
    return { build: computeBuild(root), release };
  };
  let version = buildAs(before);
  if (!before || version.build !== last.build) version = buildAs(before + 1);
  const manifest = buildFilesManifest(root, version);
  writeFileSync(filesPath, `${JSON.stringify(manifest)}\n`);
  writeFileSync(outPath, `${JSON.stringify(version)}\n`);
  return { ...version, path: outPath, filesPath };
}

function readLast(path) {
  try { return JSON.parse(readFileSync(path, 'utf8')); } catch { return null; }
}

if (process.argv[1] === new URL(import.meta.url).pathname) {
  const target = process.argv[2];
  if (!target) {
    console.error('Usage: node scripts/stamp.mjs <folder> [version.json of the last release]');
    process.exit(1);
  }
  const { build, release } = writeVersion(target, process.argv[3] ? readLast(process.argv[3]) : null);
  console.log(`${build} ${release}`);
}
