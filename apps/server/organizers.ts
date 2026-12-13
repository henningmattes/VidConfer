// Optional organiser management (ORGANIZER_AUTH=app): login, sessions, setup links and
// the admin API. Registered only when the mode is on; otherwise the app relies on the
// reverse proxy to decide who may create rooms, exactly as before.
import type { FastifyInstance, FastifyReply, FastifyRequest } from 'fastify';
import { createHash, timingSafeEqual } from 'node:crypto';
import { addressKey } from './address.ts';
import { UUID } from '../../packages/protocol/index.ts';
import {
  AccountStore,
  NameTakenError,
  PASSWORD_MAX,
  PASSWORD_MIN,
  TOKEN_FORMAT,
  hashAccountPassword,
  isAcceptablePassword,
  isAccountName,
  verifyAccountPassword,
  type SessionAccount,
  type StoredAccount,
} from './accounts.ts';

export interface OrganizerAuthOptions {
  // Path of the account database, for example DATA_DIR/accounts.sqlite.
  database: string;
  // Defaults to true as soon as one allowed origin uses HTTPS.
  secureCookies?: boolean;
  now?: () => number;
}
export const PAGES = ['/anmelden', '/verwaltung', '/einrichten'];
const TEXT = {
  invalid: 'Ungültige Angaben.',
  login: 'Name oder Passwort ist falsch.',
  disabled: 'Dieses Konto ist deaktiviert. Bitte an die Verwaltung wenden.',
  locked: 'Zu viele Fehlversuche. Bitte später erneut versuchen.',
  rooms: 'Zum Anlegen eines Raums bitte zuerst anmelden.',
  session: 'Bitte zuerst anmelden.',
  csrf: 'Die Sitzung ist nicht mehr gültig. Bitte die Seite neu laden.',
  admin: 'Dafür ist ein Verwaltungskonto nötig.',
  link: 'Dieser Einrichtungslink ist ungültig, abgelaufen oder wurde bereits verwendet.',
  password: `Das Passwort muss mindestens ${PASSWORD_MIN} und höchstens ${PASSWORD_MAX} Zeichen lang sein.`,
  name: 'Der Name darf bis zu 64 Zeichen haben: Buchstaben ohne Umlaute, Ziffern sowie . _ @ -, am Anfang ein Buchstabe oder eine Ziffer.',
  taken: 'Dieser Name ist bereits vergeben.',
  unknown: 'Dieses Veranstalterkonto gibt es nicht.',
};

// Failed logins per account name and per address. Names are tracked whether or not the
// account exists, so a lockout reveals nothing about existing names.
export const LOGIN_LIMITS = {
  freeFailures: 5,
  baseLockMs: 60_000,
  maxLockMs: 15 * 60_000,
  addressFailures: 20,
  addressWindowMs: 15 * 60_000,
  maxEntries: 10_000,
};
export class LoginThrottle {
  private names = new Map<string, { failures: number; last: number }>();
  private addresses = new Map<string, { failures: number; since: number }>();
  constructor(private readonly now: () => number = Date.now) {}
  private nameLock(entry: { failures: number; last: number } | undefined) {
    if (!entry || entry.failures < LOGIN_LIMITS.freeFailures) return 0;
    const lock = Math.min(
      LOGIN_LIMITS.baseLockMs * 2 ** (entry.failures - LOGIN_LIMITS.freeFailures),
      LOGIN_LIMITS.maxLockMs,
    );
    return Math.max(0, entry.last + lock - this.now());
  }
  private addressLock(entry: { failures: number; since: number } | undefined) {
    if (!entry || this.now() - entry.since >= LOGIN_LIMITS.addressWindowMs) return 0;
    return entry.failures >= LOGIN_LIMITS.addressFailures
      ? entry.since + LOGIN_LIMITS.addressWindowMs - this.now()
      : 0;
  }
  // Milliseconds until the next attempt is allowed; 0 if it is allowed now.
  wait(address: string, name: string): number {
    return Math.max(
      this.nameLock(this.names.get(name.toLowerCase())),
      this.addressLock(this.addresses.get(address)),
    );
  }
  // Counted before the password check, so parallel attempts cannot exceed the limit.
  attempt(address: string, name: string): void {
    const key = name.toLowerCase();
    const known = this.names.get(key);
    if (known || this.room(this.names))
      this.names.set(key, { failures: (known?.failures || 0) + 1, last: this.now() });
    const entry = this.addresses.get(address);
    if (entry && this.now() - entry.since < LOGIN_LIMITS.addressWindowMs) entry.failures++;
    else if (entry || this.room(this.addresses))
      this.addresses.set(address, { failures: 1, since: this.now() });
  }
  succeeded(address: string, name: string): void {
    this.names.delete(name.toLowerCase());
    const entry = this.addresses.get(address);
    if (entry) entry.failures = Math.max(0, entry.failures - 1);
  }
  private room(map: Map<string, unknown>): boolean {
    if (map.size < LOGIN_LIMITS.maxEntries) return true;
    this.cleanup();
    return map.size < LOGIN_LIMITS.maxEntries;
  }
  cleanup(): void {
    for (const [key, entry] of this.names)
      if (this.now() - entry.last >= LOGIN_LIMITS.maxLockMs) this.names.delete(key);
    for (const [key, entry] of this.addresses)
      if (this.now() - entry.since >= LOGIN_LIMITS.addressWindowMs) this.addresses.delete(key);
  }
}

