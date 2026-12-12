import { UUID, type WhiteboardMode } from './index.ts';

// The shared whiteboard travels only over the authenticated, DTLS-encrypted
// `vidconfer-control` data channels; the server never sees a stroke. The author of a live
// stroke is always the peer of the channel it arrives on, never a field of the message.

// Coordinates are integers from 0 to WHITEBOARD_SCALE on both axes of a 16:9 board, so a
// stroke looks the same at every resolution.
export const WHITEBOARD_SCALE = 10_000;
export const WHITEBOARD_ASPECT = 16 / 9;
// Messages carry the index into these fixed lists, never a free colour or width.
export const WHITEBOARD_COLORS = [
  { value: '#1f2933', name: 'Schwarz' },
  { value: '#d32f2f', name: 'Rot' },
  { value: '#1e63d6', name: 'Blau' },
  { value: '#2e7d32', name: 'Grün' },
  { value: '#e67e00', name: 'Orange' },
] as const;
// Line widths in board units, relative to the board width.
export const WHITEBOARD_WIDTHS = [
  { value: 25, name: 'Dünn' },
  { value: 80, name: 'Dick' },
] as const;
// A stroke is sent incrementally in parts of at most MAX_PART_POINTS points. Longer
// strokes continue as a new stroke. The whole board is capped; strokes beyond the cap
// are neither drawn nor accepted.
export const MAX_PART_POINTS = 64;
export const MAX_STROKE_POINTS = 1000;
export const MAX_BOARD_STROKES = 1500;
export const MAX_BOARD_POINTS = 40_000;
// A sender flushes about every 80 ms while drawing (12.5 messages per second). Receivers
// allow twice its own limit per sender, because delivery delays vary.
export const WHITEBOARD_SEND_RATE = { messages: 150, windowMs: 10_000 };
export const WHITEBOARD_RECEIVE_RATE = { messages: 300, windowMs: 10_000 };
// Snapshot requests per requesting participant; a snapshot can be a few hundred kilobytes.
export const WHITEBOARD_SYNC_RATE = { messages: 3, windowMs: 60_000 };
// A snapshot is split into data channel messages well below the 100 000 character limit
// of a control message. With the board cap it needs about ten parts.
export const SNAPSHOT_PART_CHARS = 60_000;
export const MAX_SNAPSHOT_PARTS = 32;
// IDs of recent host clears a snapshot passes on, so replays of them are ignored.
export const MAX_CLEARED = 16;

export interface StrokePart {
  type: 'wb-stroke';
  id: string;
  part: number;
  color: number;
  width: number;
  points: number[];
}
export interface StrokeRemoval {
  type: 'wb-remove';
  id: string;
}
export interface SyncRequest {
  type: 'wb-sync';
  id: string;
}
export interface SnapshotStroke {
  author: string;
  id: string;
  color: number;
  width: number;
  points: number[];
}
export interface SnapshotPart {
  type: 'wb-snapshot';
  request: string;
  part: number;
  done: boolean;
  strokes: SnapshotStroke[];
  cleared: string[];
}
export interface WhiteboardClear {
  type: 'wb-clear';
  token: string;
}
// When a data channel opens, each side hands over its own strokes. The author is the
// channel's peer; `next` is the next live part of a stroke still being drawn, else 0.
export interface OwnStroke {
  id: string;
  color: number;
  width: number;
  points: number[];
  next: number;
}
export interface OwnPart {
  type: 'wb-own';
  part: number;
  done: boolean;
  strokes: OwnStroke[];
  cleared: string[];
}

const STROKE_KEYS = ['color', 'id', 'part', 'points', 'type', 'width'].join();
const ID_KEYS = ['id', 'type'].join();
const SNAPSHOT_KEYS = ['cleared', 'done', 'part', 'request', 'strokes', 'type'].join();
const SNAPSHOT_STROKE_KEYS = ['author', 'color', 'id', 'points', 'width'].join();
const OWN_KEYS = ['cleared', 'done', 'part', 'strokes', 'type'].join();
const OWN_STROKE_KEYS = ['color', 'id', 'next', 'points', 'width'].join();
const CLEAR_KEYS = ['token', 'type'].join();

// A plain object with exactly the given keys. Extra fields, for example a claimed
// author, name or role, make a message invalid.
function shaped(value: unknown, keys: string): Record<string, unknown> | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return;
  const m = value as Record<string, unknown>;
  return Object.keys(m).sort().join() === keys ? m : undefined;
}
const isId = (value: unknown): value is string => typeof value === 'string' && UUID.test(value);
const isIndex = (value: unknown, length: number): value is number =>
  typeof value === 'number' && Number.isInteger(value) && value >= 0 && value < length;
export const isColor = (value: unknown): value is number =>
  isIndex(value, WHITEBOARD_COLORS.length);
export const isWidth = (value: unknown): value is number =>
  isIndex(value, WHITEBOARD_WIDTHS.length);
