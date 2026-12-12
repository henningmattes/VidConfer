import { resolve } from 'node:path';
import { existsSync } from 'node:fs';
import { loadEnvFile } from 'node:process';
import { buildServer } from './app.ts';

if (existsSync('.env')) loadEnvFile('.env');

const port = Number(process.env.PORT || 4310);
const host = process.env.HOST || '127.0.0.1';
const origins = (process.env.ALLOWED_ORIGIN || 'http://localhost:4310,http://127.0.0.1:4310')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);
const urls = (process.env.STUN_URLS || '')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);
const app = await buildServer({
  database: resolve(process.env.DATA_DIR || 'data', 'rooms.sqlite'),
  origins,
  iceServers: urls.map((url) => ({ urls: url })),
  maxRooms: Number(process.env.MAX_ROOMS || 100),
  trustProxy: process.env.TRUST_PROXY === 'true',
});
await app.listen({ port, host });
console.log(
  `VidConfer: http://${host === '0.0.0.0' || host === '127.0.0.1' ? 'localhost' : host}:${port}`,
);
for (const signal of ['SIGINT', 'SIGTERM'])
  process.on(signal, () => {
    void app.close().then(() => process.exit());
  });
