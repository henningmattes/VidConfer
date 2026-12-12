import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference } from '../apps/web/src/conference.ts';
import { Board, strokeKey } from '../apps/web/src/whiteboard.ts';
import {
  createHostKeys,
  createIdentity,
  randomSecret,
  signWhiteboardClear,
  verifyWhiteboardClear,
} from '../packages/protocol/crypto.ts';
import {
  MAX_BOARD_POINTS,
  MAX_BOARD_STROKES,
  MAX_PART_POINTS,
  MAX_STROKE_POINTS,
  WHITEBOARD_RECEIVE_RATE,
  WHITEBOARD_SEND_RATE,
  ownParts,
  parseOwnPart,
  parseSnapshotPart,
  parseStrokePart,
  snapshotParts,
  type SnapshotStroke,
} from '../packages/protocol/whiteboard.ts';
import { initialState, type Invite, type WhiteboardMode } from '../packages/protocol/index.ts';

type Sender = { peer: string; name: string; role: 'host' | 'guest' };
async function participant(role: 'host' | 'guest', whiteboard: WhiteboardMode = 'all') {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    ...(role === 'host' ? { hostPrivate: keys.privateKey } : {}),
  };
  const c = new Conference() as any;
  c.invite = invite;
  c.identity = await createIdentity(role === 'host' ? 'Gastgeberin' : 'Gast');
  c.state.host = role === 'host';
  c.state.authenticated = true;
  c.stopped = false;
  c.applyState({ ...initialState(), version: 1, whiteboard });
  c.joined = true;
  c.state.stage = 'call';
  const broadcasts: { message: any; except?: string }[] = [];
  const direct: { peer: string; message: any }[] = [];
  const open: Sender[] = [];
  // Messages pass through JSON like on the data channel.
  const wire = (message: object) => JSON.parse(JSON.stringify(message));
  c.mesh = {
    reachable: () => open.length,
    openPeers: () => open,
    broadcast: (message: object, except?: string) => {
      broadcasts.push({ message: wire(message), except });
      return open.length;
    },
    sendTo: (peer: string, message: object) => {
      direct.push({ peer, message: wire(message) });
      return true;
    },
    applyRevocations() {},
    announceDeparture: () => false,
    dispose() {},
  };
  return {
    c,
    invite,
    broadcasts,
    direct,
    open,
    hostInvite: { ...invite, hostPrivate: keys.privateKey },
  };
}
const sender = (name: string, role: 'host' | 'guest' = 'guest'): Sender => ({
  peer: crypto.randomUUID(),
  name,
  role,
});
const part = (id: string, index: number, points: number[], color = 0, width = 0) => ({
  type: 'wb-stroke',
  id,
  part: index,
  color,
  width,
  points,
});
const dot = (x = 100, y = 100) => part(crypto.randomUUID(), 0, [x, y]);
const setMode = (c: any, whiteboard: WhiteboardMode) =>
  c.applyState({ ...c.roomState, version: c.roomState.version + 1, whiteboard });
const authors = (c: any) => [...c.board.strokes.values()].map((s: any) => s.author);
const snapshotStroke = (author: string, points = [1, 2, 3, 4]): SnapshotStroke => ({
  author,
  id: crypto.randomUUID(),
  color: 0,
  width: 0,
  points,
});

test('the board enforces stroke and board caps and remembers removed strokes', () => {
  const board = new Board();
  const author = crypto.randomUUID();
  const long = Array.from({ length: 2 * (MAX_STROKE_POINTS + 50) }, () => 5);
  const first = board.start(author, crypto.randomUUID(), 0, 0, long)!;
  assert.equal(first.points.length, 2 * MAX_STROKE_POINTS);
  assert.equal(board.append(first.key, [1, 1]), 0);
  // The board cap cuts points off and then refuses new strokes.
  while (!board.full)
    board.start(
      author,
      crypto.randomUUID(),
      0,
      0,
      Array.from({ length: 2000 }, () => 7),
    );
  assert.equal(board.points, MAX_BOARD_POINTS);
  assert.equal(board.start(author, crypto.randomUUID(), 0, 0, [1, 1]), undefined);
  assert.equal(board.merge([snapshotStroke(author)]), 0);
  // A removed stroke cannot come back, neither live nor from a snapshot.
  assert.equal(board.remove(first.key), true);
  assert.equal(board.full, false);
  assert.equal(board.start(author, first.id, 0, 0, [1, 1]), undefined);
  assert.equal(board.merge([{ ...snapshotStroke(author), id: first.id }]), 0);
  board.clear();
  assert.equal(board.points, 0);
  assert.equal(board.strokes.size, 0);
  // Many tiny strokes hit the stroke cap instead.
  for (let i = 0; i < MAX_BOARD_STROKES + 10; i++)
    board.start(author, crypto.randomUUID(), 0, 0, [1, 1]);
  assert.equal(board.strokes.size, MAX_BOARD_STROKES);
  assert.equal(board.full, true);
  board.reset();
  assert.equal(board.full, false);
  // Hit testing finds only the given author's strokes.
  const other = crypto.randomUUID();
  const mine = board.start(author, crypto.randomUUID(), 0, 0, [1000, 1000, 3000, 1000])!;
  board.start(other, crypto.randomUUID(), 0, 1, [1000, 1100, 3000, 1100]);
  assert.equal(board.hit(author, 2000, 1050, 60), mine);
  assert.equal(board.hit(other, 2000, 3000, 60), undefined);
  assert.equal(board.hit(author, 2000, 3000, 60), undefined);
  assert.equal(board.lastOf(author), mine);
});

