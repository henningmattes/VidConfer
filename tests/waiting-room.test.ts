import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference, prepareRoom, resolveHostState } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  issueAdmission,
  randomSecret,
  secretHash,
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
  // Connected to the server, which holds the same version.
  c.state.signalOnline = true;
  c.flushed = 1;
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

    // Back after a network drop with the same session and key: admitted at once.
    sent.length = 0;
    await c.handle(await admit(invite, erika));
    assert.deepEqual(types(sent), [`certificate:${erika.id}`]);
    // A returning session keeps its admitted name; a new name cannot skip the waiting room.
    sent.length = 0;
    await c.handle(await admit(invite, { ...erika, name: 'Gastgeberin' }));
    assert.deepEqual(types(sent), [`certificate:${erika.id}`]);
    const renamed = await verifyAdmission(sent[0].certificate, invite.hostPublic, invite.roomId);
    assert.equal(renamed.name, 'Erika');
    // The same participant ID with another session is a new session.
    sent.length = 0;
    await c.handle(await admit(invite, { ...erika, session: crypto.randomUUID() }));
    assert.deepEqual(types(sent), [`waiting:${erika.id}`]);
    c.dropWaiting(erika.id);
    // So is the same session with another session key.
    sent.length = 0;
    const otherKey = (await createIdentity('Erika')).publicKey;
    await c.handle(await admit(invite, { ...erika, publicKey: otherKey }));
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

test('denying with a renewed link signs a rotation and hands the new secret only to admitted peers', async () => {
  const { c, invite, sent } = await hostConference(true);
  const before = { secret: invite.secret, accessToken: invite.accessToken };
  const controls: { token: string; secret?: string; except?: string }[] = [];
  c.mesh = {
    sendControl: (token: string, secret?: string, _only?: string, except?: string) =>
      controls.push({ token, secret, except }),
    applyRevocations: () => {},
    announceDeparture: () => false,
    dispose: () => {},
  };
  c.updateInviteLink = () => {};
  try {
    const [anna, bob] = await Promise.all(['Anna', 'Bob'].map(createIdentity));
    for (const guest of [anna, bob]) await c.handle(await admit(invite, guest));
    sent.length = 0;
    await c.denyAndRenewInvite(bob.id);
    // First the denial, then the signed renewal; nobody is removed or revoked.
    assert.deepEqual(types(sent), [`deny:${bob.id}`, 'admin']);
    const command = await verifyAdmin(sent[1].token, invite.hostPublic, invite.roomId);
    assert.equal(command.action, 'rotate');
    assert.equal(command.version, 2);
    assert.equal(command.target, undefined);
    assert.deepEqual(command.revoked, []);
    assert.deepEqual(
      await verifyRoomState(sent[1].state, invite.hostPublic, invite.roomId),
      roomState(command),
    );
    // The host takes over the new link; the copy button hands it out.
    assert.equal(invite.accessToken, command.accessToken);
    assert.notEqual(invite.accessToken, before.accessToken);
    assert.notEqual(invite.secret, before.secret);
    assert.equal(command.secretHash, await secretHash(invite.secret));
    assert.ok(!JSON.stringify(sent).includes(invite.secret));
    assert.ok(controls.length > 0);
    assert.ok(controls.every((m) => m.token === sent[1].token && m.secret === invite.secret));
    assert.equal(c.state.canInvite, true);
    assert.ok(c.state.inviteRenewedAt > 0);
    assert.match(c.state.toast, /bisherige Link gilt nicht mehr/);
    // Until the server confirms it, a later authentication names the token from before;
    // once confirmed, the renewal's token is the server's.
    assert.equal(c.accessBase, before.accessToken);
    c.serverHas(command.version);
    assert.equal(c.accessBase, command.accessToken);
    // Bob stays denied; Anna is still waiting until her connection is closed.
    sent.length = 0;
    await c.handle(await admit(invite, bob));
    assert.deepEqual(sent, []);
    assert.deepEqual(
      c.state.waiting.map((w: any) => w.name),
      ['Anna'],
    );
    // A guest receiving the renewal without the secret keeps the token but cannot invite.
    const guest = new Conference() as any;
    guest.invite = { ...invite, secret: before.secret, accessToken: before.accessToken };
    delete guest.invite.hostPrivate;
    guest.roomState = { ...initialState(), version: 1, waitingRoom: true };
    guest.updateInviteLink = () => {};
    try {
      await guest.acceptAdmin(controls[0].token);
      assert.equal(guest.invite.accessToken, command.accessToken);
      assert.equal(guest.state.canInvite, false);
      await guest.acceptAdmin(controls[0].token, controls[0].secret);
      assert.equal(guest.invite.secret, invite.secret);
      assert.equal(guest.state.canInvite, true);
    } finally {
      guest.dispose();
    }
  } finally {
    c.dispose();
  }
});

