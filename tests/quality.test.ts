import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  AutoQuality,
  HOLD_MS,
  LADDER,
  fixedProfile,
  roomLimit,
  type Observation,
  type Room,
} from '../apps/web/src/media/quality.ts';

const room = (participants: number, openMicrophones = 0, microphoneOn = false): Room => ({
  participants,
  openMicrophones,
  microphoneOn,
});
const healthy = (now: number): Observation => ({
  now,
  peers: 2,
  available: 10_000_000,
  loss: 0,
  limited: false,
  workerMs: 12,
  cameraHeight: 720,
});
const lossy = (now: number): Observation => ({ ...healthy(now), loss: 0.08 });
const size = (q: AutoQuality, r: Room) => `${q.profile(r).width}x${q.profile(r).height}`;

test('large rooms keep the previous sparse profiles as limits', () => {
  assert.deepEqual(roomLimit(room(8)), null);
  assert.deepEqual(roomLimit(room(12)), {
    width: 320,
    height: 180,
    frameRate: 5,
    bitrate: 100_000,
  });
  assert.deepEqual(roomLimit(room(12, 1, true)), {
    width: 640,
    height: 360,
    frameRate: 12,
    bitrate: 500_000,
  });
  assert.deepEqual(roomLimit(room(20, 6)), {
    width: 320,
    height: 180,
    frameRate: 5,
    bitrate: 60_000,
  });
  assert.deepEqual(roomLimit(room(20, 6, true)), {
    width: 384,
    height: 216,
    frameRate: 6,
    bitrate: 180_000,
  });
  assert.deepEqual(roomLimit(room(30, 13)), {
    width: 320,
    height: 180,
    frameRate: 2,
    bitrate: 40_000,
  });
  assert.deepEqual(roomLimit(room(30, 13, true)), {
    width: 384,
    height: 216,
    frameRate: 3,
    bitrate: 120_000,
  });
  // "Auto" in a large room sends exactly these profiles, as before.
  const auto = new AutoQuality();
  auto.constrain(room(12));
  assert.deepEqual(auto.profile(room(12)), roomLimit(room(12)));
  assert.deepEqual(auto.profile(room(12, 1, true)), roomLimit(room(12, 1, true)));
});

test('fixed levels apply with the microphone off and are capped above eight people', () => {
  assert.deepEqual(fixedProfile('720p', room(4)), {
    width: 1280,
    height: 720,
    frameRate: 20,
    bitrate: 800_000,
  });
  assert.equal(fixedProfile('360p', room(2)).width, 640);
  assert.equal(fixedProfile('540p', room(8)).width, 960);
  // More than eight participants: limited like an open microphone.
  assert.deepEqual(fixedProfile('720p', room(12)), roomLimit(room(12, 0, true)));
  assert.deepEqual(fixedProfile('360p', room(20, 6)), roomLimit(room(20, 6, true)));
});

test('auto starts at 540p, and room size and camera set the ceiling', () => {
  const auto = new AutoQuality();
  assert.equal(size(auto, room(2)), '960x540');
  assert.equal(auto.ceiling(room(3)), 3);
  assert.equal(auto.ceiling(room(6)), 2);
  assert.equal(auto.ceiling(room(9)), 1);
  assert.equal(auto.ceiling(room(3), 480), 1);
  assert.equal(auto.ceiling(room(3), 180), 0);
  // People join: the level drops at once, without waiting.
  assert.equal(auto.observe(healthy(0), room(9)), true);
  assert.equal(auto.level, 1);
});

test('auto steps down after sustained overload, not on a single bad sample', () => {
  const auto = new AutoQuality();
  const r = room(3);
  assert.equal(auto.observe(lossy(30_000), r), false);
  assert.equal(auto.observe(lossy(35_000), r), true);
  assert.equal(size(auto, r), '640x360');
  assert.equal(auto.reason, 'Netzwerk');
  // At most one change per 10 s, even under continued overload.
  assert.equal(auto.observe(lossy(40_000), r), false);
  assert.equal(auto.observe(lossy(44_000), r), false);
  assert.equal(auto.observe(lossy(45_000), r), true);
  assert.equal(size(auto, r), '320x180');
  // Never below the lowest level.
  assert.equal(auto.observe(lossy(60_000), r), false);
  assert.equal(auto.observe(lossy(65_000), r), false);
  assert.equal(auto.level, 0);
});

