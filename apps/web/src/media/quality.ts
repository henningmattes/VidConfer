// Sending resolution of the protected camera: fixed levels chosen by the user, or
// "auto", which steps through the same levels from room size, network statistics,
// segmentation time and the camera's own resolution. Pure logic, no DOM access.

export type ResolutionChoice = 'auto' | '360p' | '540p' | '720p';
export const RESOLUTION_CHOICES: readonly ResolutionChoice[] = ['auto', '360p', '540p', '720p'];
export const isResolutionChoice = (value: unknown): value is ResolutionChoice =>
  RESOLUTION_CHOICES.includes(value as ResolutionChoice);

export interface Profile {
  width: number;
  height: number;
  frameRate: number;
  /** Upper limit per receiving peer in bit/s. */
  bitrate: number;
}

/**
 * The levels, from low to high; the bitrate is the upper limit per receiver. 1080p
 * is deliberately missing: every peer connection encodes separately, so it would
 * multiply upload and encoder load (see docs/ARCHITECTURE.md).
 */
export const LADDER: readonly Readonly<Profile & { name: string }>[] = [
  { name: '180p', width: 320, height: 180, frameRate: 8, bitrate: 100_000 },
  { name: '360p', width: 640, height: 360, frameRate: 15, bitrate: 300_000 },
  { name: '540p', width: 960, height: 540, frameRate: 15, bitrate: 500_000 },
  { name: '720p', width: 1280, height: 720, frameRate: 20, bitrate: 800_000 },
];

export interface Room {
  participants: number;
  openMicrophones: number;
  microphoneOn: boolean;
}

/**
 * The room's upper limit: none up to eight participants, above that the sparse
 * large-room profiles. They still depend on the microphone, so that open
 * microphones keep larger pictures when many people are in the room.
 */
export function roomLimit(room: Room, microphoneOn = room.microphoneOn): Profile | null {
  if (room.participants <= 8) return null;
  if (room.participants > 16 && room.openMicrophones > 12)
    return microphoneOn
      ? { width: 384, height: 216, frameRate: 3, bitrate: 120_000 }
      : { width: 320, height: 180, frameRate: 2, bitrate: 40_000 };
  if (room.participants > 16 && room.openMicrophones > 4)
    return microphoneOn
      ? { width: 384, height: 216, frameRate: 6, bitrate: 180_000 }
      : { width: 320, height: 180, frameRate: 5, bitrate: 60_000 };
  return microphoneOn
    ? { width: 640, height: 360, frameRate: 12, bitrate: 500_000 }
    : { width: 320, height: 180, frameRate: 5, bitrate: 100_000 };
}

function limit(level: Profile, cap: Profile | null): Profile {
  const { width, height, frameRate, bitrate } = level;
  if (!cap) return { width, height, frameRate, bitrate };
  // At or above the limit the large-room profile applies unchanged.
  if (width >= cap.width) return { ...cap };
  return {
    width,
    height,
    frameRate: Math.min(frameRate, cap.frameRate),
    bitrate: Math.min(bitrate, cap.bitrate),
  };
}

const levelIndex = (choice: Exclude<ResolutionChoice, 'auto'>) =>
  LADDER.findIndex((l) => l.name === choice);

/**
 * A fixed level applies with the microphone off too. In rooms with more than eight
 * participants it is limited like an open microphone (at most 640 × 360).
 */
export function fixedProfile(choice: Exclude<ResolutionChoice, 'auto'>, room: Room): Profile {
  return limit(LADDER[levelIndex(choice)], roomLimit(room, true));
}

export interface Observation {
  /** Milliseconds, monotonic. */
  now: number;
  /** Average segmentation time per frame; undefined when no frames are segmented. */
  workerMs?: number;
  /** Height the camera actually delivers. */
  cameraHeight?: number;
  /** Connected peers. */
  peers: number;
  /** Lowest estimated available outgoing bitrate over the connections, in bit/s. */
  available?: number;
  /** Highest fraction of lost video packets reported by a receiver, 0..1. */
  loss?: number;
  /** The encoder reports that bandwidth or CPU limits the camera picture. */
  limited?: boolean;
}

