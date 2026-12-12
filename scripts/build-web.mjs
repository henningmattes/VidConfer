import { build } from 'vite';
import { resolve, sep } from 'node:path';
const workspace = resolve('.');
const root = resolve(workspace, 'apps/web');
const destination = resolve(root, 'dist');
if (!destination.startsWith(workspace + sep) || destination !== resolve(workspace, 'apps/web/dist'))
  throw new Error('Unsafe build destination');
for (let attempt = 0; ; attempt++) {
  try {
    await build({
      configFile: resolve(root, 'vite.config.ts'),
      build: { outDir: destination, emptyOutDir: true },
    });
    break;
  } catch (error) {
    const details = String(error) + JSON.stringify(error?.errors || []);
    if (process.platform !== 'win32' || attempt >= 3 || !/EPERM|EBUSY/.test(details)) throw error;
    console.log('Temporäre Windows-Dateisperre im Buildordner; erneuter Versuch.');
    await new Promise((resolve) => setTimeout(resolve, (attempt + 1) * 400));
  }
}
await import('./finalize-web.mjs');
