import { test, expect, type Page } from '@playwright/test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { workerFrameSize } from '../../apps/web/src/media/camera.ts';

// Quality and speed of the real segmentation worker from the production build, on
// synthetic scenes with exact ground truth (see matte-lab.js). Images and numbers
// go to artifacts/matte (or MATTE_ARTIFACTS); they are evidence, not source.
const ARTIFACTS = process.env.MATTE_ARTIFACTS || 'artifacts/matte';
// Output sizes of the sending profiles: large room muted, 360p, 540p and 720p.
const OUTPUTS: [number, number][] = [
  [320, 180],
  [640, 360],
  [960, 540],
  [1280, 720],
];

interface Measured {
  iou: number;
  edge: number;
  leak: number;
  leakArea: number;
  loss: number;
  box: { x0: number; y0: number; x1: number; y1: number };
  truthBox: { x0: number; y0: number; x1: number; y1: number };
}

async function openLab(page: Page) {
  await page.goto('/');
  // The worker of the production build, found in the app bundle like the browser does.
  const workerUrl = await page.evaluate(async () => {
    const script = document.querySelector<HTMLScriptElement>('script[type="module"][src]')!;
    const code = await (await fetch(script.src)).text();
    const match = code.match(/assets\/segmentation\.worker-[\w-]+\.js/);
    return match ? new URL(`/${match[0]}`, location.href).href : '';
  });
  expect(workerUrl).not.toBe('');
  await page.evaluate(await readFile('tests/browser/matte-lab.js', 'utf8'));
  const image = `data:image/png;base64,${(await readFile('tests/fixtures/astronaut.png')).toString('base64')}`;
  const { polygon } = JSON.parse(await readFile('tests/fixtures/astronaut-person.json', 'utf8'));
  await page.evaluate(
    async ({ image, polygon, workerUrl }) => {
      const lab = (globalThis as any).MatteLab;
      const picture = new Image();
      picture.src = image;
      await picture.decode();
      lab.astronaut = await createImageBitmap(picture);
      lab.polygon = polygon;
      lab.worker = new Worker(workerUrl, { type: 'module' });
      lab.d = lab.driver(lab.worker);
      await lab.d.init();
    },
    { image, polygon, workerUrl },
  );
}

async function save(name: string, base64: string) {
  await mkdir(ARTIFACTS, { recursive: true });
  await writeFile(`${ARTIFACTS}/${name}`, Buffer.from(base64, 'base64'));
}

test('matte: aspect-correct, sharp and without background leakage on cluttered scenes', async ({
  page,
}) => {
  test.setTimeout(180_000);
  await openLab(page);
  const results: Record<string, Measured> = {};
  let generation = 0;
  for (const kind of ['shelf', 'window', 'pattern']) {
    for (const [width, height] of OUTPUTS) {
      const input = workerFrameSize(1280, 720, width, height);
      const out = await page.evaluate(
        async ({ kind, input, width, height, generation }) => {
          const lab = (globalThis as any).MatteLab;
          const scene = lab.build(kind, lab.astronaut, lab.polygon);
          const size = [input.width, input.height];
          // Settle tracking and smoothing, as a camera does over a few frames.
          for (let i = 0; i < 6; i++)
            (await lab.d.frame(scene.frame, ...size, width, height, generation)).image.close();
          const { alpha, shown } = await lab.measure(
            lab.d,
            scene.frame,
            size,
            [width, height],
            generation,
          );
          const truth = lab.shrink(scene.truth, width, height);
          const band = Math.max(2, Math.round((6 * width) / 1280));
          return {
            metrics: lab.metrics(alpha, truth, width, height, band),
            shown: await lab.png(shown),
            input: width === 1280 ? await lab.png(scene.frame) : '',
          };
        },
        { kind, input, width, height, generation: ++generation },
      );
      results[`${kind}-${width}x${height}`] = out.metrics;
      await save(`${kind}-${width}x${height}.png`, out.shown);
      if (out.input) await save(`input-${kind}.png`, out.input);
    }
  }
  await writeFile(`${ARTIFACTS}/quality.json`, JSON.stringify(results, null, 2));
  for (const [name, m] of Object.entries(results)) {
    const [kind, size] = name.split('-');
    const width = Number(size.split('x')[0]);
    if (kind === 'pattern') {
      // Camouflage: stripes in suit and hair colours and a black box touching the
      // shoulder. The model keeps the box (a semantic error); this only guards
      // against falling below the previous pipeline (IoU 0.78-0.81, leak area 0.04-0.06).
      expect(m.iou, name).toBeGreaterThan(0.75);
      expect(m.leakArea, name).toBeLessThan(0.07);
      expect(m.loss, name).toBeLessThan(0.06);
      continue;
    }
    // No visible background beyond the contour band, the person complete. The
    // previous pipeline reached IoU 0.964-0.972 and edge errors of 0.18-0.27.
    expect(m.iou, name).toBeGreaterThan(0.975);
    expect(m.leakArea, name).toBeLessThan(0.002);
    expect(m.leak, name).toBeLessThan(0.001);
    expect(m.loss, name).toBeLessThan(0.01);
    expect(m.edge, name).toBeLessThan(0.16);
    // Aspect-correct mapping: the matte covers exactly the person's true extent.
    const tolerance = Math.max(2, 0.008 * width);
    expect(Math.abs(m.box.x0 - m.truthBox.x0), name).toBeLessThanOrEqual(tolerance);
    expect(Math.abs(m.box.x1 - m.truthBox.x1), name).toBeLessThanOrEqual(tolerance);
    expect(Math.abs(m.box.y0 - m.truthBox.y0), name).toBeLessThanOrEqual(tolerance);
  }
});