/** Minimum time between two automatic changes. */
export const HOLD_MS = 10_000;
/** Headroom must last this long before stepping up. */
export const RAISE_AFTER_MS = 20_000;
const MAX_UP_HOLD_MS = 160_000;

/**
 * Automatic level: steps down on overload (two bad observations in a row, or one
 * severe), steps up after sustained headroom. Never more often than every 10 s;
 * a step up that has to be taken back soon doubles the wait before the next try.
 */
export class AutoQuality {
  level: number;
  private lastChange = Number.NEGATIVE_INFINITY;
  private lastRaise = Number.NEGATIVE_INFINITY;
  private goodSince?: number;
  private bad = 0;
  private upHold = HOLD_MS;
  /** Why the last change happened, for the local connection view. */
  reason = '';

  constructor(start = 2) {
    this.level = start;
  }

  /** Highest level for the room size and the camera. */
  ceiling(room: Room, cameraHeight?: number): number {
    let top = room.participants <= 4 ? 3 : room.participants <= 8 ? 2 : 1;
    if (cameraHeight) while (top > 0 && LADDER[top].height > cameraHeight) top--;
    return top;
  }

  profile(room: Room): Profile {
    return limit(LADDER[this.level], roomLimit(room));
  }

  /**
   * After a camera start or new connections the encoders ramp up for a while; until
   * then their limitation reports and a step are not taken into account.
   */
  settle(now: number) {
    this.lastChange = Math.max(this.lastChange, now);
    this.goodSince = undefined;
    this.bad = 0;
  }

  /** Applies room and camera limits at once, for example when people join. */
  constrain(room: Room, cameraHeight?: number, now = 0): boolean {
    const top = this.ceiling(room, cameraHeight);
    if (this.level <= top) return false;
    this.level = top;
    this.lastChange = now;
    this.goodSince = undefined;
    this.reason = 'Teilnehmerzahl oder Kamera';
    return true;
  }

  /** Returns true when the level changed. */
  observe(o: Observation, room: Room): boolean {
    if (this.constrain(room, o.cameraHeight, o.now)) return true;
    const current = this.profile(room);
    const interval = 1000 / current.frameRate;
    const loss = o.loss ?? 0;
    const overloaded =
      loss > 0.05 ||
      (o.available !== undefined && o.peers > 0 && o.available < 0.8 * current.bitrate) ||
      (o.limited === true && o.now - this.lastChange >= RAISE_AFTER_MS) ||
      (o.workerMs !== undefined && o.workerMs > 0.6 * interval);
    const severe = loss > 0.15 || (o.workerMs !== undefined && o.workerMs > interval);
    if (o.now - this.lastChange > 120_000) this.upHold = HOLD_MS;
    if (overloaded) {
      this.goodSince = undefined;
      this.bad++;
      if ((this.bad >= 2 || severe) && this.level > 0 && o.now - this.lastChange >= HOLD_MS) {
        this.level--;
        if (o.now - this.lastRaise < 60_000)
          this.upHold = Math.min(MAX_UP_HOLD_MS, this.upHold * 2);
        this.lastChange = o.now;
        this.bad = 0;
        this.reason =
          o.workerMs !== undefined && o.workerMs > 0.6 * interval ? 'Rechenzeit' : 'Netzwerk';
        return true;
      }
      return false;
    }
    this.bad = 0;
    const top = this.ceiling(room, o.cameraHeight);
    if (this.level >= top) {
      this.goodSince = undefined;
      return false;
    }
    const next = limit(LADDER[this.level + 1], roomLimit(room));
    const pixels = (next.width * next.height) / (current.width * current.height);
    const headroom =
      loss < 0.02 &&
      (o.peers === 0 || o.available === undefined || o.available >= 1.5 * next.bitrate) &&
      (o.workerMs === undefined || o.workerMs * Math.sqrt(pixels) < 0.4 * (1000 / next.frameRate));
    if (!headroom) {
      this.goodSince = undefined;
      return false;
    }
    this.goodSince ??= o.now;
    if (o.now - this.goodSince < RAISE_AFTER_MS || o.now - this.lastChange < this.upHold)
      return false;
    this.level++;
    this.lastChange = this.lastRaise = o.now;
    this.goodSince = o.now;
    this.reason = 'Reserven';
    return true;
  }
}
