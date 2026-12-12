import { readdir, readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { brotliCompress, gzip, constants } from 'node:zlib';
import { promisify } from 'node:util';
const root = 'apps/web/dist';
const assets = (await readdir(`${root}/assets`))
  .filter((x) => /\.(js|css)$/.test(x))
  .map((x) => `/assets/${x}`);
const version = createHash('sha256')
  .update(await readFile(`${root}/index.html`))
  .digest('hex')
  .slice(0, 12);
const sw = `const CACHE='vidconfer-${version}';
const PRECACHE=${JSON.stringify(['/', '/icon.svg', '/icon-192.png', '/icon-512.png', ...assets])};
self.addEventListener('install',e=>e.waitUntil(caches.open(CACHE).then(c=>c.addAll(PRECACHE))));
self.addEventListener('activate',e=>e.waitUntil(caches.keys().then(keys=>Promise.all(keys.filter(k=>k.startsWith('vidconfer-')&&k!==CACHE).map(k=>caches.delete(k)))).then(()=>self.clients.claim())));
self.addEventListener('fetch',e=>{const r=e.request,u=new URL(r.url);if(r.method!=='GET'||u.origin!==self.location.origin||u.pathname.startsWith('/api/')||r.cache==='no-store')return;
if(r.mode==='navigate'){e.respondWith(fetch(r).catch(()=>caches.match('/')));return;}
if(u.pathname.startsWith('/assets/')||u.pathname.startsWith('/runtime/')||u.pathname.startsWith('/models/')||u.pathname.startsWith('/icon'))e.respondWith(caches.open(CACHE).then(async c=>{const old=await c.match(r);if(old)return old;const fresh=await fetch(r);if(fresh.ok)await c.put(r,fresh.clone());return fresh;}));});
`;
await writeFile(`${root}/sw.js`, sw);
const br = promisify(brotliCompress);
const gz = promisify(gzip);
async function compress(dir) {
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const file = `${dir}/${entry.name}`;
    if (entry.isDirectory()) await compress(file);
    else if (/\.(js|mjs|css|wasm|onnx|txt|html|json|svg)$/.test(entry.name)) {
      const bytes = await readFile(file);
      if (bytes.length < 1000) continue;
      await writeFile(
        `${file}.br`,
        await br(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 6 } }),
      );
      await writeFile(`${file}.gz`, await gz(bytes, { level: 8 }));
    }
  }
}
await compress(root);
console.log(
  'PWA und vorkomprimierte Dateien erstellt; kein automatischer Versionswechsel in laufenden Konferenzen.',
);
