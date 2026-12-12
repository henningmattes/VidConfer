import { readFile, readdir, mkdir, writeFile } from 'node:fs/promises';
import { resolve, basename } from 'node:path';
import { createHash } from 'node:crypto';
const lock = JSON.parse(await readFile('package-lock.json', 'utf8'));
const sections = [];
const inventory = [];
for (const [path, item] of Object.entries(lock.packages)) {
  if (!path || item.dev || !path.includes('node_modules/')) continue;
  let pkg;
  try {
    pkg = JSON.parse(await readFile(resolve(path, 'package.json'), 'utf8'));
  } catch {
    continue;
  }
  const licenseFiles = [];
  for (const name of await readdir(path)) {
    if (
      !/^(licen[sc]e|notice|third.?party.?notices|copying)(\.|$)/i.test(name) &&
      !/^thirdpartynotices/i.test(name)
    )
      continue;
    try {
      const bytes = await readFile(resolve(path, name));
      licenseFiles.push({
        name: basename(name),
        sha256: createHash('sha256').update(bytes).digest('hex'),
        // Some packages ship CRLF license files; normalise so the generated files are LF only.
        text: bytes.toString('utf8').replace(/\r\n?/g, '\n'),
      });
    } catch {
      /* Ignore directories, never execute package code. */
    }
  }
  const license =
    typeof pkg.license === 'string' ? pkg.license : pkg.license?.type || 'SEE PACKAGE NOTICES';
  inventory.push({
    name: pkg.name,
    version: pkg.version,
    license,
    files: licenseFiles.map(({ name, sha256 }) => ({ name, sha256 })),
  });
  sections.push(
    `\n${'='.repeat(72)}\n${pkg.name} ${pkg.version}\nLicense: ${license}\n${'='.repeat(72)}\n${licenseFiles.map((f) => `\n--- ${f.name} ---\n${f.text}`).join('\n') || 'License declaration: ' + license}`,
  );
}
const modelNotice = await readFile('licenses/models/NOTICE.txt', 'utf8').catch(
  () => 'See licenses/models for the Apache-2.0 model notices and original model card.',
);
// LICENSE and the model notice are checked out with CRLF on Windows (core.autocrlf);
// normalise the whole text so the generated file is identical on every platform.
const notice =
  `VidConfer third-party notices\nGenerated from package-lock.json; runtime dependencies only.\n\n${modelNotice}\n\n${await readFile('LICENSE', 'utf8')}\n\n${sections.join('\n')}`.replace(
    /\r\n?/g,
    '\n',
  );
await mkdir('licenses', { recursive: true });
await mkdir('apps/web/public/legal', { recursive: true });
await writeFile('licenses/dependencies.json', JSON.stringify(inventory, null, 2) + '\n');
await writeFile('THIRD_PARTY_NOTICES.txt', notice);
await writeFile('apps/web/public/legal/THIRD_PARTY_NOTICES.txt', notice);
console.log(`${inventory.length} Abhängigkeiten mit Lizenzdeklarationen erfasst.`);