test('receivers take the author from the channel and enforce the host-signed mode', async () => {
  const { c } = await participant('guest');
  try {
    const anna = sender('Anna');
    const mallory = sender('Mallory');
    const host = sender('Gastgeberin', 'host');
    const first = dot();
    c.receiveWhiteboard(anna, first);
    assert.deepEqual(authors(c), [anna.peer]);
    assert.equal(c.state.whiteboardStrokes, 1);
    assert.equal(c.state.whiteboardActivity, 1);
    // Another sender can neither continue nor remove Anna's stroke: its key is its own.
    c.receiveWhiteboard(mallory, part(first.id, 1, [500, 500]));
    c.receiveWhiteboard(mallory, { type: 'wb-remove', id: first.id });
    assert.deepEqual(c.board.strokes.get(strokeKey(anna.peer, first.id)).points, [100, 100]);
    c.receiveWhiteboard(anna, part(first.id, 1, [500, 500]));
    assert.deepEqual(
      c.board.strokes.get(strokeKey(anna.peer, first.id)).points,
      [100, 100, 500, 500],
    );
    c.receiveWhiteboard(anna, { type: 'wb-remove', id: first.id });
    assert.equal(c.board.strokes.size, 0);

    // Only the host draws: guest strokes and removals are dropped by every receiver.
    setMode(c, 'host');
    c.receiveWhiteboard(anna, dot());
    const hostStroke = dot();
    c.receiveWhiteboard(host, hostStroke);
    assert.deepEqual(authors(c), [host.peer]);
    // Nobody draws, not even the host.
    setMode(c, 'off');
    c.receiveWhiteboard(host, dot());
    c.receiveWhiteboard(host, { type: 'wb-remove', id: hostStroke.id });
    assert.deepEqual(authors(c), [host.peer]);

    // Removed participants: their strokes vanish and later ones are ignored.
    setMode(c, 'all');
    c.receiveWhiteboard(mallory, dot());
    assert.deepEqual(authors(c), [host.peer, mallory.peer]);
    c.applyState({ ...c.roomState, version: c.roomState.version + 1, revoked: [mallory.peer] });
    assert.deepEqual(authors(c), [host.peer]);
    c.receiveWhiteboard(mallory, dot());
    assert.deepEqual(authors(c), [host.peer]);
  } finally {
    c.dispose();
  }
});

test('malformed, oversized and out-of-order strokes are dropped', async () => {
  const { c } = await participant('guest');
  try {
    const anna = sender('Anna');
    const id = crypto.randomUUID();
    const many = (n: number) => Array.from({ length: 2 * n }, (_, i) => (i * 37) % 10_000);
    for (const bad of [
      part(id, 0, many(MAX_PART_POINTS + 1)),
      part(id, 0, [1, 2], 9),
      part(id, 0, [1, 2], 0, 5),
      part(id, 0, [1, 20_000]),
      { ...part(id, 0, [1, 2]), author: crypto.randomUUID() },
      { ...part(id, 0, [1, 2]), role: 'host' },
      { type: 'wb-stroke', id, part: 0 },
    ])
      c.receiveWhiteboard(anna, bad);
    assert.equal(c.board.strokes.size, 0);
    c.receiveWhiteboard(anna, part(id, 0, [1, 2]));
    c.receiveWhiteboard(anna, part(id, 0, [3, 4]));
    c.receiveWhiteboard(anna, part(id, 2, [5, 6]));
    c.receiveWhiteboard(anna, part(id, 1, [5, 6], 1));
    c.receiveWhiteboard(anna, part(id, 1, [5, 6], 0, 1));
    assert.deepEqual(c.board.strokes.get(strokeKey(anna.peer, id)).points, [1, 2]);
    // In order, a stroke grows up to its cap and no further.
    for (let i = 1; i <= 20; i++) c.receiveWhiteboard(anna, part(id, i, many(MAX_PART_POINTS)));
    assert.equal(
      c.board.strokes.get(strokeKey(anna.peer, id)).points.length,
      2 * MAX_STROKE_POINTS,
    );
  } finally {
    c.dispose();
  }
});