test('severe overload and too little bandwidth or computing time count', () => {
  const r = room(3);
  const severe = new AutoQuality();
  assert.equal(severe.observe({ ...healthy(30_000), loss: 0.2 }, r), true);
  const narrow = new AutoQuality();
  narrow.observe({ ...healthy(30_000), available: 300_000 }, r);
  assert.equal(narrow.observe({ ...healthy(35_000), available: 300_000 }, r), true);
  const slow = new AutoQuality();
  // 540p runs at 15 frames/s: 70 ms per frame cannot keep up.
  assert.equal(slow.observe({ ...healthy(30_000), workerMs: 70 }, r), true);
  assert.equal(slow.reason, 'Rechenzeit');
});

test('auto steps up only after 20 s of headroom, and backs off after a failed step', () => {
  const auto = new AutoQuality();
  const r = room(3);
  let t = 30_000;
  for (; t < 45_000; t += 5_000) assert.equal(auto.observe(healthy(t), r), false);
  assert.equal(auto.observe(healthy(t), r), false); // 15 s of headroom
  t += 5_000;
  assert.equal(auto.observe(healthy(t), r), true); // 20 s
  assert.equal(size(auto, r), '1280x720');
  assert.equal(auto.reason, 'Reserven');
  // The step up does not hold: back down after 10 s ...
  t += HOLD_MS;
  auto.observe(lossy(t), r);
  t += 5_000;
  assert.equal(auto.observe(lossy(t), r), true);
  assert.equal(auto.level, 2);
  // ... the next attempt comes after 20 s of headroom ...
  let start = t;
  let raised = 0;
  for (t += 5_000; t < start + 60_000 && !raised; t += 5_000)
    if (auto.observe(healthy(t), r)) raised = t;
  assert.equal(raised, start + 25_000);
  // ... and fails again soon: now the wait before the next step up doubles to 40 s.
  t = raised + HOLD_MS;
  auto.observe(lossy(t), r);
  t += 5_000;
  assert.equal(auto.observe(lossy(t), r), true);
  start = t;
  raised = 0;
  for (t += 5_000; t < start + 90_000 && !raised; t += 5_000)
    if (auto.observe(healthy(t), r)) raised = t;
  assert.equal(raised, start + 40_000);
});

test('no flapping: alternating good and bad samples change nothing', () => {
  const auto = new AutoQuality();
  const r = room(3);
  for (let t = 30_000; t < 200_000; t += 5_000)
    assert.equal(auto.observe((t / 5_000) % 2 ? lossy(t) : healthy(t), r), false);
  assert.equal(auto.level, 2);
});

test('without receivers only the camera and computing time decide', () => {
  const auto = new AutoQuality();
  const r = room(1);
  let changed = false;
  for (let t = 30_000; t <= 60_000; t += 5_000)
    changed ||= auto.observe({ now: t, peers: 0, workerMs: 10, cameraHeight: 720 }, r);
  assert.equal(changed, true);
  assert.equal(auto.level, LADDER.length - 1);
});

test('the encoder ramp-up after a start is not mistaken for overload', () => {
  const auto = new AutoQuality();
  const r = room(3);
  auto.settle(30_000);
  assert.equal(auto.observe({ ...healthy(35_000), limited: true }, r), false);
  assert.equal(auto.observe({ ...healthy(40_000), limited: true }, r), false);
  assert.equal(auto.level, 2);
  assert.equal(auto.observe({ ...healthy(50_000), limited: true }, r), false);
  assert.equal(auto.observe({ ...healthy(55_000), limited: true }, r), true);
});