// The CSRF token is derived from the session token: only someone who holds the cookie
// can compute it, and it differs from the session hash kept in the database.
export const csrfToken = (session: string) =>
  createHash('sha256').update('vidconfer-csrf\0').update(session).digest('base64url');
function sameText(a: string, b: string): boolean {
  const x = Buffer.from(a);
  const y = Buffer.from(b);
  return x.length === y.length && timingSafeEqual(x, y);
}
export function organizerStatus(account: StoredAccount, now: number) {
  if (account.disabled) return 'disabled';
  if (account.passwordHash) return 'active';
  return account.setupExpiresAt !== null && account.setupExpiresAt > now ? 'invited' : 'expired';
}

export function registerOrganizerAuth(
  app: FastifyInstance,
  options: OrganizerAuthOptions & { origins: string[] },
) {
  const now = options.now || Date.now;
  const store = new AccountStore(options.database, now);
  const throttle = new LoginThrottle(now);
  const secure = options.secureCookies ?? options.origins.some((o) => o.startsWith('https://'));
  // `__Host-` binds the cookie to this exact host and path: no subdomain can set it.
  const cookieName = secure ? '__Host-vidconfer-sitzung' : 'vidconfer-sitzung';
  const cookieFlags = `Path=/; HttpOnly; SameSite=Strict${secure ? '; Secure' : ''}`;
  const readCookie = (request: FastifyRequest): string | undefined => {
    for (const part of (request.headers.cookie || '').split(';')) {
      const index = part.indexOf('=');
      if (index > 0 && part.slice(0, index).trim() === cookieName) {
        const value = part.slice(index + 1).trim();
        if (TOKEN_FORMAT.test(value)) return value;
      }
    }
  };
  const setCookie = (reply: FastifyReply, token: string) =>
    reply.header('Set-Cookie', `${cookieName}=${token}; ${cookieFlags}`);
  const clearCookie = (reply: FastifyReply) =>
    reply.header('Set-Cookie', `${cookieName}=; Max-Age=0; ${cookieFlags}`);
  const current = (request: FastifyRequest) => {
    const token = readCookie(request);
    const account = token ? store.session(token) : undefined;
    return token && account ? { token, ...account } : undefined;
  };
  const csrfValid = (request: FastifyRequest, session: string) => {
    const header = request.headers['x-csrf-token'];
    return typeof header === 'string' && sameText(header, csrfToken(session));
  };
  // Every request that changes something also needs the CSRF token, on top of the
  // Origin check for all such requests and the SameSite=Strict cookie.
  const authorize = (
    request: FastifyRequest,
    reply: FastifyReply,
    missing = TEXT.session,
  ): (SessionAccount & { token: string }) | undefined => {
    const session = current(request);
    if (!session) {
      if (readCookie(request)) clearCookie(reply);
      reply.code(401).send({ error: missing });
      return;
    }
    if (
      request.method !== 'GET' &&
      request.method !== 'HEAD' &&
      !csrfValid(request, session.token)
    ) {
      reply.code(403).send({ error: TEXT.csrf });
      return;
    }
    return session;
  };
  const requireAdmin = (request: FastifyRequest, reply: FastifyReply) => {
    const session = authorize(request, reply);
    if (session && session.role !== 'admin') {
      reply.code(403).send({ error: TEXT.admin });
      return;
    }
    return session;
  };
  const signIn = (request: FastifyRequest, reply: FastifyReply, account: StoredAccount) => {
    // A new session token on every login: a session this browser had before ends here.
    const previous = readCookie(request);
    if (previous) store.deleteSession(previous);
    const token = store.createSession(account.id);
    setCookie(reply, token);
    return { account: { name: account.name, role: account.role }, csrf: csrfToken(token) };
  };
  const view = (account: StoredAccount) => ({
    id: account.id,
    name: account.name,
    status: organizerStatus(account, now()),
    createdAt: account.createdAt,
    lastLoginAt: account.lastLoginAt,
    setupExpiresAt: account.passwordHash ? null : account.setupExpiresAt,
  });
  const strict = { config: { rateLimit: { max: 10, timeWindow: '1 minute' } } };
  const admin = { config: { rateLimit: { max: 60, timeWindow: '1 minute' } } };

  app.get('/api/auth/session', async (request, reply) => {
    const session = current(request);
    if (!session) {
      if (readCookie(request)) clearCookie(reply);
      return { account: null };
    }
    return {
      account: { name: session.name, role: session.role },
      csrf: csrfToken(session.token),
    };
  });
  app.post('/api/auth/login', strict, async (request, reply) => {
    const body = request.body as { name?: unknown; password?: unknown } | null;
    if (
      !body ||
      typeof body.name !== 'string' ||
      body.name.length > 64 ||
      typeof body.password !== 'string' ||
      body.password.length > PASSWORD_MAX
    )
      return reply.code(400).send({ error: TEXT.invalid });
    const wait = throttle.wait(addressKey(request.ip), body.name);
    if (wait > 0)
      return reply
        .code(429)
        .header('Retry-After', String(Math.ceil(wait / 1000)))
        .send({ error: TEXT.locked });
    throttle.attempt(addressKey(request.ip), body.name);
    const found = isAccountName(body.name) ? store.byName(body.name) : undefined;
    const valid = await verifyAccountPassword(body.password, found?.passwordHash);
    // The account may have changed during the check; only its current state counts.
    const account = found && store.byId(found.id);
    if (!valid || !account || account.passwordHash !== found?.passwordHash)
      return reply.code(401).send({ error: TEXT.login });
    throttle.succeeded(addressKey(request.ip), body.name);
    if (account.disabled) return reply.code(403).send({ error: TEXT.disabled });
    return signIn(request, reply, account);
  });
  app.post('/api/auth/logout', async (request, reply) => {
    const session = current(request);
    if (session) {
      if (!csrfValid(request, session.token)) return reply.code(403).send({ error: TEXT.csrf });
      store.deleteSession(session.token);
    }
    clearCookie(reply);
    return { ok: true };
  });
  // The token arrives in the request body: in the link it sits in the URL fragment,
  // which browsers never send, so it appears in no server or proxy log.
  const setupToken = (request: FastifyRequest) => {
    const token = (request.body as { token?: unknown } | null)?.token;
    return typeof token === 'string' && TOKEN_FORMAT.test(token) ? token : undefined;
  };
  app.post('/api/auth/setup-info', strict, async (request, reply) => {
    const token = setupToken(request);
    const account = token ? store.setupAccount(token) : undefined;
    if (!account) return reply.code(404).send({ error: TEXT.link });
    return { name: account.name, expiresAt: account.setupExpiresAt };
  });
  app.post('/api/auth/setup', strict, async (request, reply) => {
    const token = setupToken(request);
    const password = (request.body as { password?: unknown } | null)?.password;
    if (!token || !store.setupAccount(token)) return reply.code(404).send({ error: TEXT.link });
    if (!isAcceptablePassword(password)) return reply.code(400).send({ error: TEXT.password });
    // Checked again and used up in one transaction: a link sets a password only once.
    const account = store.completeSetup(token, await hashAccountPassword(password));
    if (!account) return reply.code(404).send({ error: TEXT.link });
    return signIn(request, reply, account);
  });

  app.get('/api/admin/organizers', admin, async (request, reply) => {
    if (!requireAdmin(request, reply)) return reply;
    return { organizers: store.list('organizer').map(view) };
  });
  app.post('/api/admin/organizers', admin, async (request, reply) => {
    if (!requireAdmin(request, reply)) return reply;
    const name = (request.body as { name?: unknown } | null)?.name;
    if (!isAccountName(name)) return reply.code(400).send({ error: TEXT.name });
    try {
      const { account, token } = store.createOrganizer(name);
      return reply.code(201).send({ organizer: view(account), setupToken: token });
    } catch (error) {
      if (error instanceof NameTakenError) return reply.code(409).send({ error: TEXT.taken });
      throw error;
    }
  });
  const change = (
    path: string,
    action: (id: string) => StoredAccount | { account: StoredAccount; token: string } | undefined,
  ) =>
    app.post<{ Params: { id: string } }>(path, admin, async (request, reply) => {
      if (!requireAdmin(request, reply)) return reply;
      const result = UUID.test(request.params.id) ? action(request.params.id) : undefined;
      if (!result) return reply.code(404).send({ error: TEXT.unknown });
      return 'token' in result
        ? { organizer: view(result.account), setupToken: result.token }
        : { organizer: view(result) };
    });
  change('/api/admin/organizers/:id/disable', (id) => store.setDisabled(id, true));
  change('/api/admin/organizers/:id/enable', (id) => store.setDisabled(id, false));
  change('/api/admin/organizers/:id/reset', (id) => store.resetOrganizer(id));
  app.delete<{ Params: { id: string } }>(
    '/api/admin/organizers/:id',
    admin,
    async (request, reply) => {
      if (!requireAdmin(request, reply)) return reply;
      if (!UUID.test(request.params.id) || !store.removeOrganizer(request.params.id))
        return reply.code(404).send({ error: TEXT.unknown });
      return { ok: true };
    },
  );

  return {
    // For POST /api/rooms: an enabled organiser or admin with a valid session and
    // CSRF token. Sends the rejection itself and returns false.
    mayCreateRoom: (request: FastifyRequest, reply: FastifyReply) =>
      !!authorize(request, reply, TEXT.rooms),
    cleanup: () => {
      store.cleanup();
      throttle.cleanup();
    },
    close: () => store.close(),
  };
}