test('receivers limit each sender, with headroom for everything a regular sender sends', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const { c } = await participant('guest');
  try {
    const mallory = sender('Mallory');
    const anna = sender('Anna');
    for (let i = 0; i < 2 * WHITEBOARD_RECEIVE_RATE.messages; i++)
      c.receiveWhiteboard(mallory, dot());
    assert.equal(c.board.count(mallory.peer), WHITEBOARD_RECEIVE_RATE.messages);
    c.receiveWhiteboard(anna, dot());
    assert.equal(c.board.count(anna.peer), 1);
    // Anna sends at her own maximum for 25 seconds; her first window arrives 900 ms late.
    const start = Date.now() + WHITEBOARD_RECEIVE_RATE.windowMs;
    const step = WHITEBOARD_SEND_RATE.windowMs / WHITEBOARD_SEND_RATE.messages;
    let sent = 0;
    for (let at = 0; at < 25_000; at += step) {
      t.mock.timers.setTime(
        Math.round(start + at + (at < WHITEBOARD_SEND_RATE.windowMs ? 900 : 0)),
      );
      c.receiveWhiteboard(anna, dot());
      sent++;
    }
    assert.equal(c.board.count(anna.peer), 1 + sent);
  } finally {
    c.dispose();
  }
});

test('drawing sends compact incremental parts within the own limit; undo and eraser touch only own strokes', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { c, broadcasts } = await participant('guest');
  try {
    assert.equal(c.beginStroke(9, 0, 10, 10), false);
    assert.equal(c.beginStroke(0, 7, 10, 10), false);
    assert.equal(c.beginStroke(1, 1, -50, 20_000), true);
    for (let i = 1; i <= 150; i++) {
      c.extendStroke(i * 20, 5000);
      // Tiny movements are skipped.
      c.extendStroke(i * 20 + 1, 5001);
      if (i % 5 === 0) t.mock.timers.tick(16 * 5);
    }
    c.endStroke();
    const parts = broadcasts.map((b) => b.message);
    assert.ok(parts.length > 1);
    for (const [index, message] of parts.entries()) {
      assert.deepEqual(parseStrokePart(message), message);
      assert.equal(message.part, index);
      assert.ok(message.points.length <= 2 * MAX_PART_POINTS);
    }
    const points = parts.flatMap((m) => m.points);
    assert.deepEqual(points.slice(0, 4), [0, 10_000, 20, 5000]);
    assert.equal(points.length, 2 * 151);
    const own = c.board.lastOf(c.identity.id);
    assert.deepEqual(own.points, points);
    assert.equal(c.state.whiteboardOwn, 1);

    // The eraser and undo remove only the own strokes.
    const anna = sender('Anna');
    const hers = part(crypto.randomUUID(), 0, [2000, 2000, 2400, 2000]);
    c.receiveWhiteboard(anna, hers);
    assert.equal(c.eraseAt(2200, 2000), false);
    assert.equal(c.undoStroke(), true);
    assert.deepEqual(broadcasts.at(-1)!.message, { type: 'wb-remove', id: own.id });
    assert.equal(c.undoStroke(), false);
    assert.deepEqual(authors(c), [anna.peer]);
    c.beginStroke(0, 0, 7000, 7000);
    c.endStroke();
    assert.equal(c.eraseAt(7030, 7020), true);
    assert.deepEqual(authors(c), [anna.peer]);

    // Many short strokes in a burst: the sender queues instead of exceeding its limit.
    broadcasts.length = 0;
    for (let i = 0; i < WHITEBOARD_SEND_RATE.messages + 60; i++) {
      c.beginStroke(0, 0, 100 + i, 100);
      c.endStroke();
    }
    // Some of the window was already used above.
    assert.ok(broadcasts.length < WHITEBOARD_SEND_RATE.messages);
    t.mock.timers.tick(WHITEBOARD_SEND_RATE.windowMs + 500);
    assert.equal(broadcasts.length, WHITEBOARD_SEND_RATE.messages + 60);
    assert.deepEqual(
      broadcasts.map((b) => b.message.points[0]),
      Array.from({ length: WHITEBOARD_SEND_RATE.messages + 60 }, (_, i) => 100 + i),
    );

    // A very long stroke continues as a new stroke from its last point.
    broadcasts.length = 0;
    c.board.clear();
    c.beginStroke(0, 0, 0, 0);
    for (let i = 1; i <= MAX_STROKE_POINTS + 10; i++) c.extendStroke(i * 7, (i % 2) * 50);
    c.endStroke();
    const strokes = [...c.board.strokes.values()];
    assert.equal(strokes.length, 2);
    assert.equal(strokes[0].points.length, 2 * MAX_STROKE_POINTS);
    assert.deepEqual(strokes[1].points.slice(0, 2), strokes[0].points.slice(-2));
    t.mock.timers.tick(WHITEBOARD_SEND_RATE.windowMs * 2);
    assert.deepEqual(
      new Set(broadcasts.map((b) => b.message.id)),
      new Set(strokes.map((s) => s.id)),
    );
  } finally {
    c.dispose();
  }
});

