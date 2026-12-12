import { mkdir, mkdtemp, cp, writeFile, readFile, rename, rm } from 'node:fs/promises';
import { resolve, join, sep } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
const pkg = JSON.parse(await readFile('package.json', 'utf8'));
if (!/^\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?$/.test(pkg.version))
  throw new Error('Ungültige Release-Version.');
const artifacts = resolve('artifacts');
await mkdir(artifacts, { recursive: true });
const staging = await mkdtemp(join(artifacts, '.release-'));
const folder = `vidconfer-${pkg.version}`;
const destination = join(staging, folder);
const filename = `${folder}.tar.gz`;
try {
  await mkdir(destination);
  for (const file of [
    'package.json',
    'package-lock.json',
    'LICENSE',
    'NOTICE',
    'THIRD_PARTY_NOTICES.txt',
    'README.md',
    '.env.example',
    'SECURITY.md',
  ])
    await cp(file, join(destination, file));
  for (const dir of ['dist/server', 'apps/web/dist', 'deploy', 'licenses', 'docs'])
    await cp(dir, join(destination, dir), { recursive: true });
  const archive = join(staging, filename);
  const result = spawnSync('tar', ['-czf', archive, '-C', staging, folder], {
    stdio: 'inherit',
    windowsHide: true,
  });
  if (result.status !== 0) throw new Error('Release-Archiv konnte nicht erstellt werden.');
  await rename(archive, join(artifacts, filename));
} finally {
  const resolved = resolve(staging);
  if (!resolved.startsWith(artifacts + sep) || !resolved.startsWith(join(artifacts, '.release-')))
    throw new Error('Unsicherer Paket-Zwischenordner.');
  await rm(resolved, { recursive: true, force: true, maxRetries: 3 });
}
const hash = createHash('sha256')
  .update(await readFile(join(artifacts, filename)))
  .digest('hex');
await writeFile(join(artifacts, `${filename}.sha256`), `${hash}  ${filename}\n`);
console.log(`Serverpaket: artifacts/${filename}\nSHA-256: ${hash}`);
