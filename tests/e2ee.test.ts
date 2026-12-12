// Key distribution and message encryption of the server mode (packages/protocol/e2ee.ts)
// and the SFrame implementation used in the browser (packages/protocol/sframe.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  createHostKeys,
  createIdentity,
  issueAdmission,
  randomSecret,
  verifyAdmission,
} from '../packages/protocol/crypto.ts';
import {
  createE2eeKeys,
  epochKeys,
  memberKid,
  newEpoch,
  openEpoch,
  openRelay,
  relayEpoch,
  sealEpoch,
  sealRelay,
  signE2eeKey,
  splitKid,
  verifyE2eeKey,
} from '../packages/protocol/e2ee.ts';
import {
  ReplayWindow,
  decrypt,
  deriveKeySalt,
  encrypt,
  importBaseKey,
  vp8PrefixLen,
} from '../packages/protocol/sframe.ts';
import type { Invite, PeerIdentity } from '../packages/protocol/index.ts';

async function room() {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const member = async (name: string, role: 'host' | 'guest' = 'guest') => {
    const identity = await createIdentity(name);
    const certificate = await issueAdmission(
      invite,
      { peer: identity.id, session: identity.session, name, key: identity.publicKey },
      role,
      { version: 0, locked: false, ended: false, revoked: [], media: 'sfu' },
      Date.now() + 3_600_000,
    );
    const admission = await verifyAdmission(certificate, invite.hostPublic, invite.roomId);
    const e2ee = await createE2eeKeys();
    return { identity, admission, e2ee };
  };
  return { invite, member };
}
const me = (m: { identity: PeerIdentity; e2ee: { privateKey: CryptoKey } }) => ({
  id: m.identity.id,
  session: m.identity.session,
  privateKey: m.e2ee.privateKey,
});

test('a participant vouches for its key for media keys with its session key', async () => {
  const r = await room();
  const anna = await r.member('Anna');
  const bert = await r.member('Bert');
  const token = await signE2eeKey(anna.identity, r.invite.roomId, anna.e2ee.publicKey);
  assert.deepEqual(await verifyE2eeKey(token, anna.admission), anna.e2ee.publicKey);
  // Signed by somebody else, or presented for another admission: rejected.
  await assert.rejects(verifyE2eeKey(token, bert.admission));
  const forged = await signE2eeKey(bert.identity, r.invite.roomId, bert.e2ee.publicKey);
  await assert.rejects(verifyE2eeKey(forged, anna.admission));
  // The private ECDH key cannot be exported.
  await assert.rejects(crypto.subtle.exportKey('jwk', anna.e2ee.privateKey));
});

test('only the host seals epochs, each only for its recipient', async () => {
  const r = await room();
  const host = await r.member('Host', 'host');
  const anna = await r.member('Anna');
  const bert = await r.member('Bert');
  const epoch = newEpoch([host.identity.id, anna.identity.id, bert.identity.id]);
  const forAnna = await sealEpoch(
    r.invite,
    { peer: anna.identity.id, session: anna.identity.session, key: anna.e2ee.publicKey },
    epoch,
  );
  const opened = await openEpoch(forAnna, r.invite.hostPublic, r.invite.roomId, me(anna));
  assert.equal(opened.id, epoch.id);
  assert.deepEqual(opened.members, epoch.members);
  assert.deepEqual([...opened.secret], [...epoch.secret]);
  // Bert cannot open Anna's copy, even if the server hands it to him.
  await assert.rejects(openEpoch(forAnna, r.invite.hostPublic, r.invite.roomId, me(bert)));
  await assert.rejects(
    openEpoch(forAnna, r.invite.hostPublic, r.invite.roomId, {
      ...me(anna),
      privateKey: bert.e2ee.privateKey,
    }),
  );
  // An epoch "sealed" by a guest (or the server) with another key is not accepted.
  const fake = await createHostKeys();
  const forged = await sealEpoch(
    { roomId: r.invite.roomId, hostPrivate: fake.privateKey },
    { peer: anna.identity.id, session: anna.identity.session, key: anna.e2ee.publicKey },
    epoch,
  );
  await assert.rejects(openEpoch(forged, r.invite.hostPublic, r.invite.roomId, me(anna)));
  // An epoch without the recipient among its members is refused.
  const without = await sealEpoch(
    r.invite,
    { peer: anna.identity.id, session: anna.identity.session, key: anna.e2ee.publicKey },
    newEpoch([host.identity.id, bert.identity.id]),
  );
  await assert.rejects(openEpoch(without, r.invite.hostPublic, r.invite.roomId, me(anna)));
  // Epoch numbers are fresh and creation times increase.
  const next = newEpoch(epoch.members, epoch);
  assert.notEqual(next.id, epoch.id);
  assert.ok(next.at > epoch.at);
  assert.deepEqual(splitKid(memberKid(next.id, 3)), { epoch: next.id, index: 3 });
});