test('guests cannot draw when only the host may; a mode change stops drawing and is announced', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { c, broadcasts } = await participant('guest');
  try {
    assert.equal(c.beginStroke(0, 0, 10, 10), true);
    c.extendStroke(500, 500);
    setMode(c, 'host');
    assert.match(c.state.whiteboardAnnouncement, /Nur der Gastgeber darf zeichnen/);
    assert.equal(c.drawing, undefined);
    t.mock.timers.tick(1000);
    // Nothing of the interrupted stroke goes out any more.
    assert.equal(broadcasts.length, 0);
    assert.equal(c.beginStroke(0, 0, 10, 10), false);
    assert.equal(c.undoStroke(), false);
    assert.equal(c.eraseAt(10, 10), false);
    setMode(c, 'off');
    assert.match(c.state.whiteboardAnnouncement, /ausgeschaltet/);
    setMode(c, 'all');
    assert.match(c.state.whiteboardAnnouncement, /Alle dürfen zeichnen/);
    // The host may draw in host-only mode, but not when the whiteboard is off.
    const host = await participant('host', 'host');
    try {
      assert.equal(host.c.beginStroke(0, 0, 10, 10), true);
      host.c.endStroke();
      assert.equal(host.broadcasts.length, 1);
      setMode(host.c, 'off');
      assert.equal(host.c.beginStroke(0, 0, 10, 10), false);
    } finally {
      host.c.dispose();
    }
  } finally {
    c.dispose();
  }
});

test('host clears are verified, applied once and passed on; forged clears and replays are ignored', async () => {
  const { c, invite, hostInvite, broadcasts } = await participant('guest');
  try {
    const anna = sender('Anna');
    const relay = crypto.randomUUID();
    c.receiveWhiteboard(anna, dot());
    const forger = await createHostKeys();
    const forged = await signWhiteboardClear({ ...invite, hostPrivate: forger.privateKey });
    await c.receiveWhiteboardClear(forged, relay);
    assert.equal(c.board.strokes.size, 1);
    assert.match(c.state.toast, /ungültige Gastgebernachricht/);
    assert.equal(broadcasts.length, 0);

    const token = await signWhiteboardClear(hostInvite);
    await c.receiveWhiteboardClear(token, relay);
    assert.equal(c.board.strokes.size, 0);
    assert.match(c.state.whiteboardAnnouncement, /Gastgeber hat das Whiteboard für alle gelöscht/);
    assert.deepEqual(broadcasts, [{ message: { type: 'wb-clear', token }, except: relay }]);
    // A replay, from anyone, does not wipe what was drawn afterwards.
    c.receiveWhiteboard(anna, dot());
    await c.receiveWhiteboardClear(token, crypto.randomUUID());
    assert.equal(c.board.strokes.size, 1);
    assert.equal(broadcasts.length, 1);
    // Through the data channel message as well.
    c.receiveWhiteboard(anna, { type: 'wb-clear', token });
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(c.board.strokes.size, 1);

    // A clear during drawing ends the own stroke.
    const announced = c.state.whiteboardAnnouncement;
    c.beginStroke(0, 0, 10, 10);
    await c.receiveWhiteboardClear(await signWhiteboardClear(hostInvite), relay);
    assert.equal(c.drawing, undefined);
    assert.equal(c.board.strokes.size, 0);
    // The same text again differs invisibly, so screen readers announce it again.
    assert.notEqual(c.state.whiteboardAnnouncement, announced);
    assert.equal(c.state.whiteboardAnnouncement.trim(), announced.trim());
    // Guests cannot clear.
    const before = broadcasts.length;
    await c.clearWhiteboard();
    assert.equal(broadcasts.length, before);
  } finally {
    c.dispose();
  }
  const host = await participant('host');
  try {
    host.c.receiveWhiteboard(sender('Anna'), dot());
    await host.c.clearWhiteboard();
    assert.equal(host.c.board.strokes.size, 0);
    const sent = host.broadcasts.at(-1)!.message;
    assert.equal(sent.type, 'wb-clear');
    await verifyWhiteboardClear(sent.token, host.invite.hostPublic, host.invite.roomId);
  } finally {
    host.c.dispose();
  }
});

