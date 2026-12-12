import {
  MAX_BOARD_POINTS,
  MAX_BOARD_STROKES,
  MAX_STROKE_POINTS,
  WHITEBOARD_ASPECT,
  WHITEBOARD_WIDTHS,
  type OwnStroke,
  type SnapshotStroke,
  type StrokePart,
} from '../../../packages/protocol/whiteboard.ts';

export interface Stroke {
  key: string;
  author: string;
  id: string;
  color: number;
  width: number;
  // Flat list x0, y0, x1, y1, … in board coordinates.
  points: number[];
  // The next live part this stroke accepts. Strokes from a snapshot accept none.
  nextPart: number;
}
export type BoardChange =
  | { kind: 'add'; stroke: Stroke }
  | { kind: 'append'; stroke: Stroke; from: number }
  | { kind: 'reset' };
export const strokeKey = (author: string, id: string) => `${author}:${id}`;
const REMEMBERED = 4 * MAX_BOARD_STROKES;

// Distance from a point to a polyline, in units of the board width.
function distance(points: number[], x: number, y: number): number {
  const k = 1 / WHITEBOARD_ASPECT;
  const py = y * k;
  let best = Infinity;
  for (let i = 0; i < points.length; i += 2) {
    const ax = points[i];
    const ay = points[i + 1] * k;
    const bx = i + 2 < points.length ? points[i + 2] : ax;
    const by = i + 2 < points.length ? points[i + 3] * k : ay;
    const dx = bx - ax;
    const dy = by - ay;
    const length = dx * dx + dy * dy;
    const t = length ? Math.max(0, Math.min(1, ((x - ax) * dx + (py - ay) * dy) / length)) : 0;
    best = Math.min(best, Math.hypot(x - (ax + t * dx), py - (ay + t * dy)));
  }
  return best;
}

// The whiteboard as this device knows it, in the order strokes arrived. It enforces the
// size caps for every stroke, whatever its source, and remembers removed strokes so a
// late part or snapshot cannot bring them back. Who may add or remove what is decided by
// the caller (see Conference), which knows the authenticated sender.
export class Board {
  readonly strokes = new Map<string, Stroke>();
  points = 0;
  private removed = new Set<string>();
  private listeners = new Set<(change: BoardChange) => void>();