test('relayed messages are signed by the sender and readable only with the right key', async () => {
  const r = await room();
  const anna = await r.member('Anna');
  const bert = await r.member('Bert');
  const carl = await r.member('Carl');
  const epoch = newEpoch([anna.identity.id, bert.identity.id, carl.identity.id]);
  const keys = await epochKeys(epoch.secret);
  const other = await epochKeys(newEpoch(epoch.members, epoch).secret);
  const data = await sealRelay(
    anna.identity,
    r.invite.roomId,
    { type: 'chat', text: 'Hallo' },
    {
      epoch: epoch.id,
      key: keys.relay,
    },
  );
  assert.equal(relayEpoch(data), epoch.id);
  assert.ok(!data.includes('Hallo'));
  const opened = await openRelay(data, {
    room: r.invite.roomId,
    me: me(bert),
    sender: anna.admission,
    groupKey: (e) => (e === epoch.id ? keys.relay : undefined),
  });
  assert.deepEqual(opened.body, { type: 'chat', text: 'Hallo' });
  assert.equal(opened.single, false);
  // A wrong key, a different claimed sender or another room: rejected.
  await assert.rejects(
    openRelay(data, {
      room: r.invite.roomId,
      me: me(bert),
      sender: anna.admission,
      groupKey: () => other.relay,
    }),
  );
  await assert.rejects(
    openRelay(data, {
      room: r.invite.roomId,
      me: me(bert),
      sender: carl.admission,
      groupKey: () => keys.relay,
    }),
  );
  await assert.rejects(
    openRelay(data, {
      room: crypto.randomUUID(),
      me: me(bert),
      sender: anna.admission,
      groupKey: () => keys.relay,
    }),
  );
  // A message to one participant is encrypted for that participant's key only: somebody
  // with the epoch secret (for example a participant removed a moment ago) cannot read it.
  const single = await sealRelay(
    anna.identity,
    r.invite.roomId,
    { type: 'admin', secret: 's' },
    {
      peer: bert.identity.id,
      session: bert.identity.session,
      key: bert.e2ee.publicKey,
    },
  );
  assert.equal(relayEpoch(single), undefined);
  const forBert = await openRelay(single, {
    room: r.invite.roomId,
    me: me(bert),
    sender: anna.admission,
    groupKey: () => keys.relay,
  });
  assert.equal(forBert.single, true);
  await assert.rejects(
    openRelay(single, {
      room: r.invite.roomId,
      me: me(carl),
      sender: anna.admission,
      groupKey: () => keys.relay,
    }),
  );
});

test('SFrame frames carry the member KID, verify their tag and are accepted once', async () => {
  const epoch = newEpoch([crypto.randomUUID(), crypto.randomUUID()]);
  const { media } = await epochKeys(epoch.secret);
  const base = await importBaseKey(media);
  const kid = memberKid(epoch.id, 2);
  const sender = await deriveKeySalt(base, kid);
  // A VP8 keyframe: the 10 byte prefix stays readable for the SFU, the rest is encrypted.
  const frame = new Uint8Array(200).map((_, i) => (i === 0 ? 0x10 : i % 251));
  const prefix = vp8PrefixLen(frame);
  assert.equal(prefix, 10);
  const sealed = await encrypt(sender, 7n, frame.subarray(0, prefix), frame.subarray(prefix));
  const keyFor = (k: bigint) => (k === kid ? deriveKeySalt(base, k) : undefined);
  const { data, kid: seen, ctr } = await decrypt(keyFor, sealed, prefix);
  assert.deepEqual([...data], [...frame]);
  assert.equal(seen, kid);
  assert.equal(ctr, 7n);
  // Tampering with the readable prefix or a wrong epoch key fails.
  const tampered = sealed.slice();
  tampered[3] ^= 1;
  await assert.rejects(decrypt(keyFor, tampered, prefix));
  const wrong = await importBaseKey((await epochKeys(newEpoch(epoch.members).secret)).media);
  await assert.rejects(decrypt((k) => deriveKeySalt(wrong, k), sealed, prefix));
  await assert.rejects(decrypt(() => undefined, sealed, prefix));
  // Replays and frames far behind the newest are refused.
  const window = new ReplayWindow(16n);
  assert.ok(window.check(7n));
  window.accept(7n);
  assert.ok(!window.check(7n));
  window.accept(40n);
  assert.ok(!window.check(20n));
  assert.ok(window.check(30n));
});