test('a late joiner asks the host first and accepts only the snapshot it asked for, validated and capped', async () => {
  const { c, direct, open, hostInvite } = await participant('guest');
  try {
    const host = sender('Gastgeberin', 'host');
    const ben = sender('Ben');
    const gone = sender('Entfernt');
    c.beginBoardSync(true);
    assert.equal(c.state.whiteboardLoading, true);
    open.push(ben, host);
    c.requestBoard();
    assert.deepEqual(
      direct.map((d) => [d.peer, d.message.type]),
      [[host.peer, 'wb-sync']],
    );
    const request = direct[0].message.id;
    const before = await signWhiteboardClear(hostInvite);
    const strokes = [
      snapshotStroke(ben.peer),
      snapshotStroke(host.peer),
      snapshotStroke(gone.peer),
      // Nobody else speaks for this device's own strokes.
      snapshotStroke(c.identity.id),
    ];
    c.applyState({ ...c.roomState, version: c.roomState.version + 1, revoked: [gone.peer] });
    const [first, second] = snapshotParts(strokes.slice(0, 1), [], request).concat(
      snapshotParts(strokes.slice(1), [], request).map((p) => ({ ...p, part: 1 })),
    );
    first.done = false;
    first.cleared = [
      (await verifyWhiteboardClear(before, hostInvite.hostPublic, hostInvite.roomId)).id,
    ];
    // Unsolicited, from someone else, for another request or out of order: ignored.
    c.receiveWhiteboard(ben, first);
    c.receiveWhiteboard(host, { ...first, request: crypto.randomUUID() });
    c.receiveWhiteboard(host, second);
    assert.equal(c.board.strokes.size, 0);
    c.receiveWhiteboard(host, first);
    c.receiveWhiteboard(host, second);
    assert.deepEqual(authors(c), [ben.peer, host.peer]);
    assert.equal(c.state.whiteboardLoading, false);
    assert.ok(c.state.whiteboardActivity > 0);
    // Once complete, another copy is not accepted.
    c.receiveWhiteboard(host, {
      ...first,
      strokes: [snapshotStroke(host.peer)],
    });
    assert.equal(c.board.strokes.size, 2);
    // A clear that happened before the snapshot cannot be replayed against it.
    await c.receiveWhiteboardClear(before, ben.peer);
    assert.equal(c.board.strokes.size, 2);
  } finally {
    c.dispose();
  }
});

test('a clear during a transfer asks again; only a snapshot that includes the clear is taken', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { c, direct, open, hostInvite } = await participant('guest');
  try {
    const host = sender('Gastgeberin', 'host');
    c.beginBoardSync(true);
    open.push(host);
    c.requestBoard();
    const first = direct.at(-1)!.message.id;
    const token = await signWhiteboardClear(hostInvite);
    const cleared = (await verifyWhiteboardClear(token, hostInvite.hostPublic, hostInvite.roomId))
      .id;
    await c.receiveWhiteboardClear(token, host.peer);
    // The transfer goes on with a new request.
    const second = direct.at(-1)!.message;
    assert.equal(second.type, 'wb-sync');
    assert.notEqual(second.id, first);
    assert.equal(c.state.whiteboardLoading, true);
    // Parts of the earlier request, perhaps taken before the clear, are ignored.
    c.receiveWhiteboard(host, snapshotParts([snapshotStroke(host.peer)], [cleared], first)[0]);
    assert.equal(c.board.strokes.size, 0);
    // A snapshot without the clear predates it; the sender is asked again a moment later.
    c.receiveWhiteboard(host, snapshotParts([snapshotStroke(host.peer)], [], second.id)[0]);
    assert.equal(c.board.strokes.size, 0);
    const asked = direct.length;
    t.mock.timers.tick(1000);
    assert.equal(direct.length, asked + 1);
    const third = direct.at(-1)!.message.id;
    c.receiveWhiteboard(host, snapshotParts([snapshotStroke(host.peer)], [cleared], third)[0]);
    assert.equal(c.board.strokes.size, 1);
    assert.equal(c.state.whiteboardLoading, false);
  } finally {
    c.dispose();
  }
});

