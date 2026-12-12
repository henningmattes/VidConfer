import { resolve } from 'node:path';
import { existsSync, readFileSync } from 'node:fs';
import { loadEnvFile } from 'node:process';
import { buildServer } from './app.ts';
import { organizerAuthMode } from './mode.ts';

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
// The TURN secret comes from systemd's LoadCredential (file `turn-secret`, readable only
// by this service) or, for development, from TURN_SECRET.
const credentialFile = process.env.CREDENTIALS_DIRECTORY
  ? resolve(process.env.CREDENTIALS_DIRECTORY, 'turn-secret')
  : '';
const turnSecret = (
  process.env.TURN_SECRET ||
  (credentialFile && existsSync(credentialFile) ? readFileSync(credentialFile, 'utf8') : '')
).trim();
const turnUrls = (process.env.TURN_URLS || '')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);
// Off unless ORGANIZER_AUTH=app is set; any other value stops the start.
const organizerAuth = organizerAuthMode(process.env.ORGANIZER_AUTH) === 'app';
const app = await buildServer({
  database: resolve(process.env.DATA_DIR || 'data', 'rooms.sqlite'),
  origins,
  iceServers: urls.map((url) => ({ urls: url })),
  maxRooms: Number(process.env.MAX_ROOMS || 100),
  trustProxy: process.env.TRUST_PROXY === 'true',
  turn: turnSecret ? { secret: turnSecret, urls: turnUrls } : undefined,
  ...(organizerAuth
    ? { organizerAuth: { database: resolve(process.env.DATA_DIR || 'data', 'accounts.sqlite') } }
    : {}),
});
await app.listen({ port, host });
console.log(
  `VidConfer: http://${host === '0.0.0.0' || host === '127.0.0.1' ? 'localhost' : host}:${port}`,
);
if (turnUrls.length && !turnSecret)
  console.warn('VidConfer: TURN_URLS ohne TURN_SECRET wird ignoriert; nur STUN aktiv.');
if (turnSecret)
  console.log(`VidConfer: TURN-Relay als Rückfallebene aktiv (${turnUrls.length} URLs).`);
if (organizerAuth) console.log('Veranstalterverwaltung eingeschaltet (ORGANIZER_AUTH=app).');
for (const signal of ['SIGINT', 'SIGTERM'])
  process.on(signal, () => {
    void app.close().then(() => process.exit());
  });
