import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  MODEL_SIZE,
  MatteRefiner,
  boundsInFrame,
  chooseRegion,
  modelRect,
  regionFits,
} from '../apps/web/src/media/matte.ts';

const N = MODEL_SIZE * MODEL_SIZE;

// Model output and input for a content rect: probability and grey value per grid pixel.
function frame(rect: ReturnType<typeof modelRect>, p: (x: number, y: number) => number, grey = p) {
  const probabilities = new Float32Array(N);
  const pixels = new Uint8ClampedArray(N * 4);
  for (let y = 0; y < rect.height; y++)
    for (let x = 0; x < rect.width; x++) {
      const i = (rect.y + y) * MODEL_SIZE + rect.x + x;
      probabilities[i] = p(x, y);
      pixels.fill(Math.round(grey(x, y) * 255), i * 4, i * 4 + 3);
    }
  return { probabilities, pixels };
}

function guideImage(width: number, height: number, grey: (x: number, y: number) => number) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++)
    for (let x = 0; x < width; x++) {
      const o = (y * width + x) * 4;
      data.fill(Math.round(grey(x, y) * 255), o, o + 3);
      data[o + 3] = 255;
    }
  return data;
}

test('the model sees frames undistorted: aspect-preserving, centred placement', () => {
  for (const [w, h] of [
    [1280, 720],
    [640, 480],
    [720, 1280],
    [500, 500],
    [1920, 1080],
  ]) {
    const r = modelRect(w, h);
    assert.ok(r.x >= 0 && r.y >= 0 && r.x + r.width <= 256 && r.y + r.height <= 256);
    assert.equal(Math.max(r.width, r.height), 256);
    assert.ok(Math.abs(r.width / r.height - w / h) / (w / h) < 0.01, `${w}x${h}`);
    assert.ok(Math.abs(r.x - (256 - r.width - r.x)) <= 1);
  }
  assert.deepEqual(modelRect(1280, 720), { x: 0, y: 56, width: 256, height: 144 });
  assert.throws(() => modelRect(0, 720));
});

test('malformed model output fails closed', () => {
  const rect = modelRect(1280, 720);
  const refiner = new MatteRefiner();
  const { probabilities, pixels } = frame(rect, () => 0.5);
  probabilities[(rect.y + 3) * MODEL_SIZE + 9] = Number.NaN;
  assert.throws(() => refiner.update(probabilities, pixels, rect, 50), /mask-invalid/);
  assert.throws(() => refiner.update(new Float32Array(10), pixels, rect, 50), /mask-layout/);
  assert.throws(
    () => refiner.update(new Float32Array(N), pixels, { x: 200, y: 0, width: 100, height: 10 }, 50),
    /mask-layout/,
  );
  // Nothing may be rendered from a refiner without a valid mask.
  const fresh = new MatteRefiner();
  const target = new Uint8ClampedArray(16 * 9 * 4);
  assert.throws(() => fresh.render(new Uint8ClampedArray(16 * 9 * 4), 16, 9, target, 16, 9));
});

test('edges follow the camera picture, not the blocky model grid', () => {
  // The true edge is at x = 401 of 1280; the 256 px model only gives a blurred ramp.
  const rect = modelRect(1280, 720);
  const scale = 1280 / rect.width;
  const edge = 401.3;
  const blurred = (x: number) => Math.min(1, Math.max(0, ((x + 0.5) * scale - edge) / 22 + 0.5));
  const { probabilities, pixels } = frame(
    rect,
    (x) => blurred(x),
    (x) => ((x + 0.5) * scale > edge ? 0.8 : 0.2),
  );
  const refiner = new MatteRefiner();
  refiner.update(probabilities, pixels, rect, 50);
  const width = 1280;
  const height = 720;
  const guide = guideImage(width, height, (x) => (x + 0.5 > edge ? 0.8 : 0.2));
  const target = new Uint8ClampedArray(width * height * 4);
  refiner.render(guide, width, height, target, width, height);
  const row = 360 * width;
  const alpha = (x: number) => target[(row + x) * 4 + 3];
  // Plain bilinear interpolation would spread the transition over ~20 px; the
  // refined matte switches within two pixels at the real edge.
  assert.ok(alpha(398) < 10, `left ${alpha(398)}`);
  assert.ok(alpha(404) > 245, `right ${alpha(404)}`);
  let ramp = 0;
  for (let x = 380; x < 420; x++) if (alpha(x) > 10 && alpha(x) < 245) ramp++;
  assert.ok(ramp <= 2, `ramp ${ramp}`);
  // Only alpha is written; RGB stays as prepared by the caller.
  assert.equal(target[(row + 404) * 4], 0);
});

test('background edges far from the person boundary cannot become person', () => {
  const rect = modelRect(1280, 720);
  const scale = 1280 / rect.width;
  // Person on the left half; a high-contrast background pattern near the boundary.
  const { probabilities, pixels } = frame(
    rect,
    (x) => ((x + 0.5) * scale < 640 ? 1 : (x + 0.5) * scale < 700 ? 0.2 : 0),
    (x) => ((x + 0.5) * scale < 640 ? 0.6 : 0.5),
  );
  const refiner = new MatteRefiner();
  refiner.update(probabilities, pixels, rect, 50);
  const guide = guideImage(1280, 720, (x) => (x < 640 ? 0.6 : Math.floor(x / 3) % 2 ? 0.95 : 0.05));
  const target = new Uint8ClampedArray(1280 * 720 * 4);
  refiner.render(guide, 1280, 720, target, 1280, 720);
  for (let x = 660; x < 1280; x++) assert.equal(target[(360 * 1280 + x) * 4 + 3], 0, `x ${x}`);
});

