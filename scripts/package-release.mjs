import {
  mkdir,
  mkdtemp,
  cp,
  writeFile,
  readFile,
  rename,
  rm,
  open,
  stat,
  chmod,
} from 'node:fs/promises';
import { resolve, join, sep, basename } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
const pkg = JSON.parse(await readFile('package.json', 'utf8'));
if (!/^\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?$/.test(pkg.version))
  throw new Error('Ungültige Release-Version.');

// Optional SFU for the server mode (einrichten.sh --sfu): a Linux x86-64 binary, from
// SFU_BINARY or a default cargo output. Only an ELF file for x86-64 qualifies, never a
// Windows .exe or a binary for another platform.
async function isLinuxX64(file) {
  const handle = await open(file, 'r').catch(() => null);
  if (!handle) return false;
  try {
    const head = Buffer.alloc(20);
    const { bytesRead } = await handle.read(head, 0, 20, 0);
    return (
      bytesRead === 20 &&
      head.readUInt32BE(0) === 0x7f454c46 && // \x7fELF
      head[4] === 2 && // 64-bit
      head[5] === 1 && // little endian
      [0, 3].includes(head[7]) && // System V or Linux ABI
      [2, 3].includes(head.readUInt16LE(16)) && // executable or position-independent
      head.readUInt16LE(18) === 0x3e // x86-64
    );
  } finally {
    await handle.close();
  }
}
let sfuBinary = null;
if (process.env.SFU_BINARY) {
  sfuBinary = resolve(process.env.SFU_BINARY);
  if (!(await isLinuxX64(sfuBinary)))
    throw new Error(`SFU_BINARY ist kein Linux-Programm für x86-64: ${sfuBinary}`);
} else {
  const targets = [
    process.env.CARGO_TARGET_DIR && join(process.env.CARGO_TARGET_DIR, 'x86_64-unknown-linux-gnu'),
    process.env.CARGO_TARGET_DIR,
    'native/sfu/target/x86_64-unknown-linux-gnu',
    'native/sfu/target',
  ].filter(Boolean);
  for (const target of targets) {
    const candidate = resolve(target, 'release', 'vidconfer-sfu');
    if (await isLinuxX64(candidate)) {
      sfuBinary = candidate;
      break;
    }
  }
}
if (sfuBinary && !(await stat(sfuBinary)).isFile())
  throw new Error(`SFU_BINARY ist keine Datei: ${sfuBinary}`);

const artifacts = resolve('artifacts');
await mkdir(artifacts, { recursive: true });
const staging = await mkdtemp(join(artifacts, '.release-'));
const folder = `vidconfer-${pkg.version}`;
const destination = join(staging, folder);
const filename = `${folder}.tar.gz`;
let sfuHash = null;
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
  // SFU sources, so einrichten.sh --sfu can build exactly this release on the server
  // without a repository checkout. The whole cargo workspace is needed (sframe-check is
  // a member), but no build output, browser tests or test page.
  await mkdir(join(destination, 'native/sfu'), { recursive: true });
  for (const file of ['Cargo.toml', 'Cargo.lock'])
    await cp(join('native/sfu', file), join(destination, 'native/sfu', file));
  await cp('native/sfu/crates', join(destination, 'native/sfu/crates'), {
    recursive: true,
    filter: (source) => basename(source) !== 'target',
  });
  if (sfuBinary) {
    const target = join(destination, 'sfu', 'vidconfer-sfu');
    await mkdir(join(destination, 'sfu'));
    await cp(sfuBinary, target);
    await chmod(target, 0o755);
    sfuHash = createHash('sha256')
      .update(await readFile(target))
      .digest('hex');
    await writeFile(
      join(destination, 'sfu', 'vidconfer-sfu.sha256'),
      `${sfuHash}  vidconfer-sfu\n`,
    );
  }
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
if (sfuHash) console.log(`SFU (Linux x86-64): ${sfuBinary}\nSFU SHA-256: ${sfuHash}`);
else
  console.log(
    'Ohne fertiges SFU-Programm: einrichten.sh --sfu baut es aus native/sfu auf dem Server.\n' +
      'Fertig mitliefern: SFU_BINARY=<Linux-x86-64-Programm> npm run package:release',
  );