test('a clear signed before joining, replayed by a guest, changes nothing and the snapshot is kept', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { c, direct, open, broadcasts, hostInvite } = await participant('guest', 'host');
  try {
    const host = sender('Gastgeberin', 'host');
    const mallory = sender('Mallory');
    // The host cleared the board 30 seconds before this participant was admitted; the
    // token is still valid for 15 seconds.
    const old = await signWhiteboardClear(hostInvite);
    t.mock.timers.setTime(1_030_000);
    c.beginBoardSync(true);
    open.push(host, mallory);
    c.requestBoard();
    const request = direct.at(-1)!.message.id;
    const live = dot();
    c.receiveWhiteboard(host, live);
    // Mallory, who may not draw, replays the old token before the snapshot arrives.
    await c.receiveWhiteboardClear(old, mallory.peer);
    assert.deepEqual(authors(c), [host.peer]);
    assert.equal(broadcasts.length, 0);
    assert.equal(c.state.toast, '');
    assert.equal(direct.length, 1);
    const earlier = snapshotStroke(crypto.randomUUID());
    for (const p of snapshotParts([snapshotStroke(host.peer), earlier], [], request))
      c.receiveWhiteboard(host, p);
    assert.equal(c.board.strokes.size, 3);
    assert.equal(c.state.whiteboardLoading, false);
    // With the whole board this participant may answer the next newcomer.
    assert.equal(c.boardComplete, true);
  } finally {
    c.dispose();
  }
});

test('giving up waiting does not make a board complete; a clear does', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  // A host that reloaded under "Nur Gastgeber": guests may not hand it their board.
  const { c, direct, open } = await participant('host', 'host');
  try {
    c.beginBoardSync(true);
    open.push(sender('Anna'));
    c.requestBoard();
    t.mock.timers.tick(25_000);
    assert.equal(c.state.whiteboardLoading, false);
    c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: crypto.randomUUID() });
    assert.equal(direct.length, 0);
    // After a clear the board is known again: empty plus what is drawn afterwards.
    await c.clearWhiteboard();
    c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: crypto.randomUUID() });
    assert.deepEqual(
      direct.map((d) => d.message.type),
      ['wb-snapshot'],
    );
  } finally {
    c.dispose();
  }
});

test("the host's head start counts from the first open channel, not from admission", async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { c, direct, open } = await participant('guest');
  try {
    c.beginBoardSync(true);
    // Admitted, but the data channels take a while.
    c.requestBoard();
    t.mock.timers.tick(10_000);
    open.push(sender('Anna'));
    c.requestBoard();
    t.mock.timers.tick(2000);
    assert.equal(direct.length, 0);
    const host = sender('Gastgeberin', 'host');
    open.push(host);
    c.requestBoard();
    assert.deepEqual(
      direct.map((d) => d.peer),
      [host.peer],
    );
  } finally {
    c.dispose();
  }
});

test('snapshots respect the mode: from guests only while everybody may draw; oversized ones are capped', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const watcher = await participant('guest', 'host');
  try {
    const ben = sender('Ben');
    watcher.c.beginBoardSync(true);
    watcher.open.push(ben);
    watcher.c.requestBoard();
    t.mock.timers.tick(10_000);
    // In host-only mode a guest is never asked, and its snapshot would not count.
    assert.equal(watcher.direct.length, 0);
    watcher.c.boardRequest = { peer: ben.peer, id: crypto.randomUUID(), part: 0, timer: undefined };
    // Even strokes of a known participant: the mode alone rules this snapshot out.
    watcher.c.state.peers = [
      {
        id: ben.peer,
        name: ben.name,
        role: ben.role,
        status: 'connected',
        streams: [],
        microphoneOn: false,
        cameraOn: false,
      },
    ];
    const [forged] = snapshotParts([snapshotStroke(ben.peer)], [], watcher.c.boardRequest.id);
    watcher.c.receiveWhiteboard(ben, forged);
    assert.equal(watcher.c.board.strokes.size, 0);
  } finally {
    watcher.c.dispose();
  }
  const { c, direct, open } = await participant('guest', 'all');
  try {
    const anna = sender('Anna');
    const ben = sender('Ben');
    c.beginBoardSync(true);
    open.push(anna, ben);
    c.requestBoard();
    // The host gets a moment to show up before a guest is asked.
    assert.equal(direct.length, 0);
    t.mock.timers.tick(3000);
    assert.deepEqual(
      direct.map((d) => d.peer),
      [anna.peer],
    );
    // No answer: the next participant is asked.
    t.mock.timers.tick(6500);
    assert.deepEqual(
      direct.map((d) => d.peer),
      [anna.peer, ben.peer],
    );
    const request = direct[1].message.id;
    // A guest vouches only for admitted participants this device knows; invented
    // authors cannot fill the board. More than the board may hold is dropped as well.
    c.state.peers = [anna, ben].map((p) => ({
      id: p.peer,
      name: p.name,
      role: p.role,
      status: 'connected',
      streams: [],
      microphoneOn: false,
      cameraOn: false,
    }));
    const invented = Array.from({ length: 30 }, () =>
      snapshotStroke(
        crypto.randomUUID(),
        Array.from({ length: 2 * MAX_STROKE_POINTS }, () => 5),
      ),
    );
    const huge = Array.from({ length: 60 }, (_, i) =>
      snapshotStroke(
        i % 2 ? anna.peer : ben.peer,
        Array.from({ length: 2 * MAX_STROKE_POINTS }, () => 5),
      ),
    );
    for (const p of snapshotParts([...invented, ...huge], [], request)) c.receiveWhiteboard(ben, p);
    assert.deepEqual(new Set(authors(c)), new Set([anna.peer, ben.peer]));
    assert.equal(c.board.points, MAX_BOARD_POINTS);
    assert.equal(c.state.whiteboardFull, true);
    assert.match(c.state.whiteboardAnnouncement, /voll/);
    assert.equal(c.state.whiteboardLoading, false);
    // Drawing is refused while the board is full.
    assert.equal(c.beginStroke(0, 0, 10, 10), false);
  } finally {
    c.dispose();
  }
});

