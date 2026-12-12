import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference, resolveHostState } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  issueAdmission,
  randomSecret,
  signRenewal,
  signRoomState,
  verifyAdmin,
  verifyAdmission,
  verifyRoomState,
} from '../packages/protocol/crypto.ts';
import {
  initialState,
  roomState,
  type Invite,
  type PeerIdentity,
  type RoomInfo,
  type RoomState,
} from '../packages/protocol/index.ts';

async function hostConference(waitingRoom: boolean) {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const c = new Conference() as any;
  c.invite = invite;
  c.identity = await createIdentity('Gastgeberin');
  c.state.host = true;
  c.state.room = room({ ...initialState(), version: 1 }, invite.roomId);
  c.stopped = false;
  c.roomState = { ...initialState(), version: 1, waitingRoom };
  c.syncSettings();
  const sent: any[] = [];
  c.send = (message: object) => sent.push(message);
  return { c, invite, sent, other: await createHostKeys() };
}
function room(state: RoomState, id = crypto.randomUUID(), stateToken?: string): RoomInfo {
  return {
    id,
    title: 'Test',
    expiresAt: Date.now() + 3_600_000,
    passwordRequired: false,
    locked: state.locked,
    version: state.version,
    participants: 0,
    state,
    ...(stateToken ? { stateToken } : {}),
  };
}
async function admit(invite: Invite, guest: PeerIdentity) {
  return { type: 'admit', from: guest.id, proof: await invitationProof(invite, guest) };
}
const types = (sent: any[]) => sent.map((m) => `${m.type}${m.to ? `:${m.to}` : ''}`);

test('waiting room: new sessions wait; returning sessions and renewals never do', async () => {
  const { c, invite, sent } = await hostConference(true);
  try {
    const erika = await createIdentity('Erika');
    await c.handle(await admit(invite, erika));
    assert.deepEqual(types(sent), [`waiting:${erika.id}`]);
    assert.deepEqual(
      c.state.waiting.map((w: any) => w.name),
      ['Erika'],
    );
    assert.match(c.state.toast, /Erika wartet im Warteraum/);
    const since = c.state.waiting[0].since;
    // The guest's retries keep one entry with the original time.
    await c.handle(await admit(invite, erika));
    assert.equal(c.state.waiting.length, 1);
    assert.equal(c.state.waiting[0].since, since);
    assert.ok(!types(sent).some((t) => t.startsWith('certificate')));

    await c.admitWaiting(erika.id);
    const certificate = sent.find((m) => m.type === 'certificate');
    assert.equal(certificate.to, erika.id);
    const admission = await verifyAdmission(
      certificate.certificate,
      invite.hostPublic,
      invite.roomId,
    );
    assert.equal(admission.name, 'Erika');
    assert.equal(admission.state.waitingRoom, true);
    assert.equal(c.state.waiting.length, 0);

    // Back after a network drop with the same session key: admitted at once.
    sent.length = 0;
    await c.handle(await admit(invite, erika));
    assert.deepEqual(types(sent), [`certificate:${erika.id}`]);
    // The same participant ID with another session key is a new session.
    sent.length = 0;
    await c.handle(await admit(invite, { ...erika, session: crypto.randomUUID() }));
    assert.deepEqual(types(sent), [`waiting:${erika.id}`]);
    c.dropWaiting(erika.id);

    // A guest admitted by an earlier host session renews without waiting, and its
    // admission request that follows the renewal is answered as well.
    const ben = await createIdentity('Ben');
    const earlier = await issueAdmission(
      invite,
      { peer: ben.id, session: ben.session, name: ben.name, key: ben.publicKey },
      'guest',
      c.roomState,
      Date.now() + 3_600_000,
    );
    sent.length = 0;
    await c.handle({
      type: 'renew',
      from: ben.id,
      token: await signRenewal(ben, invite.roomId),
      certificate: earlier,
    });
    await c.handle(await admit(invite, ben));
    assert.deepEqual(types(sent), [`certificate:${ben.id}`, `certificate:${ben.id}`]);
    assert.equal(c.state.waiting.length, 0);
  } finally {
    c.dispose();
  }
});

test('waiting room decisions: deny ends further requests, switching off admits who waits', async () => {
  const { c, invite, sent } = await hostConference(true);
  try {
    const [anna, bob, dora] = await Promise.all(['Anna', 'Bob', 'Dora'].map(createIdentity));
    for (const guest of [anna, bob, dora]) await c.handle(await admit(invite, guest));
    assert.equal(c.state.waiting.length, 3);
    c.denyWaiting(bob.id);
    assert.deepEqual(sent.at(-1), { type: 'deny', to: bob.id });
    sent.length = 0;
    await c.handle(await admit(invite, bob));
    assert.deepEqual(sent, []);
    // Guests who leave disappear from the list.
    await c.handle({ type: 'left', id: dora.id });
    assert.deepEqual(
      c.state.waiting.map((w: any) => w.name),
      ['Anna'],
    );
    // Only listed guests can be denied.
    c.denyWaiting(crypto.randomUUID());
    assert.deepEqual(sent, []);

    await c.setWaitingRoom(false);
    const admin = sent.find((m) => m.type === 'admin');
    const command = await verifyAdmin(admin.token, invite.hostPublic, invite.roomId);
    assert.equal(command.action, 'waiting-room');
    assert.equal(command.waitingRoom, false);
    assert.equal(command.version, 2);
    // The signed state for the server matches the command and has no command fields.
    assert.deepEqual(
      await verifyRoomState(admin.state, invite.hostPublic, invite.roomId),
      roomState(command),
    );
    assert.ok(types(sent).includes(`certificate:${anna.id}`));
    assert.equal(c.state.waiting.length, 0);
    assert.equal(c.state.waitingRoom, false);
    sent.length = 0;
    const eve = await createIdentity('Eve');
    await c.handle(await admit(invite, eve));
    assert.deepEqual(types(sent), [`certificate:${eve.id}`]);
  } finally {
    c.dispose();
  }
});