test('small disconnected blobs are removed, the person and a second person stay', () => {
  const rect = modelRect(1280, 720);
  const person = (x: number, y: number) => (x - 80) ** 2 / 900 + (y - 100) ** 2 / 2500 < 1;
  const second = (x: number, y: number) => (x - 190) ** 2 / 700 + (y - 100) ** 2 / 2000 < 1;
  const blob = (x: number, y: number) => (x - 140) ** 2 + (y - 20) ** 2 < 9;
  const { probabilities, pixels } = frame(rect, (x, y) =>
    person(x, y) || second(x, y) || blob(x, y) ? 0.95 : 0,
  );
  const refiner = new MatteRefiner();
  refiner.update(probabilities, pixels, rect, 50);
  const { data, width } = refiner.mask;
  assert.equal(data[20 * width + 140], 0);
  assert.ok(data[100 * width + 80] > 0.9);
  assert.ok(data[100 * width + 190] > 0.9);
  const bounds = refiner.bounds()!;
  assert.ok(bounds.x0 <= 52 && bounds.x1 >= 215 && bounds.y0 >= 40);
});

test('temporal smoothing damps flicker but follows movement at once', () => {
  const rect = modelRect(1280, 720);
  const refiner = new MatteRefiner();
  const still = frame(
    rect,
    () => 0.9,
    () => 0.5,
  );
  refiner.update(still.probabilities, still.pixels, rect, 50);
  // Same picture, the model flickers to 0.3: the matte moves only part of the way.
  const flicker = frame(
    rect,
    () => 0.3,
    () => 0.5,
  );
  refiner.update(flicker.probabilities, flicker.pixels, rect, 50);
  const damped = refiner.mask.data[1000];
  assert.ok(damped > 0.45 && damped < 0.75, `damped ${damped}`);
  // The picture changes where the model changes: no trailing.
  const moved = frame(
    rect,
    () => 0.05,
    () => 0.9,
  );
  refiner.update(moved.probabilities, moved.pixels, rect, 50);
  assert.ok(refiner.mask.data[1000] < 0.06, `moved ${refiner.mask.data[1000]}`);
  // At low frame rates the smoothing nearly vanishes, so nothing lags by seconds.
  const slow = new MatteRefiner();
  slow.update(still.probabilities, still.pixels, rect, 500);
  slow.update(flicker.probabilities, flicker.pixels, rect, 500);
  assert.ok(slow.mask.data[1000] < 0.31);
});

test('the person region is a square with head room that keeps the lower frame edge', () => {
  const region = chooseRegion({ x0: 500, y0: 200, x1: 800, y1: 720 }, 1280, 720);
  assert.equal(region.y + region.height, 720);
  assert.ok(region.x <= 500 - 60 && region.x + region.width >= 800 + 60);
  assert.ok(Math.abs(region.width - region.height) <= 1);
  assert.ok(regionFits({ x0: 500, y0: 200, x1: 800, y1: 720 }, region, 1280, 720));
  // Moving towards an inner region edge, or a region far too large, does not fit.
  assert.equal(
    regionFits(
      { x0: region.x + region.width - 200, y0: 200, x1: region.x + region.width, y1: 720 },
      region,
      1280,
      720,
    ),
    false,
  );
  assert.equal(regionFits({ x0: 600, y0: 600, x1: 650, y1: 650 }, region, 1280, 720), false);
  // A person filling the frame keeps the whole frame.
  assert.deepEqual(chooseRegion({ x0: 40, y0: 10, x1: 1240, y1: 720 }, 1280, 720), {
    x: 0,
    y: 0,
    width: 1280,
    height: 720,
  });
  // Grid bounds map back exactly onto the region.
  assert.deepEqual(
    boundsInFrame(
      { x0: 0, y0: 0, x1: 256, y1: 256 },
      { x: 0, y: 0, width: 256, height: 256 },
      region,
    ),
    { x0: region.x, y0: region.y, x1: region.x + region.width, y1: region.y + region.height },
  );
});

test('rendering into a region clears alpha everywhere else', () => {
  const rect = modelRect(100, 100);
  const refiner = new MatteRefiner();
  const { probabilities, pixels } = frame(
    rect,
    () => 1,
    () => 0.5,
  );
  refiner.update(probabilities, pixels, rect, 50);
  const target = new Uint8ClampedArray(200 * 100 * 4).fill(255);
  refiner.render(
    guideImage(100, 100, () => 0.5),
    100,
    100,
    target,
    200,
    100,
    50,
    0,
  );
  assert.equal(target[(50 * 200 + 10) * 4 + 3], 0);
  assert.equal(target[(50 * 200 + 190) * 4 + 3], 0);
  assert.equal(target[(50 * 200 + 100) * 4 + 3], 255);
  assert.throws(() =>
    refiner.render(
      guideImage(100, 100, () => 0.5),
      100,
      100,
      target,
      200,
      100,
      150,
      0,
    ),
  );
});
