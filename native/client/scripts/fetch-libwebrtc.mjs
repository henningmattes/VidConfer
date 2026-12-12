// Downloads LiveKit's prebuilt libwebrtc for webrtc-sys 0.4.0 (tag webrtc-a6e4448),
// verifies its SHA-256 and extracts it to target/webrtc/<triple>. .cargo/config.toml points
// LK_CUSTOM_WEBRTC there, so webrtc-sys never downloads an unverified archive itself.
//
//   node native/client/scripts/fetch-libwebrtc.mjs
import { createHash } from 'node:crypto';
import { createReadStream, existsSync } from 'node:fs';
import { mkdir, rename, rm, stat, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';

const ARTIFACTS = {
  'win-x64-release': {
    url: 'https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-win-x64-release.zip',
    size: 114_386_732,
    sha256: '464c2aff2ff84f78e08c205a21cff82ef093a2532cf0bd800bb34347a0f0360c',
  },
};

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const triple = process.argv[2] || 'win-x64-release';
const artifact = ARTIFACTS[triple];
if (!artifact) throw new Error(`No pinned libwebrtc artifact for ${triple}.`);
const target = resolve(root, 'target/webrtc', triple);
if (existsSync(resolve(target, 'lib'))) {
  console.log(`libwebrtc already present: ${target}`);
  process.exit(0);
}

const downloads = resolve(root, 'target/downloads');
const archive = resolve(downloads, `webrtc-${triple}.zip`);
await mkdir(downloads, { recursive: true });

async function sha256(file) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest('hex');
}

if (!existsSync(archive) || (await sha256(archive)) !== artifact.sha256) {
  console.log(`Downloading ${artifact.url} (${artifact.size} bytes) â€¦`);
  const response = await fetch(artifact.url, { redirect: 'follow' });
  if (!response.ok) throw new Error(`Download failed: HTTP ${response.status}`);
  await writeFile(`${archive}.part`, Buffer.from(await response.arrayBuffer()));
  await rename(`${archive}.part`, archive);
}
const { size } = await stat(archive);
const digest = await sha256(archive);
if (size !== artifact.size || digest !== artifact.sha256) {
  await rm(archive, { force: true });
  throw new Error(`Checksum mismatch for ${archive}: ${size} bytes, sha256 ${digest}`);
}
console.log(`Verified ${archive}: ${size} bytes, sha256 ${digest}`);

// The archive root is `<triple>/`. Extract next to the destination, then move into place.
const staging = resolve(root, 'target/webrtc/.staging');
await rm(staging, { recursive: true, force: true });
await mkdir(staging, { recursive: true });
const tar = spawnSync('tar', ['-xf', archive, '-C', staging], { stdio: 'inherit' });
if (tar.status !== 0) throw new Error('Extracting the archive failed (tar).');
await mkdir(dirname(target), { recursive: true });
await rename(resolve(staging, triple), target);
await rm(staging, { recursive: true, force: true });
console.log(`Extracted to ${target}`);
