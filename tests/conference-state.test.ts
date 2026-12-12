import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
  createIdentity,
  randomSecret,
  signAdmin,
  verifyAdmin,
} from '../packages/protocol/crypto.ts';
import type { Invite, RoomState } from '../packages/protocol/index.ts';

test('equal-version state cannot clear revocations or change lock status', () => {
  const conference = new Conference();
  const c = conference as any;
  const removed = crypto.randomUUID();
  c.roomState = { version: 2, locked: true, ended: false, revoked: [removed] };
  assert.throws(() => c.applyState({ version: 2, locked: true, ended: false, revoked: [] }));
  assert.throws(() =>
    c.applyState({ version: 2, locked: false, ended: false, revoked: [removed] }),
  );
  assert.deepEqual(c.roomState.revoked, [removed]);
  assert.equal(c.roomState.locked, true);
  conference.dispose();
});
test('concurrent host actions allocate distinct ordered versions', async () => {
  const keys = await createHostKeys();
  const c = new Conference() as any;
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  c.invite = invite;
  c.state.host = true;
  c.stopped = false;
  c.state.signalOnline = true;
  const sent: { type: string; token: string }[] = [];
  c.send = (message: any) => sent.push(message);
  try {
    await Promise.all([c.admin('lock'), c.admin('unlock')]);
    const commands = await Promise.all(
      sent.map((m) => verifyAdmin(m.token, invite.hostPublic, invite.roomId)),
    );
    assert.deepEqual(
      commands.map((m) => m.version),
      [1, 2],
    );
    assert.deepEqual(
      commands.map((m) => m.locked),
      [true, false],
    );
    assert.equal(c.roomState.version, 2);
  } finally {
    c.dispose();
  }
});
test('a contradictory signed admin update is rejected before invitation credentials change', async () => {
  const keys = await createHostKeys();
  const c = new Conference() as any;
  const removed = crypto.randomUUID();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const before = { secret: invite.secret, accessToken: invite.accessToken };
  c.invite = invite;
  c.roomState = { version: 2, locked: false, ended: false, revoked: [removed] } as RoomState;
  const token = await signAdmin(invite, {
    room: invite.roomId,
    action: 'remove',
    version: 2,
    locked: false,
    ended: false,
    revoked: [],
    target: removed,
    accessToken: randomSecret(),
    secretHash: randomSecret(),
  });
  try {
    await assert.rejects(c.acceptAdmin(token));
    assert.equal(invite.secret, before.secret);
    assert.equal(invite.accessToken, before.accessToken);
    assert.deepEqual(c.roomState.revoked, [removed]);
  } finally {
    c.dispose();
  }
});
test('a host without signaling connection keeps its commands and hands them over in order', async () => {
  const keys = await createHostKeys();
  const c = new Conference() as any;
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const before = invite.accessToken;
  c.invite = invite;
  c.identity = await createIdentity('Host');
  c.state.host = true;
  c.stopped = false;
  const sent: { type: string; token: string; state: string }[] = [];
  c.send = (message: any) => sent.push(message);
  // Without a browser there is no address bar to update.
  c.updateInviteLink = () => {};
  const versions = (tokens: { token: string }[]) =>
    Promise.all(
      tokens.map(async (m) => (await verifyAdmin(m.token, keys.publicKey, invite.roomId)).version),
    );
  try {
    // Offline: nothing goes to the server, but the commands are kept.
    const target = crypto.randomUUID();
    await c.admin('lock');
    await c.admin('remove', target);
    await c.admin('unlock');
    assert.deepEqual(sent, []);
    assert.notEqual(invite.accessToken, before);
    // The next authentication carries all of them, oldest first, the removal with its token.
    // It names the access token the server held before them.
    const { admin: handover, accessBase } = await c.handover();
    assert.equal(accessBase, before);
    assert.deepEqual(await versions(handover), [1, 2, 3]);
    const removal = await verifyAdmin(handover[1].token, keys.publicKey, invite.roomId);
    assert.equal(removal.accessToken, invite.accessToken);
    // The server took the first two with it; the third follows after `hello`.
    c.state.signalOnline = true;
    await c.resumeAdmin(2);
    assert.deepEqual(await versions(sent), [3]);
    assert.equal(c.accessBase, invite.accessToken);
    assert.deepEqual(
      c.unsynced.map((m: RoomState) => m.version),
      [3],
    );
    // Passing the third on confirms it; nothing is handed over again.
    await c.handle({ type: 'admin', token: sent[0].token });
    assert.deepEqual(c.unsynced, []);
    assert.equal(await c.signPending(), undefined);
    // Connected, a new command goes out at once and is kept until confirmed.
    await c.admin('lock');
    assert.deepEqual(await versions(sent), [3, 4]);
    assert.equal(c.unsynced.length, 1);
    // After another reconnect at the same version it is not sent twice.
    sent.length = 0;
    await c.resumeAdmin(4);
    assert.deepEqual(sent, []);
    assert.deepEqual(c.unsynced, []);
  } finally {
    c.dispose();
  }
});
