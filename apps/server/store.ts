import { DatabaseSync } from 'node:sqlite';
import { mkdirSync } from 'node:fs';
import { dirname } from 'node:path';
import { createHash, randomBytes, scrypt as scryptCallback, timingSafeEqual } from 'node:crypto';
import { promisify } from 'node:util';
import type { JWK } from 'jose';
import type { RoomState } from '../../packages/protocol/index.ts';

const scrypt = promisify(scryptCallback);
export const hashToken = (value: string) => createHash('sha256').update(value).digest('hex');
export function matchesToken(value: string, hash: string): boolean {
  const a = Buffer.from(hashToken(value), 'hex');
  const b = Buffer.from(hash, 'hex');
  return a.length === b.length && timingSafeEqual(a, b);
}
export async function hashPassword(password: string): Promise<string> {
  const salt = randomBytes(16).toString('hex');
  return `${salt}:${((await scrypt(password, salt, 64)) as Buffer).toString('hex')}`;
}
export async function checkPassword(password: string, stored: string | null): Promise<boolean> {
  if (!stored) return true;
  const [salt, hash] = stored.split(':');
  const derived = (await scrypt(password, salt, 64)) as Buffer;
  const expected = Buffer.from(hash, 'hex');
  return derived.length === expected.length && timingSafeEqual(derived, expected);
}
export interface StoredRoom {
  id: string;
  title: string;
  expiresAt: number;
  hostPublic: JWK;
  hostHash: string;
  accessHash: string;
  passwordHash: string | null;
  state: RoomState;
}
export class RoomStore {
  private db: DatabaseSync;
  constructor(path: string) {
    if (path !== ':memory:') mkdirSync(dirname(path), { recursive: true });
    this.db = new DatabaseSync(path);
    this.db.exec(
      'PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON; CREATE TABLE IF NOT EXISTS rooms (id TEXT PRIMARY KEY, title TEXT NOT NULL, expiresAt INTEGER NOT NULL, hostPublic TEXT NOT NULL, hostHash TEXT NOT NULL, accessHash TEXT NOT NULL, passwordHash TEXT, state TEXT NOT NULL)',
    );
    this.cleanup();
  }
  create(room: StoredRoom): void {
    this.db
      .prepare('INSERT INTO rooms VALUES (?, ?, ?, ?, ?, ?, ?, ?)')
      .run(
        room.id,
        room.title,
        room.expiresAt,
        JSON.stringify(room.hostPublic),
        room.hostHash,
        room.accessHash,
        room.passwordHash,
        JSON.stringify(room.state),
      );
  }
  get(id: string): StoredRoom | undefined {
    const row = this.db
      .prepare('SELECT * FROM rooms WHERE id = ? AND expiresAt > ?')
      .get(id, Date.now());
    if (!row) return;
    return {
      ...row,
      hostPublic: JSON.parse(row.hostPublic as string),
      state: JSON.parse(row.state as string),
    } as unknown as StoredRoom;
  }
  update(room: StoredRoom): void {
    this.db
      .prepare('UPDATE rooms SET accessHash = ?, state = ? WHERE id = ?')
      .run(room.accessHash, JSON.stringify(room.state), room.id);
  }
  count(): number {
    return Number(
      this.db.prepare('SELECT COUNT(*) AS count FROM rooms WHERE expiresAt > ?').get(Date.now())
        ?.count || 0,
    );
  }
  cleanup(): void {
    this.db.prepare('DELETE FROM rooms WHERE expiresAt <= ?').run(Date.now());
  }
  close(): void {
    this.db.close();
  }
}