test('a locked room admits nobody from the waiting room until it is opened again', async () => {
  const { c, invite, sent } = await hostConference(true);
  try {
    const [anna, bob] = await Promise.all(['Anna', 'Bob'].map(createIdentity));
    for (const guest of [anna, bob]) await c.handle(await admit(invite, guest));
    await c.admin('lock');
    sent.length = 0;
    await c.admitWaiting(anna.id);
    await c.admitAllWaiting();
    // Switching the waiting room off is signed, but lets nobody in while locked.
    await c.setWaitingRoom(false);
    assert.deepEqual(types(sent), ['admin']);
    assert.equal(c.state.waiting.length, 2);
    assert.match(c.state.toast, /gesperrt/);
    await c.admin('unlock');
    sent.length = 0;
    await c.admitWaiting(anna.id);
    assert.deepEqual(types(sent), [`certificate:${anna.id}`]);
  } finally {
    c.dispose();
  }
});

test('a new room starts with a host-signed state that carries the waiting room to any device', async () => {
  for (const waitingRoom of [true, false]) {
    const created = await prepareRoom(waitingRoom);
    const state = await verifyRoomState(created.stateToken, created.keys.publicKey, created.roomId);
    assert.deepEqual(state, { ...initialState(), waitingRoom, chat: 'all', whiteboard: 'all' });
    assert.deepEqual(state, created.state);
  }
  const created = await prepareRoom(true);
  const invite: Invite = {
    roomId: created.roomId,
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: created.keys.publicKey,
    hostPrivate: created.keys.privateKey,
  };
  // A host link opened on another device, before the host ever joined.
  assert.deepEqual(
    await resolveHostState(room(initialState(), created.roomId, created.stateToken), invite),
    { state: created.state, verified: true },
  );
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
    { state: signed, verified: true },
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
  // Without a signed state: the initial state, whatever the server claims, marked as
  // unverified (a room of an older release, or a server withholding the signed state).
  assert.deepEqual(
    await resolveHostState(room({ ...initialState(), waitingRoom: true, chat: 'off' }), invite),
    { state: initialState(), verified: false },
  );
  // Rooms only changed by older releases: the original fields, without new settings.
  const unsigned: RoomState = { ...signed, version: 5, waitingRoom: true, chat: 'all' };
  assert.deepEqual(await resolveHostState(room(unsigned), invite), {
    state: { version: 5, locked: false, ended: false, revoked: signed.revoked },
    verified: false,
  });
  // Never above the state this browser tab signed itself, which it keeps.
  await assert.rejects(resolveHostState(room(unsigned), invite, signed), /Gastgeberzustand/);
  assert.deepEqual(await resolveHostState(room({ ...unsigned, version: 4 }), invite, signed), {
    verified: true,
  });
  await assert.rejects(resolveHostState(room({ version: -1 } as RoomState), invite));
});

test('a host restored without signed state is warned until a newer signed state arrives', async () => {
  const { c, invite } = await hostConference(false);
  try {
    c.roomState = initialState();
    // The server withholds the signed state of version 3, which had the waiting room on.
    const withheld = await resolveHostState(
      room({ ...initialState(), version: 3, waitingRoom: true }, invite.roomId),
      invite,
    );
    c.applyState(withheld.state, withheld.verified);
    assert.equal(c.state.stateUnverified, true);
    assert.equal(c.state.waitingRoom, false);
    // The host's own certificate carries the same unverified state: still a warning.
    c.applyState({ ...c.roomState });
    assert.equal(c.state.stateUnverified, true);
    // A genuine signed state of that version, e.g. in a guest's certificate, replaces it
    // without a conflict error. The warning stays until a newer signed state.
    c.applyState({ ...initialState(), version: 3, waitingRoom: true });
    assert.equal(c.state.waitingRoom, true);
    assert.equal(c.state.stateUnverified, true);
    // The host's next own change is signed and newer.
    await c.setChatMode('host');
    assert.equal(c.state.stateUnverified, false);
    assert.equal(c.state.chatMode, 'host');
    // From then on, contradicting states are errors again.
    assert.throws(() => c.applyState({ ...c.roomState, chat: 'off' }));
  } finally {
    c.dispose();
  }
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

test('a first state of version 0 that carries settings replaces the empty placeholder', () => {
  const c = new Conference() as any;
  try {
    // A guest's first certificate in a room created with the waiting room switched on.
    c.applyState({ ...initialState(), waitingRoom: true, chat: 'all' });
    assert.equal(c.state.waitingRoom, true);
    // From then on the usual consistency checks apply.
    assert.throws(() => c.applyState(initialState()));
  } finally {
    c.dispose();
  }
});
