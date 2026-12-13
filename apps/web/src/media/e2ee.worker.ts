/// <reference lib="webworker" />
// Encoded-frame worker of the server mode: SFrame-encrypts every outgoing audio and video
// frame and decrypts incoming ones (RFC 9605, AES_128_GCM_SHA256_128). Keys never leave
// this worker and the page; the SFU only ever sees ciphertext and the small VP8 prefix.
//
// Without a key nothing is sent: there is no plaintext fallback. Incoming frames are
// passed to the decoder only if they authenticate with the key of their KID, if the KID
// belongs to the participant whose stream they arrive on (per the host-signed member list
// of the epoch), and if their counter was not seen before.
//
// Messages from the page:
//   { type: 'epoch', epoch, key: ArrayBuffer, members: string[] }  install an epoch (receive)
//   { type: 'send', epoch, index }                                 send with this epoch
//   { type: 'forget', epoch }                                      drop an old epoch
//   { type: 'stats', id }                                          -> { type: 'stats', id, stats }
//   { type: 'transform', readable, writable, options }             createEncodedStreams fallback
// Transform options: { op: 'encrypt' | 'decrypt', kind: 'audio' | 'video', publisher? }
import {
  ReplayWindow,
  decrypt,
  deriveKeySalt,
  encrypt,
  importBaseKey,
  parseHeader,
  vp8PrefixLen,
  type SenderKey,
} from '../../../../packages/protocol/sframe.ts';

interface Options {
  op: 'encrypt' | 'decrypt';
  kind: 'audio' | 'video';
  publisher?: string;
}
interface EpochKeys {
  base: CryptoKey;
  members: string[];
  keys: Map<bigint, Promise<SenderKey>>;
}
interface EncodedFrame {
  data: ArrayBuffer;
  getMetadata?: () => { mimeType?: string };
}
interface Transformer {
  readable: ReadableStream<EncodedFrame>;
  writable: WritableStream<EncodedFrame>;
  options: Options;
  sendKeyFrameRequest?: () => Promise<void>;
}

const scope = self as unknown as DedicatedWorkerGlobalScope & {
  onrtctransform: ((event: { transformer: Transformer }) => void) | null;
};
// Same layout as memberKid() in packages/protocol/e2ee.ts: epoch number and member index.
const kidOf = (epoch: number, index: number) => (BigInt(epoch) << 8n) | BigInt(index);
const MAX_EPOCHS = 6;

const epochs = new Map<number, EpochKeys>();
let sending: { kid: bigint; key: Promise<SenderKey> } | undefined;
// One counter for all outgoing streams of this participant: (KID, CTR) stays unique.
let nextCtr = 0n;
const replay = new Map<bigint, ReplayWindow>();
// Receivers that dropped frames for lack of a key; they ask for a keyframe once it is here.
const waitingForKey = new Set<Transformer>();
const stats = {
  encrypted: { audio: 0, video: 0 },
  decrypted: { audio: 0, video: 0 },
  dropped: { noSendKey: 0, noKey: 0, badTag: 0, wrongSender: 0, replay: 0 },
  perPublisher: {} as Record<string, { audio: number; video: number; failed: number }>,
  epochs: 0,
  sendEpoch: 0,
};

function keyFor(kid: bigint): Promise<SenderKey> | undefined {
  const epoch = epochs.get(Number(kid >> 8n));
  if (!epoch) return undefined;
  let key = epoch.keys.get(kid);
  if (!key) {
    key = deriveKeySalt(epoch.base, kid);
    epoch.keys.set(kid, key);
  }
  return key;
}