test('requests are answered only by participants that have the board, within limits', async () => {
  const { c, direct } = await participant('host', 'all');
  try {
    const anna = sender('Anna');
    for (let i = 0; i < 30; i++)
      c.receiveWhiteboard(sender('Gast'), part(crypto.randomUUID(), 0, [i, i]));
    c.beginStroke(1, 1, 300, 300);
    c.extendStroke(600, 600);
    c.endStroke();
    // The host hands out its board in every mode.
    setMode(c, 'host');
    for (let i = 0; i < 5; i++)
      c.receiveWhiteboard(anna, { type: 'wb-sync', id: crypto.randomUUID() });
    // Three requests per minute and participant are answered.
    const answers = direct.filter((d) => d.peer === anna.peer);
    assert.equal(new Set(answers.map((d) => d.message.request)).size, 3);
    for (const { message } of answers) {
      assert.ok(JSON.stringify(message).length < 100_000);
      assert.deepEqual(parseSnapshotPart(message), message);
    }
    const strokes = answers.filter((d) => d.message.request === answers[0].message.request);
    assert.equal(strokes.flatMap((d) => d.message.strokes).length, c.board.strokes.size);
    assert.equal(strokes.at(-1)!.message.done, true);
    // Malformed requests get nothing.
    const count = direct.length;
    c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: 'alles' });
    c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: crypto.randomUUID(), all: true });
    // A participant still waiting for the board does not hand out a partial one.
    c.beginBoardSync(true);
    c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: crypto.randomUUID() });
    assert.equal(direct.length, count);
  } finally {
    c.dispose();
  }
  // A guest does not answer while only the host may draw: receivers would refuse it.
  const guest = await participant('guest', 'host');
  try {
    guest.c.receiveWhiteboard(sender('Ben'), { type: 'wb-sync', id: crypto.randomUUID() });
    assert.equal(guest.direct.length, 0);
  } finally {
    guest.c.dispose();
  }
});

