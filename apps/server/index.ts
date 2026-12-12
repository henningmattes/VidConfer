import { resolve } from 'node:path';
import { existsSync, readFileSync } from 'node:fs';
import { loadEnvFile } from 'node:process';
import { buildServer } from './app.ts';
import { organizerAuthMode } from './mode.ts';
import { parseMediaModes } from '../../packages/protocol/index.ts';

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
// MEDIA_MODES: `p2p` (default), `sfu` or `p2p,sfu`. The SFU's control secret comes from
// systemd's LoadCredential (file `sfu-secret`) or, for development, SFU_CONTROL_SECRET.
const mediaModes = parseMediaModes(process.env.MEDIA_MODES);
const sfuSecretFile = process.env.CREDENTIALS_DIRECTORY
  ? resolve(process.env.CREDENTIALS_DIRECTORY, 'sfu-secret')
  : '';
const sfuSecret = (
  process.env.SFU_CONTROL_SECRET ||
  (sfuSecretFile && existsSync(sfuSecretFile) ? readFileSync(sfuSecretFile, 'utf8') : '')
).trim();
const sfuNumber = (name: string) =>
  process.env[name]?.trim() ? Number(process.env[name]) : undefined;
const app = await buildServer({
  database: resolve(process.env.DATA_DIR || 'data', 'rooms.sqlite'),
  origins,
  iceServers: urls.map((url) => ({ urls: url })),
  maxRooms: Number(process.env.MAX_ROOMS || 100),
  trustProxy: process.env.TRUST_PROXY === 'true',
  turn: turnSecret ? { secret: turnSecret, urls: turnUrls } : undefined,
  mediaModes,
  ...(mediaModes.includes('sfu')
    ? {
        sfu: {
          url: process.env.SFU_CONTROL_URL?.trim() || 'ws://127.0.0.1:4422/control',
          secret: sfuSecret,
          roomLimit: sfuNumber('SFU_ROOM_LIMIT'),
          maxKbps: sfuNumber('SFU_MAX_KBPS'),
        },
      }
    : {}),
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
if (mediaModes.includes('sfu'))
  console.log(`VidConfer: Servermodus (SFU) angeboten, Modi: ${mediaModes.join(', ')}.`);
for (const signal of ['SIGINT', 'SIGTERM'])
  process.on(signal, () => {
    void app.close().then(() => process.exit());
  });
