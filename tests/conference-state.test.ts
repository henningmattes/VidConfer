import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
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
