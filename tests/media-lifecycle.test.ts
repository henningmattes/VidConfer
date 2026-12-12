import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { LocalMedia } from '../apps/web/src/media/local.ts';
import { Mesh } from '../apps/web/src/media/mesh.ts';
import {
  createHostKeys,
  createIdentity,
  issueAdmission,
  randomSecret,
  signSignal,
} from '../packages/protocol/crypto.ts';
import type { Invite } from '../packages/protocol/index.ts';

class Track {
  id = crypto.randomUUID();
  enabled = true;
  readyState = 'live';
  label = 'test';
  onended: unknown;
  constructor(readonly kind: string) {}
  stop() {
    this.readyState = 'ended';
  }
}
class Stream {
  id = crypto.randomUUID();
  constructor(private tracks: Track[]) {}
  getTracks() {
    return this.tracks;
  }
  getAudioTracks() {
    return this.tracks.filter((t) => t.kind === 'audio');
  }
  getVideoTracks() {
    return this.tracks.filter((t) => t.kind === 'video');
  }
}
const originalDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
const originalPC = Object.getOwnPropertyDescriptor(globalThis, 'RTCPeerConnection');
Object.defineProperty(globalThis, 'document', {
  configurable: true,
  value: {
    createElement: (tag: string) =>
      tag === 'canvas'
        ? {
            width: 0,
            height: 0,
            getContext: () => ({ fillRect() {}, fillText() {} }),
            captureStream: () => new Stream([new Track('video')]),
          }
        : { pause() {}, play: async () => {}, srcObject: null },
  },
});
function devices(
  getUserMedia: () => Promise<unknown>,
  getDisplayMedia: () => Promise<unknown> = getUserMedia,
) {
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { mediaDevices: { getUserMedia, getDisplayMedia } },
  });
}
function deferred() {
  let resolve!: (value: Stream) => void;
  const promise = new Promise<Stream>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}
after(() => {
  for (const [name, descriptor] of [
    ['document', originalDocument],
    ['navigator', originalNavigator],
    ['RTCPeerConnection', originalPC],
  ] as const) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else Reflect.deleteProperty(globalThis, name);
  }
});

test('a late microphone grant cannot undo a later mute', async () => {
  const permission = deferred();
  devices(() => permission.promise);
  const media = new LocalMedia();
  try {
    const request = media.setMicrophone(true);
    await media.setMicrophone(false);
    const audio = new Track('audio');
    permission.resolve(new Stream([audio]));
    await request;
    assert.equal(media.microphoneOn, false);
    assert.equal(audio.readyState, 'ended');
    assert.equal(
      [...media.streams.values()].some((s) => s.info.kind === 'audio'),
      false,
    );
  } finally {
    media.dispose();
  }
});
test('leaving while microphone permission is pending stops the eventual track', async () => {
  const permission = deferred();
  devices(() => permission.promise);
  const media = new LocalMedia();
  const request = media.setMicrophone(true);
  media.dispose();
  const audio = new Track('audio');
  permission.resolve(new Stream([audio]));
  await request;
  assert.equal(audio.readyState, 'ended');
  assert.equal(media.microphoneOn, false);
  assert.equal(media.streams.size, 0);
});
test('out-of-order device grants preserve the most recent microphone choice', async () => {
  const first = deferred();
  const second = deferred();
  let calls = 0;
  devices(() => (++calls === 1 ? first.promise : second.promise));
  const media = new LocalMedia();
  try {
    const a = media.setMicrophone(true, 'A');
    const b = media.setMicrophone(true, 'B');
    const trackB = new Track('audio');
    second.resolve(new Stream([trackB]));
    await b;
    const trackA = new Track('audio');
    first.resolve(new Stream([trackA]));
    await a;
    assert.equal(trackA.readyState, 'ended');
    assert.equal(trackB.readyState, 'live');
    assert.equal(trackB.enabled, true);
    assert.equal(media.microphoneOn, true);
  } finally {
    media.dispose();
  }
});
test('leaving during window selection closes a subsequently returned capture', async () => {
  const selection = deferred();
  devices(
    () => Promise.reject(),
    () => selection.promise,
  );
  const media = new LocalMedia();
  const request = media.share();
  media.dispose();
  const screen = new Track('video');
  selection.resolve(new Stream([screen]));
  await request;
  assert.equal(screen.readyState, 'ended');
  assert.equal(media.streams.size, 0);
});
test('concurrent display prompts reserve their slots and cannot exceed two shares', async () => {
  const one = deferred();
  const two = deferred();
  let calls = 0;
  devices(
    () => Promise.reject(),
    () => (++calls === 1 ? one.promise : two.promise),
  );
  const media = new LocalMedia();
  try {
    const a = media.share();
    const b = media.share();
    await assert.rejects(media.share(), /zwei/);
    assert.equal(calls, 2);
    one.resolve(new Stream([new Track('video')]));
    two.resolve(new Stream([new Track('video')]));
    await Promise.all([a, b]);
    assert.equal([...media.streams.values()].filter((s) => s.info.kind === 'screen').length, 2);
  } finally {
    media.dispose();
  }
});
test('cached expired admission cannot create a new peer connection despite a valid fresh possession proof', async () => {
  const keys = await createHostKeys();
  const mine = await createIdentity('Me');
  const theirs = await createIdentity('Them');
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    accessToken: randomSecret(),
    secret: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const certificate = await issueAdmission(
    invite,
    { peer: theirs.id, session: theirs.session, name: theirs.name, key: theirs.publicKey },
    'guest',
    { version: 0, locked: false, ended: false, revoked: [] },
    Date.now() + 60_000,
  );
  const media = new LocalMedia();
  let created = 0;
  Object.defineProperty(globalThis, 'RTCPeerConnection', {
    configurable: true,
    value: class {
      constructor() {
        created++;
        throw new Error('Must not be constructed');
      }
    },
  });
  const mesh = new Mesh(invite, mine, media, [], () => {});
  try {
    await mesh.register(certificate);
    const peer = (mesh as any).peers.get(theirs.id);
    peer.admission.exp = Math.floor(Date.now() / 1000) - 10;
    const token = await signSignal(theirs, {
      room: invite.roomId,
      from: theirs.id,
      to: mine.id,
      fromSession: theirs.session,
      toSession: mine.session,
      sequence: 1,
      hello: true,
      reset: true,
    });
    await mesh.receive(theirs.id, certificate, token);
    await peer.receiveQueue;
    assert.equal(created, 0);
    assert.equal(peer.pc, undefined);
  } finally {
    mesh.dispose();
    media.dispose();
  }
});