test('each new channel gets the own strokes; the list replaces what is known of that author', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const a = await participant('guest');
  const b = await participant('guest');
  try {
    a.c.beginStroke(0, 0, 100, 100);
    a.c.extendStroke(500, 500);
    a.c.endStroke();
    const kept = a.c.board.lastOf(a.c.identity.id);
    a.c.beginStroke(1, 0, 1000, 1000);
    a.c.extendStroke(1500, 1500);
    a.c.endStroke();
    const undone = a.c.board.lastOf(a.c.identity.id);
    a.c.undoStroke();
    // A third stroke is still being drawn: one part sent, newer points still pending.
    a.c.beginStroke(2, 1, 3000, 3000);
    a.c.extendStroke(3500, 3500);
    t.mock.timers.tick(100);
    a.c.extendStroke(4000, 4000);
    const drawing = a.c.drawing.stroke;
    // A data channel opens, for the first time or after a dropped connection.
    const peer = crypto.randomUUID();
    a.c.controlReady(peer);
    assert.deepEqual(new Set(a.direct.map((d) => d.peer)), new Set([peer]));
    const list = a.direct.map((d) => d.message);
    assert.deepEqual(
      list.map((m) => m.type),
      ['wb-own'],
    );
    assert.deepEqual(parseOwnPart(list[0]), list[0]);
    assert.deepEqual(
      list[0].strokes.map((s: any) => [s.id, s.points, s.next]),
      [
        [kept.id, [100, 100, 500, 500], 0],
        [drawing.id, [3000, 3000, 3500, 3500], 1],
      ],
    );

    // The receiver holds an outdated copy of the undone stroke and a forgery in A's name,
    // both from a snapshot. A's list, with A as the channel's author, replaces them.
    const author = { peer: a.c.identity.id, name: 'Gast', role: 'guest' as const };
    b.c.board.merge([
      { author: author.peer, id: undone.id, color: 1, width: 0, points: [1000, 1000] },
      { author: author.peer, id: crypto.randomUUID(), color: 4, width: 1, points: [1, 1] },
      { author: author.peer, id: kept.id, color: 0, width: 0, points: [100, 100] },
    ]);
    b.c.receiveWhiteboard(author, list[0]);
    const held = () => [...b.c.board.strokes.values()].map((s: any) => [s.id, s.points.length / 2]);
    assert.deepEqual(held(), [
      [kept.id, 2],
      [drawing.id, 2],
    ]);
    // The stroke in progress continues with its next live part.
    a.c.endStroke();
    t.mock.timers.tick(10);
    b.c.receiveWhiteboard(author, a.broadcasts.at(-1)!.message);
    assert.deepEqual(held(), [
      [kept.id, 2],
      [drawing.id, 3],
    ]);
    // A list never names its author: one that does is invalid.
    const fake = { ...list[0], author: crypto.randomUUID() };
    b.c.receiveWhiteboard(sender('Mallory'), fake);
    assert.equal(b.c.board.strokes.size, 2);
    // Snapshot strokes in the name of an author who handed over its list over an open
    // channel are not taken; the author speaks for itself.
    const host = sender('Gastgeberin', 'host');
    b.open.push(author, host);
    b.c.boardRequest = { peer: host.peer, id: crypto.randomUUID(), part: 0, timer: undefined };
    for (const p of snapshotParts(
      [{ author: author.peer, id: crypto.randomUUID(), color: 0, width: 0, points: [9, 9] }],
      [],
      b.c.boardRequest.id,
    ))
      b.c.receiveWhiteboard(host, p);
    assert.equal(b.c.board.strokes.size, 2);
  } finally {
    a.c.dispose();
    b.c.dispose();
  }
});

test('own-stroke lists follow the mode, the sender limit and recent clears', async () => {
  const { c, hostInvite } = await participant('guest', 'host');
  try {
    const anna = sender('Anna');
    const host = sender('Gastgeberin', 'host');
    const own = (id = crypto.randomUUID()) => ({
      id,
      color: 0,
      width: 0,
      points: [10, 10, 20, 20],
      next: 0,
    });
    // Only the host may draw, so a guest's list is not taken, the host's is.
    c.receiveWhiteboard(anna, ownParts([own()], [])[0]);
    c.receiveWhiteboard(host, ownParts([own()], [])[0]);
    assert.deepEqual(authors(c), [host.peer]);
    setMode(c, 'all');
    // A list made before a clear applied here would bring cleared strokes back.
    const token = await signWhiteboardClear(hostInvite);
    await c.receiveWhiteboardClear(token, host.peer);
    const id = (await verifyWhiteboardClear(token, hostInvite.hostPublic, hostInvite.roomId)).id;
    c.receiveWhiteboard(anna, ownParts([own()], [])[0]);
    assert.equal(c.board.strokes.size, 0);
    c.receiveWhiteboard(anna, ownParts([own()], [id])[0]);
    assert.deepEqual(authors(c), [anna.peer]);
    // Parts out of order are dropped; lists count toward the sender's limit.
    const two = ownParts(
      Array.from({ length: 12 }, () => ({
        ...own(),
        points: Array.from({ length: 2 * MAX_STROKE_POINTS }, () => 10_000),
      })),
      [id],
    );
    assert.ok(two.length > 2);
    const cara = sender('Cara');
    c.receiveWhiteboard(cara, two[0]);
    c.receiveWhiteboard(cara, two[2]);
    assert.equal(c.board.count(cara.peer), two[0].strokes.length);
    c.receiveWhiteboard(cara, two[1]);
    c.receiveWhiteboard(cara, two[2]);
    assert.equal(c.board.count(cara.peer), 12);
    const ben = sender('Ben');
    c.receiveWhiteboard(ben, two[1]);
    assert.equal(c.board.count(ben.peer), 0);
    for (let i = 0; i < WHITEBOARD_RECEIVE_RATE.messages; i++) c.receiveWhiteboard(ben, dot());
    c.receiveWhiteboard(ben, two[0]);
    assert.equal(c.board.count(ben.peer), WHITEBOARD_RECEIVE_RATE.messages - 1);
  } finally {
    c.dispose();
  }
});