  get full(): boolean {
    return this.points >= MAX_BOARD_POINTS || this.strokes.size >= MAX_BOARD_STROKES;
  }
  subscribe(listener: (change: BoardChange) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  private emit(change: BoardChange) {
    for (const listener of this.listeners) listener(change);
  }
  private forget(key: string) {
    this.removed.add(key);
    if (this.removed.size > REMEMBERED) this.removed.delete(this.removed.values().next().value!);
  }
  // A new stroke with its first points. Nothing happens if the stroke exists, was removed
  // before or the board is full; points beyond the caps are cut off.
  start(
    author: string,
    id: string,
    color: number,
    width: number,
    points: number[],
    nextPart = 1,
  ): Stroke | undefined {
    const key = strokeKey(author, id);
    if (this.strokes.has(key) || this.removed.has(key) || this.full || points.length < 2) return;
    const room = Math.min(MAX_STROKE_POINTS, MAX_BOARD_POINTS - this.points);
    const stroke: Stroke = {
      key,
      author,
      id,
      color,
      width,
      points: points.slice(0, 2 * room),
      nextPart,
    };
    this.strokes.set(key, stroke);
    this.points += stroke.points.length / 2;
    this.emit({ kind: 'add', stroke });
    return stroke;
  }
  // Returns how many points were accepted.
  append(key: string, points: number[]): number {
    const stroke = this.strokes.get(key);
    if (!stroke) return 0;
    const accepted = Math.max(
      0,
      Math.min(
        points.length / 2,
        MAX_STROKE_POINTS - stroke.points.length / 2,
        MAX_BOARD_POINTS - this.points,
      ),
    );
    if (!accepted) return 0;
    const from = stroke.points.length;
    stroke.points.push(...points.slice(0, 2 * accepted));
    this.points += accepted;
    this.emit({ kind: 'append', stroke, from });
    return accepted;
  }
  // A validated live part. Its author is the authenticated sender, so a part can only
  // continue that sender's own stroke, in order and with unchanged colour and width.
  applyPart(author: string, part: StrokePart): boolean {
    if (part.part === 0) return !!this.start(author, part.id, part.color, part.width, part.points);
    const stroke = this.strokes.get(strokeKey(author, part.id));
    if (
      !stroke ||
      stroke.nextPart !== part.part ||
      stroke.color !== part.color ||
      stroke.width !== part.width
    )
      return false;
    stroke.nextPart++;
    return this.append(stroke.key, part.points) > 0;
  }
  remove(key: string): boolean {
    this.forget(key);
    const stroke = this.strokes.get(key);
    if (!stroke) return false;
    this.strokes.delete(key);
    this.points -= stroke.points.length / 2;
    this.emit({ kind: 'reset' });
    return true;
  }
  // The author's own list is authoritative for its strokes: strokes it no longer has
  // disappear, without being remembered as removed (the author may still send them live).
  prune(author: string, keep: Set<string>): boolean {
    let changed = false;
    for (const [key, stroke] of this.strokes)
      if (stroke.author === author && !keep.has(stroke.id)) {
        this.strokes.delete(key);
        this.points -= stroke.points.length / 2;
        changed = true;
      }
    if (changed) this.emit({ kind: 'reset' });
    return changed;
  }
  // A stroke as its author reports it. A differing copy, for example an older one from a
  // snapshot, is replaced; a stroke removed here before stays removed.
  adopt(author: string, own: OwnStroke): boolean {
    const key = strokeKey(author, own.id);
    const nextPart = own.next || Infinity;
    const known = this.strokes.get(key);
    if (known) {
      if (known.points.length === own.points.length && known.nextPart === nextPart) return false;
      this.strokes.delete(key);
      this.points -= known.points.length / 2;
    }
    const added = !!this.start(author, own.id, own.color, own.width, own.points, nextPart);
    // A replaced copy may differ from what is painted: repaint everything.
    if (known) this.emit({ kind: 'reset' });
    return added && !known;
  }
  // Strokes of removed participants disappear with them.
  removeAuthors(authors: Iterable<string>): boolean {
    const gone = new Set(authors);
    let changed = false;
    for (const [key, stroke] of this.strokes)
      if (gone.has(stroke.author)) {
        this.strokes.delete(key);
        this.points -= stroke.points.length / 2;
        this.forget(key);
        changed = true;
      }
    if (changed) this.emit({ kind: 'reset' });
    return changed;
  }
  clear() {
    for (const key of this.strokes.keys()) this.forget(key);
    this.strokes.clear();
    this.points = 0;
    this.emit({ kind: 'reset' });
  }
  // A new session starts with an empty board and nothing remembered.
  reset() {
    this.strokes.clear();
    this.removed.clear();
    this.points = 0;
    this.emit({ kind: 'reset' });
  }
  // Adds validated snapshot strokes that are not known yet, up to the caps.
  merge(strokes: SnapshotStroke[]): number {
    let added = 0;
    for (const s of strokes) {
      if (this.full) break;
      if (this.start(s.author, s.id, s.color, s.width, s.points, Infinity)) added++;
    }
    return added;
  }
  snapshot(): SnapshotStroke[] {
    return [...this.strokes.values()].map((s) => ({
      author: s.author,
      id: s.id,
      color: s.color,
      width: s.width,
      points: [...s.points],
    }));
  }
  count(author: string): number {
    let count = 0;
    for (const s of this.strokes.values()) if (s.author === author) count++;
    return count;
  }
  lastOf(author: string): Stroke | undefined {
    let last: Stroke | undefined;
    for (const s of this.strokes.values()) if (s.author === author) last = s;
    return last;
  }
  // The newest stroke of `author` that passes within `radius` (board width units).
  hit(author: string, x: number, y: number, radius: number): Stroke | undefined {
    let found: Stroke | undefined;
    for (const s of this.strokes.values())
      if (
        s.author === author &&
        distance(s.points, x, y) <= radius + WHITEBOARD_WIDTHS[s.width].value / 2
      )
        found = s;
    return found;
  }
}