test('the waiting room chosen at room creation is signed before the host reports ready', async () => {
  const { c, invite, sent } = await hostConference(false);
  try {
    c.roomState = initialState();
    c.state.room = room(initialState(), invite.roomId);
    c.setPendingWaitingRoom(true);
    assert.equal(c.state.waitingRoom, true);
    c.media = {
      microphoneOn: false,
      camera: { setParticipantCount: () => false },
      infos: () => [],
      streams: new Map(),
      dispose() {},
    };
    await c.handle({
      type: 'hello',
      hostPeer: null,
      peers: [],
      expiresAt: c.state.room.expiresAt,
      iceServers: [],
    });
    assert.deepEqual(types(sent), ['admin', 'ready']);
    const command = await verifyAdmin(sent[0].token, invite.hostPublic, invite.roomId);
    assert.equal(command.version, 1);
    assert.equal(command.waitingRoom, true);
    const own = await verifyAdmission(sent[1].certificate, invite.hostPublic, invite.roomId);
    assert.equal(own.role, 'host');
    assert.equal(own.state.waitingRoom, true);
    assert.equal(c.pendingWaitingRoom, undefined);
  } finally {
    c.dispose();
  }
});

test('host recovery trusts only host-signed state; unsigned states cannot raise or add settings', async () => {
  const { invite, other } = await hostConference(false);
  const signed: RoomState = {
    version: 4,
    locked: false,
    ended: false,
    revoked: [crypto.randomUUID()],
    waitingRoom: true,
    chat: 'host',
  };
  const token = await signRoomState(invite, signed);
  // The signature counts, not the server's readable copy next to it.
  assert.deepEqual(
    await resolveHostState(room({ ...signed, waitingRoom: false }, invite.roomId, token), invite),
    signed,
  );
  await assert.rejects(
    resolveHostState(
      room(
        signed,
        invite.roomId,
        await signRoomState({ ...invite, hostPrivate: other.privateKey }, signed),
      ),
      invite,
    ),
    /Gastgeberzustand/,
  );
  await assert.rejects(
    resolveHostState(
      room(
        signed,
        invite.roomId,
        await signRoomState({ ...invite, roomId: crypto.randomUUID() }, signed),
      ),
      invite,
    ),
  );
  // Version 0 has no signed state yet: the initial state, whatever the server claims.
  assert.deepEqual(
    await resolveHostState(room({ ...initialState(), waitingRoom: true, chat: 'off' }), invite),
    initialState(),
  );
  // Rooms only changed by older releases: the original fields, without new settings.
  const unsigned: RoomState = { ...signed, version: 5, waitingRoom: false, chat: 'all' };
  assert.deepEqual(await resolveHostState(room(unsigned), invite), {
    version: 5,
    locked: false,
    ended: false,
    revoked: signed.revoked,
  });
  // Never above the state this browser tab signed itself.
  await assert.rejects(resolveHostState(room(unsigned), invite, signed), /Gastgeberzustand/);
  assert.equal(
    await resolveHostState(room({ ...unsigned, version: 4 }), invite, signed),
    undefined,
  );
  await assert.rejects(resolveHostState(room({ version: -1 } as RoomState), invite));
});

test('equal-version states must agree on waiting room and chat mode', () => {
  const c = new Conference() as any;
  try {
    c.roomState = { version: 2, locked: false, ended: false, revoked: [], waitingRoom: true };
    assert.throws(() => c.applyState({ version: 2, locked: false, ended: false, revoked: [] }));
    assert.throws(() =>
      c.applyState({
        version: 2,
        locked: false,
        ended: false,
        revoked: [],
        waitingRoom: true,
        chat: 'off',
      }),
    );
    c.applyState({
      version: 2,
      locked: false,
      ended: false,
      revoked: [],
      waitingRoom: true,
      chat: 'all',
    });
    // Older states without the fields equal the defaults.
    c.roomState = { version: 3, locked: false, ended: false, revoked: [] };
    c.applyState({
      version: 3,
      locked: false,
      ended: false,
      revoked: [],
      waitingRoom: false,
      chat: 'all',
    });
    c.applyState({ version: 4, locked: false, ended: false, revoked: [], chat: 'host' });
    assert.equal(c.state.chatMode, 'host');
    assert.equal(c.state.waitingRoom, false);
  } finally {
    c.dispose();
  }
});
