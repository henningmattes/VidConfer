import { UUID, type ChatMode } from './index.ts';

// Chat messages travel only over the authenticated, DTLS-encrypted `vidconfer-control`
// data channels. The sender's name and role are never taken from the message: receivers
// use the host-signed admission of the channel's peer.
export const MAX_CHAT_TEXT = 2000;
// A sender allows itself 8 messages in any 10 seconds. Receivers allow twice as many,
// because delivery delays vary: a slow first burst and a fast second one can land in the
// same receiver window. With less than 10 seconds of variation no message a regular
// sender may send is dropped.
export const CHAT_SEND_RATE = { messages: 8, windowMs: 10_000 };
export const CHAT_RECEIVE_RATE = { messages: 16, windowMs: 10_000 };
export const CHAT_HISTORY = 500;
export interface ChatPayload {
  type: 'chat';
  id: string;
  sentAt: number;
  text: string;
}
const CHAT_KEYS = ['id', 'sentAt', 'text', 'type'];

export function cleanChatText(value: unknown): string | undefined {
  if (typeof value !== 'string' || value.length > MAX_CHAT_TEXT) return;
  const text = value
    .replace(/\r\n?/g, '\n')
    // Control characters except tab and line break, and bidirectional overrides that
    // could make a message look as if it came from somebody else.
    .replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f‪-‮⁦-⁩]/g, '')
    .trim();
  return text ? text : undefined;
}
export function parseChatPayload(value: unknown): ChatPayload | undefined {
  const m = value as Record<string, unknown> | null;
  if (
    !m ||
    typeof m !== 'object' ||
    Array.isArray(m) ||
    // Strict shape: a message that claims a sender, name or role is a forgery.
    Object.keys(m).sort().join() !== CHAT_KEYS.join() ||
    m.type !== 'chat' ||
    typeof m.id !== 'string' ||
    !UUID.test(m.id) ||
    !Number.isSafeInteger(m.sentAt) ||
    (m.sentAt as number) <= 0
  )
    return;
  const text = cleanChatText(m.text);
  return text ? { type: 'chat', id: m.id, sentAt: m.sentAt as number, text } : undefined;
}
export function mayChat(mode: ChatMode, role: 'host' | 'guest'): boolean {
  return mode === 'all' || (mode === 'host' && role === 'host');
}
// Sliding-window limit per key, for example per sending participant.
export class RateLimit {
  private hits = new Map<string, number[]>();
  constructor(
    readonly limit: number,
    readonly windowMs: number,
  ) {}
  allow(key: string, now = Date.now()): boolean {
    const recent = (this.hits.get(key) || []).filter((t) => now - t < this.windowMs);
    if (recent.length >= this.limit) {
      this.hits.set(key, recent);
      return false;
    }
    recent.push(now);
    this.hits.set(key, recent);
    return true;
  }
  clear() {
    this.hits.clear();
  }
}
