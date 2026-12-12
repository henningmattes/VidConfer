import { cp, mkdir, readdir, readFile, unlink } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
const publicDir = resolve('apps/web/public');
const ortVersion = JSON.parse(
  await readFile('node_modules/onnxruntime-web/package.json', 'utf8'),
).version;
await mkdir(`${publicDir}/runtime/${ortVersion}`, { recursive: true });
await mkdir(`${publicDir}/models`, { recursive: true });
for (const name of await readdir(`${publicDir}/runtime/${ortVersion}`)) {
  if (name !== 'ort-wasm-simd-threaded.wasm' && name !== 'ort-wasm-simd-threaded.mjs')
    await unlink(`${publicDir}/runtime/${ortVersion}/${name}`);
}
for (const name of await readdir('node_modules/onnxruntime-web/dist')) {
  if (name === 'ort-wasm-simd-threaded.wasm' || name === 'ort-wasm-simd-threaded.mjs') {
    await cp(
      `node_modules/onnxruntime-web/dist/${name}`,
      `${publicDir}/runtime/${ortVersion}/${name}`,
    );
  }
}
const manifest = JSON.parse(await readFile('assets/models/model-manifest.json', 'utf8'));
for (const model of manifest.models || [manifest]) {
  const file = resolve('assets/models', model.file);
  const bytes = await readFile(file);
  if (createHash('sha256').update(bytes).digest('hex') !== model.sha256)
    throw new Error(`Model checksum mismatch: ${model.file}`);
  await cp(file, `${publicDir}/models/${model.file}`);
}
await cp('assets/models/model-manifest.json', `${publicDir}/models/model-manifest.json`);
await import('./licenses.mjs');
console.log('Geprüfte Modelle und lokale WASM-Laufzeit vorbereitet.');
