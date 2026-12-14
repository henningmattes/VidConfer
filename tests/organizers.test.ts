import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';
import { mkdtemp, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import WebSocket from 'ws';
import { buildServer } from '../apps/server/app.ts';
import {
  AccountStore,
  SESSION_LIMITS,
  SETUP_LIFETIME_MS,
  hashAccountPassword,
  verifyAccountPassword,
} from '../apps/server/accounts.ts';
import { LOGIN_LIMITS, LoginThrottle } from '../apps/server/organizers.ts';
import { organizerAuthMode } from '../apps/server/mode.ts';
import { createHostKeys, createIdentity } from '../packages/protocol/crypto.ts';

const origin = 'http://localhost:4310';
const ADMIN_PASSWORD = 'admin-passwort-1';
const PASSWORD = 'veranstalter-passwort';

type App = Awaited<ReturnType<typeof buildServer>>;
class Clock {
  time = Date.now();
  now = () => this.time;
  advance(ms: number) {
    this.time += ms;
  }
}
// One browser: keeps the session cookie and the CSRF token like the web page does.
class Browser {
  cookie = '';
  csrf = '';
  constructor(
    private app: App,
    public address = '127.0.0.1',
    private from = origin,
  ) {}
  async request(method: 'GET' | 'POST' | 'DELETE', url: string, payload?: object, csrf = true) {
    const response = await this.app.inject({
      method,
      url,
      payload,
      remoteAddress: this.address,
      headers: {
        origin: this.from,
        ...(this.cookie ? { cookie: this.cookie } : {}),
        ...(csrf && this.csrf && method !== 'GET' ? { 'x-csrf-token': this.csrf } : {}),
      },
    });
    const set = response.headers['set-cookie'];
    if (set) {
      const value = String(Array.isArray(set) ? set[0] : set).split(';')[0];
      this.cookie = value.endsWith('=') ? '' : value;
    }
    return response;
  }
  async login(name: string, password: string) {
    const response = await this.request('POST', '/api/auth/login', { name, password });
    if (response.statusCode === 200) this.csrf = response.json().csrf;
    return response;
  }
  async session() {
    return (await this.request('GET', '/api/auth/session')).json().account;
  }
  async createRoom(csrf = true) {
    const keys = await createHostKeys();
    return this.request('POST', '/api/rooms', { hostPublic: keys.publicKey }, csrf);
  }
}
async function fixture(options: { clock?: Clock; origins?: string[] } = {}) {
  const dir = await mkdtemp(join(tmpdir(), 'vidconfer-accounts-'));
  const database = join(dir, 'accounts.sqlite');
  const app = await buildServer({
    database: ':memory:',
    origins: options.origins || [origin],
    organizerAuth: { database, now: options.clock?.now },
  });
  // A second connection to the same file, like the command line on the server.
  const accounts = new AccountStore(database, options.clock?.now);
  accounts.setAdmin('chef', await hashAccountPassword(ADMIN_PASSWORD));
  const admin = new Browser(app, '10.1.0.1', options.origins?.[0]);
  assert.equal((await admin.login('chef', ADMIN_PASSWORD)).statusCode, 200);
  let address = 0;
  return {
    app,
    dir,
    database,
    accounts,
    admin,
    browser: () => new Browser(app, `10.2.0.${++address}`, options.origins?.[0]),
    // Admin creates an organiser; the organiser sets the password through the link.
    async organizer(name: string, password = PASSWORD) {
      const created = await admin.request('POST', '/api/admin/organizers', { name });
      assert.equal(created.statusCode, 201);
      const { organizer, setupToken } = created.json();
      const browser = new Browser(app, `10.3.0.${++address}`, options.origins?.[0]);
      const done = await browser.request('POST', '/api/auth/setup', {
        token: setupToken,
        password,
      });
      assert.equal(done.statusCode, 200);
      browser.csrf = done.json().csrf;
      return { id: organizer.id as string, browser, setupToken: setupToken as string };
    },
    async close() {
      accounts.close();
      await app.close();
      await rm(dir, { recursive: true, force: true });
    },
  };
}
const status = async (admin: Browser, name: string) =>
  (await admin.request('GET', '/api/admin/organizers'))
    .json()
    .organizers.find((o: { name: string }) => o.name === name)?.status;

test('with ORGANIZER_AUTH off nothing changes: no account routes, no flag, no account file', async () => {
  assert.equal(organizerAuthMode(undefined), 'off');
  assert.equal(organizerAuthMode(''), 'off');
  assert.equal(organizerAuthMode('off'), 'off');
  assert.equal(organizerAuthMode('app'), 'app');
  // A typo must not silently leave room creation open or closed.
  for (const value of ['App', 'on', 'true', '1', 'nginx'])
    assert.throws(() => organizerAuthMode(value), /ORGANIZER_AUTH/);
  const dir = await mkdtemp(join(tmpdir(), 'vidconfer-off-'));
  const app = await buildServer({ database: join(dir, 'rooms.sqlite'), origins: [origin] });
  try {
    const config = await app.inject('/api/config');
    assert.deepEqual(config.json(), {
      maxParticipants: 30,
      iceServers: [],
      version: '0.1.0',
      diagnostics: true,
    });
    for (const url of [
      '/api/auth/session',
      '/api/admin/organizers',
      '/anmelden',
      '/verwaltung',
      '/einrichten',
    ])
      assert.equal((await app.inject(url)).statusCode, 404, url);
    for (const url of ['/api/auth/login', '/api/auth/setup', '/api/admin/organizers'])
      assert.equal(
        (await app.inject({ method: 'POST', url, headers: { origin }, payload: {} })).statusCode,
        404,
        url,
      );
    // Rooms are created without any session or token, as before.
    const keys = await createHostKeys();
    const created = await app.inject({
      method: 'POST',
      url: '/api/rooms',
      headers: { origin },
      payload: { hostPublic: keys.publicKey },
    });
    assert.equal(created.statusCode, 201);
    assert.equal(created.headers['set-cookie'], undefined);
    assert.deepEqual(
      (await readdir(dir)).filter((f) => f.startsWith('accounts')),
      [],
    );
  } finally {
    await app.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('account passwords use per-account salts; links, sessions and passwords are stored only as hashes', async () => {
  const first = await hashAccountPassword('ein-gutes-passwort');
  const second = await hashAccountPassword('ein-gutes-passwort');
  assert.notEqual(first, second);
  assert.match(first, /^scrypt\$15\$8\$3\$[A-Za-z0-9_-]{22}\$[A-Za-z0-9_-]{43}$/);
  assert.equal(await verifyAccountPassword('ein-gutes-passwort', first), true);
  assert.equal(await verifyAccountPassword('ein-gutes-passwort ', first), false);
  assert.equal(await verifyAccountPassword('ein-gutes-passwort', null), false);
  assert.equal(await verifyAccountPassword('x', 'scrypt$99$8$3$abc$def'), false);
  const f = await fixture();
  try {
    const { browser, setupToken } = await f.organizer('anna');
    const check = new DatabaseSync(f.database);
    const rows = JSON.stringify([
      check.prepare('SELECT * FROM accounts').all(),
      check.prepare('SELECT * FROM sessions').all(),
    ]);
    check.close();
    for (const secret of [
      setupToken,
      PASSWORD,
      ADMIN_PASSWORD,
      browser.cookie.split('=')[1],
      browser.csrf,
      f.admin.cookie.split('=')[1],
    ])
      assert.ok(!rows.includes(secret));
  } finally {
    await f.close();
  }
});

test('a setup link works for 24 hours, only once and only for an enabled organiser', async () => {
  const clock = new Clock();
  const f = await fixture({ clock });
  try {
    const created = await f.admin.request('POST', '/api/admin/organizers', { name: 'Bernd' });
    assert.equal(created.statusCode, 201);
    const { organizer, setupToken } = created.json();
    assert.equal(organizer.status, 'invited');
    assert.equal(organizer.setupExpiresAt, clock.time + SETUP_LIFETIME_MS);
    const guest = f.browser();
    const info = await guest.request('POST', '/api/auth/setup-info', { token: setupToken });
    assert.deepEqual(info.json(), { name: 'Bernd', expiresAt: clock.time + SETUP_LIFETIME_MS });
    // Too short a password changes nothing; the link stays usable.
    const short = await guest.request('POST', '/api/auth/setup', {
      token: setupToken,
      password: 'kurz',
    });
    assert.equal(short.statusCode, 400);
    const done = await guest.request('POST', '/api/auth/setup', {
      token: setupToken,
      password: PASSWORD,
    });
    assert.equal(done.statusCode, 200);
    assert.deepEqual(done.json().account, { name: 'Bernd', role: 'organizer' });
    assert.ok(guest.cookie, 'signed in after setting the password');
    assert.equal(await status(f.admin, 'Bernd'), 'active');
    // Single use.
    const again = f.browser();
    for (const url of ['/api/auth/setup-info', '/api/auth/setup'])
      assert.equal(
        (await again.request('POST', url, { token: setupToken, password: 'anderes-passwort' }))
          .statusCode,
        404,
      );
    assert.equal((await again.login('Bernd', 'anderes-passwort')).statusCode, 401);
    assert.equal((await again.login('bernd', PASSWORD)).statusCode, 200, 'case-insensitive name');

    // Expiry after 24 hours.
    const late = (await f.admin.request('POST', '/api/admin/organizers', { name: 'carla' })).json();
    clock.advance(SETUP_LIFETIME_MS - 1);
    assert.equal(
      (await f.browser().request('POST', '/api/auth/setup-info', { token: late.setupToken }))
        .statusCode,
      200,
    );
    clock.advance(1);
    // The admin session has run out meanwhile.
    assert.equal(await f.admin.session(), null);
    assert.equal((await f.admin.login('chef', ADMIN_PASSWORD)).statusCode, 200);
    assert.equal(await status(f.admin, 'carla'), 'expired');
    for (const url of ['/api/auth/setup-info', '/api/auth/setup'])
      assert.equal(
        (await f.browser().request('POST', url, { token: late.setupToken, password: PASSWORD }))
          .statusCode,
        404,
      );

    // A reset ends the password and all sessions and issues a new link.
    const reset = await f.admin.request('POST', `/api/admin/organizers/${organizer.id}/reset`);
    assert.equal(reset.statusCode, 200);
    assert.equal(reset.json().organizer.status, 'invited');
    assert.notEqual(reset.json().setupToken, setupToken);
    assert.equal(await guest.session(), null);
    assert.equal(await again.session(), null);
    assert.equal((await f.browser().login('Bernd', PASSWORD)).statusCode, 401);
    // A disabled organiser cannot use a pending link.
    await f.admin.request('POST', `/api/admin/organizers/${organizer.id}/disable`);
    assert.equal(
      (
        await f.browser().request('POST', '/api/auth/setup', {
          token: reset.json().setupToken,
          password: PASSWORD,
        })
      ).statusCode,
      404,
    );
    await f.admin.request('POST', `/api/admin/organizers/${organizer.id}/enable`);
    const renewed = await f.browser().request('POST', '/api/auth/setup', {
      token: reset.json().setupToken,
      password: 'neues-passwort-123',
    });
    assert.equal(renewed.statusCode, 200);
    assert.equal((await f.browser().login('Bernd', 'neues-passwort-123')).statusCode, 200);
    // Malformed tokens never reach the database.
    for (const token of ['', 'a'.repeat(42), 'a'.repeat(44), 42, null])
      assert.equal(
        (await f.browser().request('POST', '/api/auth/setup-info', { token })).statusCode,
        404,
      );
  } finally {
    await f.close();
  }
});

test('login sets a strict session cookie, rotates it, and logout ends the session', async () => {
  const f = await fixture();
  try {
    await f.organizer('dora');
    const browser = f.browser();
    // Wrong password and unknown name get the same answer and no cookie.
    const wrong = await browser.login('dora', 'falsches-passwort');
    const unknown = await browser.login('niemand', 'falsches-passwort');
    assert.equal(wrong.statusCode, 401);
    assert.deepEqual(unknown.json(), wrong.json());
    assert.equal(wrong.headers['set-cookie'], undefined);
    const first = await browser.login('dora', PASSWORD);
    assert.equal(first.statusCode, 200);
    assert.match(
      String(first.headers['set-cookie']),
      /^vidconfer-sitzung=[A-Za-z0-9_-]{43}; Path=\/; HttpOnly; SameSite=Strict$/,
    );
    assert.equal(first.headers['cache-control'], 'no-store');
    const old = browser.cookie;
    assert.ok(!first.body.includes(old.split('=')[1]), 'the cookie value is never in a body');
    // A second login from the same browser replaces the session.
    await browser.login('dora', PASSWORD);
    assert.notEqual(browser.cookie, old);
    const stale = new Browser(f.app);
    stale.cookie = old;
    assert.equal(await stale.session(), null);
    assert.deepEqual(await browser.session(), { name: 'dora', role: 'organizer' });
    // Logout needs the CSRF token; afterwards the cookie is worthless.
    const kept = browser.cookie;
    assert.equal((await browser.request('POST', '/api/auth/logout', {}, false)).statusCode, 403);
    assert.deepEqual(await browser.session(), { name: 'dora', role: 'organizer' });
    const out = await browser.request('POST', '/api/auth/logout', {});
    assert.equal(out.statusCode, 200);
    assert.match(String(out.headers['set-cookie']), /^vidconfer-sitzung=; Max-Age=0;/);
    stale.cookie = kept;
    assert.equal(await stale.session(), null);
    stale.csrf = browser.csrf;
    assert.equal((await stale.createRoom()).statusCode, 401);
  } finally {
    await f.close();
  }
  // Behind HTTPS the cookie is Secure and host-bound.
  const secure = await fixture({ origins: ['https://video.example'] });
  try {
    assert.match(
      secure.admin.cookie,
      /^__Host-vidconfer-sitzung=[A-Za-z0-9_-]{43}$/,
      'admin signed in with a __Host- cookie',
    );
    const response = await secure.browser().login('chef', ADMIN_PASSWORD);
    assert.match(
      String(response.headers['set-cookie']),
      /^__Host-vidconfer-sitzung=[A-Za-z0-9_-]{43}; Path=\/; HttpOnly; SameSite=Strict; Secure$/,
    );
  } finally {
    await secure.close();
  }
  await assert.rejects(
    buildServer({
      database: ':memory:',
      origins: ['http://video.example'],
      organizerAuth: { database: ':memory:' },
    }),
    /HTTPS/,
  );
});

test('sessions end after idle time and after their absolute lifetime', async () => {
  const clock = new Clock();
  const f = await fixture({ clock });
  try {
    const { browser } = await f.organizer('emil');
    const { idleMs, maxMs } = SESSION_LIMITS.organizer;
    // Activity keeps a session alive, but never beyond its absolute lifetime.
    let elapsed = 0;
    while (elapsed + idleMs - 1000 < maxMs) {
      clock.advance(idleMs - 1000);
      elapsed += idleMs - 1000;
      assert.deepEqual(await browser.session(), { name: 'emil', role: 'organizer' });
    }
    clock.advance(maxMs - elapsed);
    assert.equal(await browser.session(), null);
    // Idle expiry.
    assert.equal((await browser.login('emil', PASSWORD)).statusCode, 200);
    clock.advance(idleMs);
    assert.equal(await browser.session(), null);
    assert.equal((await browser.createRoom()).statusCode, 401);
    // Admin sessions are shorter.
    const admin = f.browser();
    await admin.login('chef', ADMIN_PASSWORD);
    clock.advance(SESSION_LIMITS.admin.idleMs);
    assert.equal(await admin.session(), null);
    assert.equal((await admin.request('GET', '/api/admin/organizers')).statusCode, 401);
  } finally {
    await f.close();
  }
});

test('room creation needs an organiser session and the CSRF token; guests need no account', async () => {
  const f = await fixture();
  try {
    const anonymous = f.browser();
    const refused = await anonymous.createRoom();
    assert.equal(refused.statusCode, 401);
    assert.equal(refused.json().error, 'Zum Anlegen eines Raums bitte zuerst anmelden.');
    const { browser } = await f.organizer('frieda');
    assert.equal((await browser.createRoom(false)).statusCode, 403);
    const csrf = browser.csrf;
    browser.csrf = csrf.replace(/^./, (c) => (c === 'A' ? 'B' : 'A'));
    assert.equal((await browser.createRoom()).statusCode, 403);
    browser.csrf = csrf;
    // A foreign origin is still refused by the existing origin check.
    const foreign = new Browser(f.app, '10.9.0.1', 'https://evil.example');
    foreign.cookie = browser.cookie;
    foreign.csrf = browser.csrf;
    assert.equal((await foreign.createRoom()).statusCode, 403);
    const created = await browser.createRoom();
    assert.equal(created.statusCode, 201);
    const { room, accessToken } = created.json();
    // Admins may create rooms as well.
    assert.equal((await f.admin.createRoom()).statusCode, 201);

    // A guest with the invitation needs neither cookie nor account.
    const info = await f.app.inject({
      url: `/api/rooms/${room.id}`,
      headers: { 'x-room-access': accessToken },
    });
    assert.equal(info.statusCode, 200);
    const address = await f.app.listen({ port: 0, host: '127.0.0.1' });
    const socket = new WebSocket(`${address.replace('http:', 'ws:')}/api/rooms/${room.id}/socket`, {
      headers: { origin },
    });
    try {
      await new Promise((resolve, reject) => {
        socket.once('open', resolve);
        socket.once('error', reject);
      });
      const guest = await createIdentity('Gast');
      const hello = new Promise<{ type: string }>((resolve) =>
        socket.once('message', (data) => resolve(JSON.parse(data.toString()))),
      );
      socket.send(
        JSON.stringify({ type: 'auth', peer: guest.id, session: guest.session, accessToken }),
      );
      assert.equal((await hello).type, 'hello');
    } finally {
      socket.terminate();
    }
  } finally {
    await f.close();
  }
});

test('only admins reach the admin API, with CSRF token; admin accounts cannot be changed from the web', async () => {
  const f = await fixture();
  try {
    const { browser, id } = await f.organizer('gerd');
    assert.equal((await f.browser().request('GET', '/api/admin/organizers')).statusCode, 401);
    assert.equal((await browser.request('GET', '/api/admin/organizers')).statusCode, 403);
    assert.equal(
      (await browser.request('POST', '/api/admin/organizers', { name: 'hacker' })).statusCode,
      403,
    );
    assert.equal(
      (await browser.request('POST', `/api/admin/organizers/${id}/disable`)).statusCode,
      403,
    );
    // The admin without CSRF token.
    for (const [method, url] of [
      ['POST', '/api/admin/organizers'],
      ['POST', `/api/admin/organizers/${id}/disable`],
      ['POST', `/api/admin/organizers/${id}/reset`],
      ['DELETE', `/api/admin/organizers/${id}`],
    ] as const)
      assert.equal(
        (await f.admin.request(method, url, method === 'POST' ? { name: 'x' } : undefined, false))
          .statusCode,
        403,
        `${method} ${url}`,
      );
    assert.equal(await status(f.admin, 'gerd'), 'active');
    for (const name of ['', ' anna', 'ä', 'a b', '-x', 'x'.repeat(65), 7])
      assert.equal(
        (await f.admin.request('POST', '/api/admin/organizers', { name })).statusCode,
        400,
        String(name),
      );
    for (const name of ['GERD', 'chef', 'Chef'])
      assert.equal(
        (await f.admin.request('POST', '/api/admin/organizers', { name })).statusCode,
        409,
        name,
      );
    // The admin account itself is out of reach, as is any unknown ID.
    const adminId = f.accounts.byName('chef')!.id;
    for (const target of [adminId, crypto.randomUUID(), 'kein-uuid']) {
      for (const action of ['disable', 'enable', 'reset'])
        assert.equal(
          (await f.admin.request('POST', `/api/admin/organizers/${target}/${action}`)).statusCode,
          404,
        );
      assert.equal(
        (await f.admin.request('DELETE', `/api/admin/organizers/${target}`)).statusCode,
        404,
      );
    }
    const list = (await f.admin.request('GET', '/api/admin/organizers')).json().organizers;
    assert.deepEqual(
      list.map((o: { name: string }) => o.name),
      ['gerd'],
    );
    assert.ok(!JSON.stringify(list).includes('passwordHash'));
  } finally {
    await f.close();
  }
});

test('a disabled organiser loses all sessions and can neither sign in nor create rooms', async () => {
  const f = await fixture();
  try {
    const { browser, id } = await f.organizer('hanna');
    const other = f.browser();
    await other.login('hanna', PASSWORD);
    assert.equal(
      (await f.admin.request('POST', `/api/admin/organizers/${id}/disable`)).json().organizer
        .status,
      'disabled',
    );
    assert.equal(await browser.session(), null);
    assert.equal(await other.session(), null);
    assert.equal((await browser.createRoom()).statusCode, 401);
    const disabled = await f.browser().login('hanna', PASSWORD);
    assert.equal(disabled.statusCode, 403);
    assert.match(disabled.json().error, /deaktiviert/);
    assert.equal(disabled.headers['set-cookie'], undefined);
    // Without the right password a disabled account looks like any failed login.
    assert.equal((await f.browser().login('hanna', 'falsches-passwort')).statusCode, 401);
    await f.admin.request('POST', `/api/admin/organizers/${id}/enable`);
    assert.equal((await browser.login('hanna', PASSWORD)).statusCode, 200);
    assert.equal((await browser.createRoom()).statusCode, 201);
    // Removal ends the account and its sessions.
    assert.equal((await f.admin.request('DELETE', `/api/admin/organizers/${id}`)).statusCode, 200);
    assert.equal(await browser.session(), null);
    assert.equal((await f.browser().login('hanna', PASSWORD)).statusCode, 401);
    assert.equal(await status(f.admin, 'hanna'), undefined);
  } finally {
    await f.close();
  }
});

test('failed logins lock the name with growing back-off, without revealing which names exist', async () => {
  const clock = new Clock();
  const f = await fixture({ clock });
  try {
    await f.organizer('ida');
    // Each attempt from another address: the lock follows the name.
    for (const name of ['ida', 'niemand']) {
      for (let i = 0; i < LOGIN_LIMITS.freeFailures; i++)
        assert.equal((await f.browser().login(name, 'falsch-falsch')).statusCode, 401);
      const locked = await f.browser().login(name, name === 'ida' ? PASSWORD : 'falsch-falsch');
      assert.equal(locked.statusCode, 429, name);
      assert.equal(locked.headers['retry-after'], '60');
    }
    clock.advance(LOGIN_LIMITS.baseLockMs);
    assert.equal((await f.browser().login('ida', PASSWORD)).statusCode, 200);
    // Success resets the counter; the back-off doubles with every further failure.
    for (let i = 0; i < LOGIN_LIMITS.freeFailures; i++) await f.browser().login('ida', 'nein-nein');
    clock.advance(LOGIN_LIMITS.baseLockMs);
    await f.browser().login('ida', 'nein-nein');
    clock.advance(LOGIN_LIMITS.baseLockMs + 1000);
    assert.equal((await f.browser().login('ida', PASSWORD)).statusCode, 429);
    clock.advance(LOGIN_LIMITS.baseLockMs);
    assert.equal((await f.browser().login('ida', PASSWORD)).statusCode, 200);
    // On top, at most ten login requests per address and minute.
    const codes = [];
    const same = f.browser();
    for (let i = 0; i < 11; i++)
      codes.push((await same.login(`name${i}`, 'falsch-falsch')).statusCode);
    assert.deepEqual(codes, [...Array(10).fill(401), 429]);
  } finally {
    await f.close();
  }
});

test('the login throttle limits each address and caps the back-off', () => {
  const clock = new Clock();
  const throttle = new LoginThrottle(clock.now);
  for (let i = 0; i < LOGIN_LIMITS.addressFailures; i++) {
    assert.equal(throttle.wait('192.0.2.1', `n${i}`), 0);
    throttle.attempt('192.0.2.1', `n${i}`);
  }
  assert.ok(throttle.wait('192.0.2.1', 'neu') > 0);
  assert.equal(throttle.wait('192.0.2.2', 'neu'), 0);
  // A success gives the address one attempt back.
  throttle.succeeded('192.0.2.1', 'n0');
  assert.equal(throttle.wait('192.0.2.1', 'neu'), 0);
  clock.advance(LOGIN_LIMITS.addressWindowMs);
  throttle.cleanup();
  for (let i = 0; i < 30; i++) throttle.attempt(`198.51.100.${i}`, 'Ziel');
  assert.equal(throttle.wait('203.0.113.1', 'ziel'), LOGIN_LIMITS.maxLockMs);
});

test('no password, link, cookie or CSRF token reaches the console; headers stay strict', async () => {
  const output: string[] = [];
  const original = {
    log: console.log,
    info: console.info,
    warn: console.warn,
    error: console.error,
    debug: console.debug,
    out: process.stdout.write.bind(process.stdout),
    err: process.stderr.write.bind(process.stderr),
  };
  const capture = (...args: unknown[]) => {
    output.push(args.map(String).join(' '));
  };
  console.log = console.info = console.warn = console.error = console.debug = capture;
  process.stdout.write = ((chunk: unknown, ...rest: unknown[]) => {
    output.push(String(chunk));
    return original.out(chunk as string, ...(rest as []));
  }) as typeof process.stdout.write;
  process.stderr.write = ((chunk: unknown, ...rest: unknown[]) => {
    output.push(String(chunk));
    return original.err(chunk as string, ...(rest as []));
  }) as typeof process.stderr.write;
  let secrets: string[] = [];
  const f = await fixture();
  try {
    const { browser, setupToken } = await f.organizer('jana');
    await browser.createRoom();
    await f.browser().login('jana', 'falsches-passwort');
    await browser.request('POST', '/api/auth/logout', {});
    secrets = [setupToken, PASSWORD, ADMIN_PASSWORD, browser.csrf, f.admin.cookie.split('=')[1]];
    const page = await f.app.inject('/verwaltung');
    const root = await f.app.inject('/');
    assert.equal(page.statusCode, 200);
    assert.match(page.headers['content-type']!, /text\/html/);
    for (const name of [
      'content-security-policy',
      'x-frame-options',
      'referrer-policy',
      'cross-origin-opener-policy',
      'x-content-type-options',
    ])
      assert.equal(page.headers[name], root.headers[name], name);
    const api = await f.app.inject('/api/auth/session');
    assert.equal(api.headers['cache-control'], 'no-store');
    assert.equal(api.headers['content-security-policy'], root.headers['content-security-policy']);
    assert.equal((await f.app.inject('/api/config')).json().organizerAuth, true);
  } finally {
    Object.assign(console, {
      log: original.log,
      info: original.info,
      warn: original.warn,
      error: original.error,
      debug: original.debug,
    });
    process.stdout.write = original.out as typeof process.stdout.write;
    process.stderr.write = original.err as typeof process.stderr.write;
    await f.close();
  }
  for (const secret of secrets) assert.ok(!output.join('\n').includes(secret));
});

function cli(dataDir: string, args: string[], input = '') {
  return new Promise<{ code: number | null; out: string }>((resolve) => {
    const child = spawn(
      process.execPath,
      ['--import', 'tsx', 'apps/server/admin-cli.ts', ...args],
      {
        env: { ...process.env, DATA_DIR: dataDir, ORGANIZER_AUTH: 'app' },
        stdio: ['pipe', 'pipe', 'pipe'],
        windowsHide: true,
      },
    );
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.stderr.on('data', (d) => (out += d));
    // The command may refuse before it reads anything.
    child.stdin.on('error', () => {});
    child.stdin.end(input);
    child.on('close', (code) => resolve({ code, out }));
  });
}
test('admin accounts come only from the command line on the server', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'vidconfer-cli-'));
  try {
    const twice = `${ADMIN_PASSWORD}\n${ADMIN_PASSWORD}\n`;
    const created = await cli(dir, ['admin', 'setzen', 'chef'], twice);
    assert.equal(created.code, 0, created.out);
    assert.match(created.out, /angelegt/);
    assert.ok(!created.out.includes(ADMIN_PASSWORD));
    assert.match((await cli(dir, ['admin', 'liste'])).out, /^chef$/m);
    for (const [args, input] of [
      [['admin', 'setzen', 'chef'], `${ADMIN_PASSWORD}\nanders-anders\n`],
      [['admin', 'setzen', 'chef'], 'kurz\nkurz\n'],
      [['admin', 'setzen', 'ä'], twice],
      [['admin', 'entfernen', 'niemand'], ''],
      [['admin'], ''],
      [['veranstalter', 'liste'], ''],
    ] as const)
      assert.equal((await cli(dir, [...args], input)).code, 1, args.join(' '));
    const app = await buildServer({
      database: ':memory:',
      origins: [origin],
      organizerAuth: { database: join(dir, 'accounts.sqlite') },
    });
    try {
      const admin = new Browser(app);
      assert.equal((await admin.login('chef', ADMIN_PASSWORD)).statusCode, 200);
      // An organiser name cannot become an admin.
      const organizer = await admin.request('POST', '/api/admin/organizers', { name: 'karl' });
      assert.equal(organizer.statusCode, 201);
      assert.equal((await cli(dir, ['admin', 'setzen', 'karl'], twice)).code, 1);
      // A new password on the command line ends the admin's sessions.
      const changed = await cli(dir, ['admin', 'setzen', 'chef'], 'neu-neu-neu-1\nneu-neu-neu-1\n');
      assert.equal(changed.code, 0, changed.out);
      assert.equal(await admin.session(), null);
      assert.equal((await admin.login('chef', 'neu-neu-neu-1')).statusCode, 200);
      const removed = await cli(dir, ['admin', 'entfernen', 'chef']);
      assert.equal(removed.code, 0, removed.out);
      assert.equal(await admin.session(), null);
      assert.match((await cli(dir, ['admin', 'liste'])).out, /Keine Admin-Konten/);
    } finally {
      await app.close();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