test('matte follows a moving person without trailing background', async ({ page }) => {
  await openLab(page);
  const result = await page.evaluate(async () => {
    const lab = (globalThis as any).MatteLab;
    const size = [640, 360];
    const output = [640, 360];
    let last;
    // Rest, then a fast move of 40 px (1280 scale) per frame to the right.
    for (const shift of [0, 0, 0, 0, 0, 40, 80, 120, 160, 200]) {
      last = lab.build('shelf', lab.astronaut, lab.polygon, shift);
      (await lab.d.frame(last.frame, ...size, ...output, 1)).image.close();
    }
    const { alpha, shown } = await lab.measure(lab.d, last.frame, size, output, 1);
    shown.close();
    const truth = lab.shrink(last.truth, 640, 360);
    return lab.metrics(alpha, truth, 640, 360, 3);
  });
  expect(result.leakArea).toBeLessThan(0.01);
  expect(result.iou).toBeGreaterThan(0.94);
});

test('segmentation keeps up with the frame interval at every sending size', async ({ page }) => {
  test.setTimeout(180_000);
  await openLab(page);
  const timings: Record<string, { median: number; p95: number; max: number }> = {};
  for (const [width, height] of [...OUTPUTS, [1920, 1080] as [number, number]]) {
    const input = workerFrameSize(
      width > 1280 ? 1920 : 1280,
      width > 1280 ? 1080 : 720,
      width,
      height,
    );
    timings[`${width}x${height}`] = await page.evaluate(
      async ({ input, width, height }) => {
        const lab = (globalThis as any).MatteLab;
        const scene = lab.build('shelf', lab.astronaut, lab.polygon);
        const elapsed: number[] = [];
        const started = performance.now();
        // At least two seconds, so that the whole-frame checks (once per second) count.
        for (let i = 0; i < 40 || performance.now() - started < 2500; i++) {
          const m = await lab.d.frame(scene.frame, input.width, input.height, width, height, 7);
          m.image.close();
          if (i >= 3) elapsed.push(m.elapsed);
        }
        elapsed.sort((a, b) => a - b);
        const at = (q: number) =>
          elapsed[Math.min(elapsed.length - 1, Math.floor(q * elapsed.length))];
        return { median: at(0.5), p95: at(0.95), max: elapsed[elapsed.length - 1] };
      },
      { input, width, height },
    );
  }
  await mkdir(ARTIFACTS, { recursive: true });
  await writeFile(`${ARTIFACTS}/timing.json`, JSON.stringify(timings, null, 2));
  console.log('Freistellung, ms je Bild:', JSON.stringify(timings));
  // CI machines vary; the hard limit is keeping up with 20 frames/s at 720p.
  expect(timings['1280x720'].median).toBeLessThan(50);
  expect(timings['640x360'].median).toBeLessThan(50);
});