// A flat list x0, y0, x1, y1, … of 1 to `max` points with integer board coordinates.
export function isPoints(value: unknown, max: number): value is number[] {
  return (
    Array.isArray(value) &&
    value.length >= 2 &&
    value.length <= 2 * max &&
    value.length % 2 === 0 &&
    value.every(
      (v) => typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= WHITEBOARD_SCALE,
    )
  );
}
export function parseStrokePart(value: unknown): StrokePart | undefined {
  const m = shaped(value, STROKE_KEYS);
  if (
    !m ||
    m.type !== 'wb-stroke' ||
    !isId(m.id) ||
    // Every part adds at least one point, so a stroke never has more parts than points.
    !isIndex(m.part, MAX_STROKE_POINTS) ||
    !isColor(m.color) ||
    !isWidth(m.width) ||
    !isPoints(m.points, MAX_PART_POINTS)
  )
    return;
  return {
    type: 'wb-stroke',
    id: m.id,
    part: m.part,
    color: m.color,
    width: m.width,
    points: [...m.points],
  };
}
export function parseStrokeRemoval(value: unknown): StrokeRemoval | undefined {
  const m = shaped(value, ID_KEYS);
  return m && m.type === 'wb-remove' && isId(m.id) ? { type: 'wb-remove', id: m.id } : undefined;
}
export function parseSyncRequest(value: unknown): SyncRequest | undefined {
  const m = shaped(value, ID_KEYS);
  return m && m.type === 'wb-sync' && isId(m.id) ? { type: 'wb-sync', id: m.id } : undefined;
}
export function parseWhiteboardClear(value: unknown): WhiteboardClear | undefined {
  const m = shaped(value, CLEAR_KEYS);
  return m && m.type === 'wb-clear' && typeof m.token === 'string' && m.token.length < 8000
    ? { type: 'wb-clear', token: m.token }
    : undefined;
}
function parseSnapshotStroke(value: unknown): SnapshotStroke | undefined {
  const m = shaped(value, SNAPSHOT_STROKE_KEYS);
  if (
    !m ||
    !isId(m.author) ||
    !isId(m.id) ||
    !isColor(m.color) ||
    !isWidth(m.width) ||
    !isPoints(m.points, MAX_STROKE_POINTS)
  )
    return;
  return { author: m.author, id: m.id, color: m.color, width: m.width, points: [...m.points] };
}
function parseOwnStroke(value: unknown): OwnStroke | undefined {
  const m = shaped(value, OWN_STROKE_KEYS);
  if (
    !m ||
    !isId(m.id) ||
    !isColor(m.color) ||
    !isWidth(m.width) ||
    !isPoints(m.points, MAX_STROKE_POINTS) ||
    !isIndex(m.next, MAX_STROKE_POINTS)
  )
    return;
  return { id: m.id, color: m.color, width: m.width, points: [...m.points], next: m.next };
}
// The envelope shared by snapshots and own-stroke lists. One malformed stroke
// invalidates the whole part.
function parseParts<T>(
  m: Record<string, unknown> | undefined,
  type: string,
  stroke: (value: unknown) => T | undefined,
): { part: number; done: boolean; strokes: T[]; cleared: string[] } | undefined {
  if (
    !m ||
    m.type !== type ||
    !isIndex(m.part, MAX_SNAPSHOT_PARTS) ||
    typeof m.done !== 'boolean' ||
    !Array.isArray(m.strokes) ||
    m.strokes.length > MAX_BOARD_STROKES ||
    !Array.isArray(m.cleared) ||
    m.cleared.length > MAX_CLEARED ||
    !m.cleared.every(isId)
  )
    return;
  const strokes: T[] = [];
  for (const entry of m.strokes) {
    const parsed = stroke(entry);
    if (!parsed) return;
    strokes.push(parsed);
  }
  return { part: m.part, done: m.done, strokes, cleared: [...(m.cleared as string[])] };
}
// A part of a snapshot someone asked for.
export function parseSnapshotPart(value: unknown): SnapshotPart | undefined {
  const m = shaped(value, SNAPSHOT_KEYS);
  const parts = parseParts(m, 'wb-snapshot', parseSnapshotStroke);
  return parts && isId(m!.request)
    ? { type: 'wb-snapshot', request: m!.request, ...parts }
    : undefined;
}
// A part of the list of the sender's own strokes.
export function parseOwnPart(value: unknown): OwnPart | undefined {
  const parts = parseParts(shaped(value, OWN_KEYS), 'wb-own', parseOwnStroke);
  return parts ? { type: 'wb-own', ...parts } : undefined;
}
// Groups strokes so that each group fits into one message.
function groupStrokes<T>(strokes: T[], cleared: string[]): T[][] {
  const groups: T[][] = [[]];
  const room = SNAPSHOT_PART_CHARS - 200 - JSON.stringify(cleared).length;
  let size = 0;
  for (const stroke of strokes) {
    const length = JSON.stringify(stroke).length + 1;
    if (groups.at(-1)!.length && size + length > room) {
      if (groups.length >= MAX_SNAPSHOT_PARTS) break;
      groups.push([]);
      size = 0;
    }
    groups.at(-1)!.push(stroke);
    size += length;
  }
  return groups;
}
// Splits the strokes of a board into snapshot parts that each fit into one message.
export function snapshotParts(
  strokes: SnapshotStroke[],
  cleared: string[],
  request: string,
): SnapshotPart[] {
  const groups = groupStrokes(strokes, cleared);
  return groups.map((group, part) => ({
    type: 'wb-snapshot',
    request,
    part,
    done: part === groups.length - 1,
    strokes: group,
    cleared: part === 0 ? cleared.slice(-MAX_CLEARED) : [],
  }));
}
export function ownParts(strokes: OwnStroke[], cleared: string[]): OwnPart[] {
  const groups = groupStrokes(strokes, cleared);
  return groups.map((group, part) => ({
    type: 'wb-own',
    part,
    done: part === groups.length - 1,
    strokes: group,
    cleared: part === 0 ? cleared.slice(-MAX_CLEARED) : [],
  }));
}
export function mayDraw(mode: WhiteboardMode, role: 'host' | 'guest'): boolean {
  return mode === 'all' || (mode === 'host' && role === 'host');
}
// A snapshot attributes strokes to their authors on the sender's word. Receivers take it
// from the host in every mode, from a guest only while everybody may draw anyway.
export function mayShareBoard(mode: WhiteboardMode, role: 'host' | 'guest'): boolean {
  return role === 'host' || mode === 'all';
}
