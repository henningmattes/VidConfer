// Accounts for the optional organiser management (ORGANIZER_AUTH=app). Nothing in this
// file is used, and no file is created, while the mode is off.
import { DatabaseSync } from 'node:sqlite';
import { closeSync, mkdirSync, openSync } from 'node:fs';
import { dirname } from 'node:path';
import { randomBytes, randomUUID, scrypt, timingSafeEqual } from 'node:crypto';
import { hashToken } from './store.ts';

export type Role = 'admin' | 'organizer';
export interface StoredAccount {
  id: string;
  name: string;
  role: Role;
  passwordHash: string | null;
  disabled: boolean;
  setupExpiresAt: number | null;
  createdAt: number;
  lastLoginAt: number | null;
}
export interface SessionAccount {
  accountId: string;
  name: string;
  role: Role;
}

// Login names: ASCII, so that SQLite's NOCASE comparison covers them completely.
export const ACCOUNT_NAME = /^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$/;
export const isAccountName = (value: unknown): value is string =>
  typeof value === 'string' && ACCOUNT_NAME.test(value);
export const PASSWORD_MIN = 10;
export const PASSWORD_MAX = 256;
export const isAcceptablePassword = (value: unknown): value is string =>
  typeof value === 'string' && [...value].length >= PASSWORD_MIN && value.length <= PASSWORD_MAX;
// Setup links and session cookies carry 256 random bits, base64url-encoded.
export const TOKEN_FORMAT = /^[A-Za-z0-9_-]{43}$/;
export const newToken = () => randomBytes(32).toString('base64url');
export const SETUP_LIFETIME_MS = 24 * 3_600_000;
export const SESSION_LIMITS: Record<Role, { idleMs: number; maxMs: number }> = {
  admin: { idleMs: 30 * 60_000, maxMs: 8 * 3_600_000 },
  organizer: { idleMs: 2 * 3_600_000, maxMs: 12 * 3_600_000 },
};
const MAX_SESSIONS_PER_ACCOUNT = 10;

// scrypt with N = 2^15, r = 8, p = 3 (32 MiB per hash), one of the OWASP-recommended
// parameter sets. The parameters are stored with each hash.
const SCRYPT = { logN: 15, r: 8, p: 3, keylen: 32 };
function derive(password: string, salt: Buffer, logN: number, r: number, p: number, keylen = 32) {
  return new Promise<Buffer>((resolve, reject) =>
    scrypt(
      password.normalize('NFC'),
      salt,
      keylen,
      { N: 2 ** logN, r, p, maxmem: 256 * 1024 * 1024 },
      (error, key) => (error ? reject(error) : resolve(key)),
    ),
  );
}
export async function hashAccountPassword(password: string): Promise<string> {
  const salt = randomBytes(16);
  const key = await derive(password, salt, SCRYPT.logN, SCRYPT.r, SCRYPT.p, SCRYPT.keylen);
  return [
    'scrypt',
    SCRYPT.logN,
    SCRYPT.r,
    SCRYPT.p,
    salt.toString('base64url'),
    key.toString('base64url'),
  ].join('$');
}
let dummyHash: Promise<string> | undefined;
// Unknown names and accounts without a password are checked against a dummy hash, so
// they take as long as a real check and do not reveal which names exist.
export async function verifyAccountPassword(
  password: string,
  stored: string | null | undefined,
): Promise<boolean> {
  const value = stored || (await (dummyHash ??= hashAccountPassword(newToken())));
  const parts = value.split('$');
  if (parts.length !== 6 || parts[0] !== 'scrypt') return false;
  const [logN, r, p] = parts.slice(1, 4).map(Number);
  if (
    ![logN, r, p].every(Number.isInteger) ||
    logN < 10 ||
    logN > 17 ||
    r < 1 ||
    r > 16 ||
    p < 1 ||
    p > 16
  )
    return false;
  const salt = Buffer.from(parts[4], 'base64url');
  const expected = Buffer.from(parts[5], 'base64url');
  if (salt.length < 16 || expected.length < 16 || expected.length > 64) return false;
  const actual = await derive(password, salt, logN, r, p, expected.length);
  return timingSafeEqual(actual, expected) && !!stored;
}

export class NameTakenError extends Error {}

type Row = Record<string, unknown>;
function account(row: Row | undefined): StoredAccount | undefined {
  if (!row) return;
  return {
    id: String(row.id),
    name: String(row.name),
    role: row.role === 'admin' ? 'admin' : 'organizer',
    passwordHash: typeof row.passwordHash === 'string' ? row.passwordHash : null,
    disabled: Number(row.disabled) === 1,
    setupExpiresAt: row.setupExpiresAt === null ? null : Number(row.setupExpiresAt),
    createdAt: Number(row.createdAt),
    lastLoginAt: row.lastLoginAt === null ? null : Number(row.lastLoginAt),
  };
}

