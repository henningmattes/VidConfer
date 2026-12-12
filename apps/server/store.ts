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
  // Host-signed copy of `state` (VC-STATE), if the host sent one with its last command.
  stateToken?: string | null;
}
export class RoomStore {
  private db: DatabaseSync;
  constructor(path: string) {
    if (path !== ':memory:') mkdirSync(dirname(path), { recursive: true });
    this.db = new DatabaseSync(path);
    // Signed states live in their own table: the `rooms` table keeps its original
    // columns, so an older release can still open and write the same database.
    this.db.exec(
      'PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON; CREATE TABLE IF NOT EXISTS rooms (id TEXT PRIMARY KEY, title TEXT NOT NULL, expiresAt INTEGER NOT NULL, hostPublic TEXT NOT NULL, hostHash TEXT NOT NULL, accessHash TEXT NOT NULL, passwordHash TEXT, state TEXT NOT NULL); CREATE TABLE IF NOT EXISTS room_states (id TEXT PRIMARY KEY, version INTEGER NOT NULL, token TEXT NOT NULL)',
    );
    this.cleanup();
  }
  create(room: StoredRoom): void {
    this.db.exec('BEGIN');
    try {
      this.db
        .prepare(
          'INSERT INTO rooms (id, title, expiresAt, hostPublic, hostHash, accessHash, passwordHash, state) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
        )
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
      if (room.stateToken)
        this.db
          .prepare(
            'INSERT INTO room_states (id, version, token) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET version = excluded.version, token = excluded.token',
          )
          .run(room.id, room.state.version, room.stateToken);
      this.db.exec('COMMIT');
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }
  // Also counts expired rooms that are not deleted yet: their IDs stay taken.
  exists(id: string): boolean {
    return !!this.db.prepare('SELECT 1 AS found FROM rooms WHERE id = ?').get(id);
  }
  get(id: string): StoredRoom | undefined {
    const row = this.db
      .prepare(
        'SELECT rooms.*, room_states.version AS tokenVersion, room_states.token AS stateToken FROM rooms LEFT JOIN room_states ON room_states.id = rooms.id WHERE rooms.id = ? AND rooms.expiresAt > ?',
      )
      .get(id, Date.now());
    if (!row) return;
    const { tokenVersion, stateToken, ...room } = row;
    const state = JSON.parse(row.state as string) as RoomState;
    return {
      ...room,
      hostPublic: JSON.parse(row.hostPublic as string),
      state,
      // A signed state that belongs to another version, for example after an older
      // release changed the room in between, is never handed out.
      stateToken: tokenVersion === state.version ? (stateToken as string) : null,
    } as unknown as StoredRoom;
  }
  update(room: StoredRoom): void {
    this.db.exec('BEGIN');
    try {
      this.db
        .prepare('UPDATE rooms SET accessHash = ?, state = ? WHERE id = ?')
        .run(room.accessHash, JSON.stringify(room.state), room.id);
      if (room.stateToken)
        this.db
          .prepare(
            'INSERT INTO room_states (id, version, token) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET version = excluded.version, token = excluded.token',
          )
          .run(room.id, room.state.version, room.stateToken);
      else this.db.prepare('DELETE FROM room_states WHERE id = ?').run(room.id);
      this.db.exec('COMMIT');
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }
  count(): number {
    return Number(
      this.db.prepare('SELECT COUNT(*) AS count FROM rooms WHERE expiresAt > ?').get(Date.now())
        ?.count || 0,
    );
  }
  cleanup(): void {
    this.db.prepare('DELETE FROM rooms WHERE expiresAt <= ?').run(Date.now());
    this.db.exec('DELETE FROM room_states WHERE id NOT IN (SELECT id FROM rooms)');
  }
  close(): void {
    this.db.close();
  }
}