scope.onmessage = async (event: MessageEvent) => {
  const m = event.data;
  if (m.type === 'epoch') {
    const base = await importBaseKey(new Uint8Array(m.key));
    epochs.set(m.epoch, { base, members: [...m.members], keys: new Map() });
    while (epochs.size > MAX_EPOCHS) epochs.delete(epochs.keys().next().value!);
    stats.epochs = epochs.size;
    for (const t of waitingForKey) void t.sendKeyFrameRequest?.().catch(() => {});
    waitingForKey.clear();
  } else if (m.type === 'send') {
    const kid = kidOf(m.epoch, m.index);
    const key = keyFor(kid);
    if (key) {
      sending = { kid, key };
      stats.sendEpoch = m.epoch;
    }
  } else if (m.type === 'forget') {
    epochs.delete(m.epoch);
    stats.epochs = epochs.size;
  } else if (m.type === 'stats') scope.postMessage({ type: 'stats', id: m.id, stats });
  else if (m.type === 'transform') attach({ ...m, options: m.options });
};

function isVp8(frame: EncodedFrame, kind: string) {
  if (kind !== 'video') return false;
  const mime = frame.getMetadata?.().mimeType;
  return !mime || /vp8/i.test(mime);
}

function encryptor(kind: 'audio' | 'video') {
  return async (
    frame: EncodedFrame,
    controller: TransformStreamDefaultController<EncodedFrame>,
  ) => {
    const current = sending;
    if (!current) {
      stats.dropped.noSendKey++;
      return; // never plaintext
    }
    const data = new Uint8Array(frame.data);
    const metaLen = isVp8(frame, kind) ? vp8PrefixLen(data) : 0;
    const ctr = nextCtr++;
    const out = await encrypt(
      await current.key,
      ctr,
      data.subarray(0, metaLen),
      data.subarray(metaLen),
    );
    frame.data = out.buffer;
    stats.encrypted[kind]++;
    controller.enqueue(frame);
  };
}

function decryptor(kind: 'audio' | 'video', publisher: string, transformer: Transformer) {
  const p = (stats.perPublisher[publisher] ??= { audio: 0, video: 0, failed: 0 });
  return async (
    frame: EncodedFrame,
    controller: TransformStreamDefaultController<EncodedFrame>,
  ) => {
    const data = new Uint8Array(frame.data);
    const metaLen = isVp8(frame, kind) ? vp8PrefixLen(data) : 0;
    let kid: bigint;
    let ctr: bigint;
    try {
      ({ kid, ctr } = parseHeader(data, metaLen));
    } catch {
      stats.dropped.badTag++;
      p.failed++;
      return;
    }
    const epoch = epochs.get(Number(kid >> 8n));
    if (!epoch) {
      stats.dropped.noKey++;
      p.failed++;
      waitingForKey.add(transformer);
      return;
    }
    // The KID must belong to the participant this stream comes from; the SFU cannot pass
    // off one participant's frames as another's.
    if (epoch.members[Number(kid & 0xffn) - 1] !== publisher) {
      stats.dropped.wrongSender++;
      p.failed++;
      return;
    }
    let window = replay.get(kid);
    if (!window) {
      if (replay.size > 512) replay.clear();
      window = new ReplayWindow();
      replay.set(kid, window);
    }
    if (!window.check(ctr)) {
      stats.dropped.replay++;
      p.failed++;
      return;
    }
    try {
      const { data: plain } = await decrypt(keyFor, data, metaLen);
      window.accept(ctr);
      frame.data = plain.buffer;
      stats.decrypted[kind]++;
      p[kind]++;
      controller.enqueue(frame);
    } catch {
      // Wrong key or tampered frame: dropped, never handed to the decoder.
      stats.dropped.badTag++;
      p.failed++;
    }
  };
}

function attach(t: Transformer) {
  const { op, kind, publisher } = t.options;
  const transform =
    op === 'encrypt' ? encryptor(kind) : decryptor(kind, String(publisher ?? ''), t);
  t.readable
    .pipeThrough(new TransformStream({ transform }))
    .pipeTo(t.writable)
    .catch(() => {
      waitingForKey.delete(t);
    });
}

scope.onrtctransform = (event) => attach(event.transformer);