// Admins come only from the command line on the server; organisers only from admins.
// Setup links and sessions are stored as SHA-256 hashes of their random tokens.
export class AccountStore {
  private db: DatabaseSync;
  constructor(
    path: string,
    private readonly now: () => number = Date.now,
  ) {
    if (path !== ':memory:') {
      mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
      // Created readable for its owner only; SQLite gives WAL and SHM files the same mode.
      try {
        closeSync(openSync(path, 'wx', 0o600));
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
      }
    }
    this.db = new DatabaseSync(path);
    this.db.exec(
      `PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON; PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS accounts (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, role TEXT NOT NULL CHECK (role IN ('admin', 'organizer')), passwordHash TEXT, disabled INTEGER NOT NULL DEFAULT 0, setupHash TEXT UNIQUE, setupExpiresAt INTEGER, createdAt INTEGER NOT NULL, lastLoginAt INTEGER);
      CREATE TABLE IF NOT EXISTS sessions (hash TEXT PRIMARY KEY, accountId TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE, createdAt INTEGER NOT NULL, lastSeen INTEGER NOT NULL);
      CREATE INDEX IF NOT EXISTS sessions_account ON sessions (accountId);`,
    );
    this.cleanup();
  }
  private transaction<T>(work: () => T): T {
    this.db.exec('BEGIN IMMEDIATE');
    try {
      const result = work();
      this.db.exec('COMMIT');
      return result;
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }
  byName(name: string): StoredAccount | undefined {
    return account(this.db.prepare('SELECT * FROM accounts WHERE name = ?').get(name));
  }
  byId(id: string): StoredAccount | undefined {
    return account(this.db.prepare('SELECT * FROM accounts WHERE id = ?').get(id));
  }
  list(role: Role): StoredAccount[] {
    return this.db
      .prepare('SELECT * FROM accounts WHERE role = ? ORDER BY name COLLATE NOCASE')
      .all(role)
      .map((row) => account(row)!);
  }
  private organizer(id: string): StoredAccount | undefined {
    const found = this.byId(id);
    return found?.role === 'organizer' ? found : undefined;
  }
  deleteSessions(accountId: string): void {
    this.db.prepare('DELETE FROM sessions WHERE accountId = ?').run(accountId);
  }

  // Command line only.
  setAdmin(name: string, passwordHash: string): 'created' | 'updated' {
    return this.transaction(() => {
      const existing = this.byName(name);
      if (existing && existing.role !== 'admin') throw new NameTakenError();
      if (existing) {
        this.db
          .prepare('UPDATE accounts SET passwordHash = ?, disabled = 0 WHERE id = ?')
          .run(passwordHash, existing.id);
        this.deleteSessions(existing.id);
        return 'updated';
      }
      this.db
        .prepare(
          "INSERT INTO accounts (id, name, role, passwordHash, createdAt) VALUES (?, ?, 'admin', ?, ?)",
        )
        .run(randomUUID(), name, passwordHash, this.now());
      return 'created';
    });
  }
  removeAdmin(name: string): boolean {
    return this.transaction(() => {
      const existing = this.byName(name);
      if (existing?.role !== 'admin') return false;
      this.deleteSessions(existing.id);
      this.db.prepare('DELETE FROM accounts WHERE id = ?').run(existing.id);
      return true;
    });
  }

  // Admin page.
  createOrganizer(name: string): { account: StoredAccount; token: string } {
    const token = newToken();
    const id = randomUUID();
    this.transaction(() => {
      if (this.byName(name)) throw new NameTakenError();
      this.db
        .prepare(
          "INSERT INTO accounts (id, name, role, setupHash, setupExpiresAt, createdAt) VALUES (?, ?, 'organizer', ?, ?, ?)",
        )
        .run(id, name, hashToken(token), this.now() + SETUP_LIFETIME_MS, this.now());
    });
    return { account: this.byId(id)!, token };
  }
  setDisabled(id: string, disabled: boolean): StoredAccount | undefined {
    return this.transaction(() => {
      if (!this.organizer(id)) return;
      this.db.prepare('UPDATE accounts SET disabled = ? WHERE id = ?').run(disabled ? 1 : 0, id);
      if (disabled) this.deleteSessions(id);
      return this.byId(id);
    });
  }
  // A reset ends the old password and all sessions at once; only the new link sets one.
  resetOrganizer(id: string): { account: StoredAccount; token: string } | undefined {
    const token = newToken();
    return this.transaction(() => {
      if (!this.organizer(id)) return;
      this.db
        .prepare(
          'UPDATE accounts SET passwordHash = NULL, setupHash = ?, setupExpiresAt = ? WHERE id = ?',
        )
        .run(hashToken(token), this.now() + SETUP_LIFETIME_MS, id);
      this.deleteSessions(id);
      return { account: this.byId(id)!, token };
    });
  }
  removeOrganizer(id: string): boolean {
    return this.transaction(() => {
      if (!this.organizer(id)) return false;
      this.deleteSessions(id);
      this.db.prepare('DELETE FROM accounts WHERE id = ?').run(id);
      return true;
    });
  }

  // Setup link: valid for 24 hours, once, and only for an enabled organiser.
  setupAccount(token: string): StoredAccount | undefined {
    const found = account(
      this.db
        .prepare(
          "SELECT * FROM accounts WHERE setupHash = ? AND setupExpiresAt > ? AND disabled = 0 AND role = 'organizer'",
        )
        .get(hashToken(token), this.now()),
    );
    return found;
  }
  completeSetup(token: string, passwordHash: string): StoredAccount | undefined {
    return this.transaction(() => {
      const found = this.setupAccount(token);
      if (!found) return;
      this.db
        .prepare(
          'UPDATE accounts SET passwordHash = ?, setupHash = NULL, setupExpiresAt = NULL WHERE id = ?',
        )
        .run(passwordHash, found.id);
      this.deleteSessions(found.id);
      return this.byId(found.id);
    });
  }

  // Sessions.
  createSession(accountId: string): string {
    const token = newToken();
    this.transaction(() => {
      this.db
        .prepare('INSERT INTO sessions (hash, accountId, createdAt, lastSeen) VALUES (?, ?, ?, ?)')
        .run(hashToken(token), accountId, this.now(), this.now());
      this.db
        .prepare(
          'DELETE FROM sessions WHERE accountId = ? AND hash NOT IN (SELECT hash FROM sessions WHERE accountId = ? ORDER BY createdAt DESC, rowid DESC LIMIT ?)',
        )
        .run(accountId, accountId, MAX_SESSIONS_PER_ACCOUNT);
      this.db
        .prepare('UPDATE accounts SET lastLoginAt = ? WHERE id = ?')
        .run(this.now(), accountId);
    });
    return token;
  }
  // Checks idle and absolute expiry and the account itself on every use.
  session(token: string): SessionAccount | undefined {
    const hash = hashToken(token);
    const row = this.db
      .prepare(
        'SELECT sessions.createdAt AS started, sessions.lastSeen, accounts.id, accounts.name, accounts.role, accounts.disabled, accounts.passwordHash FROM sessions JOIN accounts ON accounts.id = sessions.accountId WHERE sessions.hash = ?',
      )
      .get(hash);
    if (!row) return;
    const role: Role = row.role === 'admin' ? 'admin' : 'organizer';
    const now = this.now();
    if (
      Number(row.disabled) === 1 ||
      typeof row.passwordHash !== 'string' ||
      now - Number(row.lastSeen) >= SESSION_LIMITS[role].idleMs ||
      now - Number(row.started) >= SESSION_LIMITS[role].maxMs
    ) {
      this.deleteSession(token);
      return;
    }
    this.db.prepare('UPDATE sessions SET lastSeen = ? WHERE hash = ?').run(now, hash);
    return { accountId: String(row.id), name: String(row.name), role };
  }
  deleteSession(token: string): void {
    this.db.prepare('DELETE FROM sessions WHERE hash = ?').run(hashToken(token));
  }
  cleanup(): void {
    const now = this.now();
    this.db
      .prepare(
        `DELETE FROM sessions WHERE hash IN (SELECT sessions.hash FROM sessions LEFT JOIN accounts ON accounts.id = sessions.accountId WHERE accounts.id IS NULL OR accounts.disabled = 1 OR accounts.passwordHash IS NULL
        OR (accounts.role = 'admin' AND (sessions.lastSeen <= ? OR sessions.createdAt <= ?))
        OR (accounts.role = 'organizer' AND (sessions.lastSeen <= ? OR sessions.createdAt <= ?)))`,
      )
      .run(
        now - SESSION_LIMITS.admin.idleMs,
        now - SESSION_LIMITS.admin.maxMs,
        now - SESSION_LIMITS.organizer.idleMs,
        now - SESSION_LIMITS.organizer.maxMs,
      );
  }
  close(): void {
    this.db.close();
  }
}
