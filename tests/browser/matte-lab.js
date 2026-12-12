// Browser-side test lab for the protected camera matte. Evaluated in the page by
// tests/browser/matte.spec.ts (plain script, no imports, so that it runs under the
// app's Content-Security-Policy through page.evaluate).
//
// Scenes put the public-domain astronaut bust (tests/fixtures/astronaut.png, cut
// out along tests/fixtures/astronaut-person.json) over deterministic cluttered
// backgrounds, with objects touching the shoulders. The ground truth is exact by
// construction: frame = truth * person + (1 - truth) * clutter.
(() => {
  const W = 1280;
  const H = 720;
  const BUST_ROWS = 336;
  const SCENES = {
    shelf: { scale: 1.6, center: 640 },
    window: { scale: 1.45, center: 470 },
    pattern: { scale: 1.75, center: 820 },
  };

  function random(seed) {
    let s = seed >>> 0;
    return () => {
      s = (s + 0x6d2b79f5) >>> 0;
      let t = s;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  function placement(kind, shift) {
    const { scale, center } = SCENES[kind];
    // The person's centre in the 512 px source is at about x = 196.
    return { scale, x: center + shift - 196 * scale, y: H - BUST_ROWS * scale };
  }

  function leaves(ctx, r, count, x, y, spreadX, spreadY, colors) {
    for (let i = 0; i < count; i++) {
      ctx.fillStyle = colors[i % colors.length];
      ctx.beginPath();
      ctx.ellipse(
        x + (r() - 0.5) * spreadX,
        y + (r() - 0.5) * spreadY,
        8 + r() * 22,
        4 + r() * 9,
        r() * Math.PI,
        0,
        Math.PI * 2,
      );
      ctx.fill();
    }
  }

  // Clutter depends on the person's resting position only, so that a moving
  // person passes in front of a fixed room.
  function clutter(ctx, kind) {
    const p = placement(kind, 0);
    const r = random(kind.length * 7919 + 17);
    const left = p.x + 30 * p.scale;
    const right = p.x + 362 * p.scale;
    const shoulder = p.y + 250 * p.scale;
    if (kind === 'shelf') {
      const g = ctx.createLinearGradient(0, 0, W, H);
      g.addColorStop(0, '#d8cbb3');
      g.addColorStop(1, '#a99a80');
      ctx.fillStyle = g;
      ctx.fillRect(0, 0, W, H);
      ctx.fillStyle = '#5b3a1e';
      ctx.fillRect(right - 120, 40, W, H);
      for (let shelf = 0; shelf < 6; shelf++) {
        const top = 60 + shelf * 115;
        for (let x = right - 110; x < W - 10; ) {
          const w = 12 + r() * 28;
          const h = 70 + r() * 35;
          ctx.fillStyle = `hsl(${Math.floor(r() * 360)} ${40 + r() * 50}% ${20 + r() * 60}%)`;
          ctx.fillRect(x, top + 100 - h, w - 2, h);
          x += w;
        }
        ctx.fillStyle = '#3d2412';
        ctx.fillRect(right - 120, top + 100, W, 12);
      }
      ctx.fillStyle = '#3a2a1c';
      ctx.fillRect(left - 90, 0, 26, H);
      ctx.fillStyle = '#f4f1ea';
      ctx.fillRect(left - 64, 0, 18, H);
      leaves(ctx, r, 26, left - 10, shoulder + 40, 110, 220, ['#1f4d26', '#2f6b34']);
      // A light vase right at the shoulder, like the model next to the astronaut.
      ctx.fillStyle = '#e9e6df';
      ctx.beginPath();
      ctx.ellipse(right + 18, shoulder + 10, 34, 95, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#8a8378';
      ctx.fillRect(right + 4, shoulder - 120, 28, 40);
    } else if (kind === 'window') {
      ctx.fillStyle = '#c9c4bb';
      ctx.fillRect(0, 0, W, H);
      const wx = p.x + 40 * p.scale;
      const ww = 420 * p.scale;
      ctx.fillStyle = '#fbfcff';
      ctx.fillRect(wx, 30, ww, 430);
      ctx.fillStyle = '#4a4f57';
      ctx.fillRect(wx, 30, ww, 14);
      ctx.fillRect(wx, 240, ww, 12);
      ctx.fillRect(p.x + 250 * p.scale, 30, 12, 430);
      ctx.fillRect(wx, 450, ww, 16);
      for (let x = 0; x < W; x += 18) {
        ctx.fillStyle = '#eeeeee';
        ctx.fillRect(x, 560, 10, 160);
        ctx.fillStyle = '#9c9c9c';
        ctx.fillRect(x + 10, 560, 8, 160);
      }
      // A dark monitor at the left shoulder, a plant at the right one.
      ctx.fillStyle = '#121418';
      ctx.fillRect(left - 140, shoulder - 10, 150, 260);
      ctx.fillStyle = '#3c78b4';
      ctx.fillRect(left - 130, shoulder, 120, 150);
      ctx.fillStyle = '#b5532c';
      ctx.fillRect(right + 6, shoulder + 70, 80, 120);
      leaves(ctx, r, 18, right + 46, shoulder - 30, 120, 120, ['#3b7a3a', '#5e9d43']);
    } else {
      // Stripes in suit and hair colours, a black box at the right shoulder and a
      // skin-coloured oval next to the head.
      ctx.fillStyle = '#7b5a35';
      ctx.fillRect(0, 0, W, H);
      ctx.save();
      ctx.translate(W / 2, H / 2);
      ctx.rotate(-0.6);
      const colors = ['#d8643a', '#efe3c8', '#5a3d22'];
      for (let i = -28; i < 28; i++) {
        ctx.fillStyle = colors[(i + 30) % 3];
        ctx.fillRect(i * 44, -1000, 22, 2000);
      }
      ctx.restore();
      ctx.fillStyle = '#0b0b0b';
      ctx.fillRect(right - 6, shoulder - 30, 140, 300);
      ctx.fillStyle = '#e0b89a';
      ctx.beginPath();
      ctx.ellipse(p.x + 120 * p.scale, p.y + 70 * p.scale, 40, 55, 0, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  /** Frame (1280 × 720 canvas) and exact person alpha (Float32Array). */
  function build(kind, astronaut, polygon, shift = 0) {
    const p = placement(kind, shift);
    const truthCanvas = new OffscreenCanvas(W, H);
    const t = truthCanvas.getContext('2d', { willReadFrequently: true });
    t.setTransform(p.scale, 0, 0, p.scale, p.x, p.y);
    t.beginPath();
    polygon.forEach(([x, y], i) => (i ? t.lineTo(x, y) : t.moveTo(x, y)));
    t.closePath();
    t.fillStyle = '#fff';
    t.fill();
    const person = new OffscreenCanvas(W, H);
    const pc = person.getContext('2d');
    pc.drawImage(astronaut, 0, 0, 512, BUST_ROWS, p.x, p.y, 512 * p.scale, BUST_ROWS * p.scale);
    pc.globalCompositeOperation = 'destination-in';
    pc.drawImage(truthCanvas, 0, 0);
    const frame = new OffscreenCanvas(W, H);
    const fc = frame.getContext('2d');
    clutter(fc, kind);
    fc.drawImage(person, 0, 0);
    const data = t.getImageData(0, 0, W, H).data;
    const truth = new Float32Array(W * H);
    for (let i = 0; i < truth.length; i++) truth[i] = data[i * 4 + 3] / 255;
    return { frame, truth };
  }

  /** Area average of the 1280 × 720 truth at a smaller output size. */
  function shrink(truth, width, height) {
    if (width === W && height === H) return truth;
    const out = new Float32Array(width * height);
    const fx = W / width;
    const fy = H / height;
    for (let y = 0; y < height; y++) {
      const y0 = y * fy;
      const y1 = y0 + fy;
      for (let x = 0; x < width; x++) {
        const x0 = x * fx;
        const x1 = x0 + fx;
        let sum = 0;
        for (let sy = Math.floor(y0); sy < Math.ceil(y1); sy++) {
          const wy = Math.min(y1, sy + 1) - Math.max(y0, sy);
          for (let sx = Math.floor(x0); sx < Math.ceil(x1); sx++)
            sum += wy * (Math.min(x1, sx + 1) - Math.max(x0, sx)) * truth[sy * W + sx];
        }
        out[y * width + x] = sum / (fx * fy);
      }
    }
    return out;
  }

  /**
   * Quality of an alpha matte against the truth. `band` pixels around the true
   * contour count as edge; leak is alpha on true background beyond the band,
   * loss is missing alpha on the person beyond the band.
   */
  function metrics(alpha, truth, width, height, band) {
    const n = width * height;
    const inside = new Uint8Array(n);
    for (let i = 0; i < n; i++) inside[i] = truth[i] >= 0.5 ? 1 : 0;
    const across = new Uint8Array(n);
    for (let y = 0; y < height; y++)
      for (let x = 0; x < width; x++) {
        const i = y * width + x;
        for (let d = -band; d <= band; d++) {
          const xx = x + d;
          if (xx >= 0 && xx < width && inside[y * width + xx] !== inside[i]) {
            across[i] = 1;
            break;
          }
        }
      }
    const near = new Uint8Array(n);
    for (let y = 0; y < height; y++)
      for (let x = 0; x < width; x++) {
        const i = y * width + x;
        near[i] = across[i];
        for (let d = -band; d <= band && !near[i]; d++) {
          const yy = y + d;
          if (yy >= 0 && yy < height && inside[yy * width + x] !== inside[i]) near[i] = 1;
        }
      }
    let intersection = 0;
    let union = 0;
    let edge = 0;
    let edgeCount = 0;
    let leak = 0;
    let leakArea = 0;
    let backgroundCount = 0;
    let loss = 0;
    let personCount = 0;
    const box = { x0: width, y0: height, x1: 0, y1: 0 };
    const truthBox = { x0: width, y0: height, x1: 0, y1: 0 };
    const grow = (b, x, y) => {
      if (x < b.x0) b.x0 = x;
      if (y < b.y0) b.y0 = y;
      if (x + 1 > b.x1) b.x1 = x + 1;
      if (y + 1 > b.y1) b.y1 = y + 1;
    };
    for (let i = 0; i < n; i++) {
      const a = alpha[i];
      const t = truth[i];
      const x = i % width;
      const y = (i - x) / width;
      if (a >= 0.5) grow(box, x, y);
      if (t >= 0.5) grow(truthBox, x, y);
      if (a >= 0.5 && t >= 0.5) intersection++;
      if (a >= 0.5 || t >= 0.5) union++;
      if (near[i]) {
        edge += Math.abs(a - t);
        edgeCount++;
      } else if (t >= 0.5) {
        loss += 1 - a;
        personCount++;
      } else {
        leak += a;
        backgroundCount++;
        if (a > 0.1) leakArea++;
      }
    }
    return {
      iou: intersection / union,
      edge: edge / edgeCount,
      leak: leak / backgroundCount,
      leakArea: leakArea / backgroundCount,
      loss: loss / personCount,
      box,
      truthBox,
    };
  }

  /** Drives a segmentation worker exactly like camera.ts: one frame at a time. */
  function driver(worker) {
    let pending;
    worker.onmessage = (event) => {
      const m = event.data;
      if (!pending) {
        m.image?.close?.();
        return;
      }
      const { resolve, reject } = pending;
      pending = undefined;
      if (m.type === 'fault') reject(new Error(m.reason));
      else resolve(m);
    };
    worker.onerror = (event) => {
      if (pending) pending.reject(new Error(event.message || 'worker-error'));
    };
    const wait = () => new Promise((resolve, reject) => (pending = { resolve, reject }));
    return {
      async init() {
        const ready = wait();
        worker.postMessage({ type: 'init' });
        const m = await ready;
        if (m.type !== 'ready') throw new Error(`unexpected ${m.type}`);
      },
      background(color) {
        worker.postMessage({ type: 'background', color });
      },
      async frame(source, inputWidth, inputHeight, width, height, generation) {
        const image = await createImageBitmap(source, {
          resizeWidth: inputWidth,
          resizeHeight: inputHeight,
        });
        const done = wait();
        worker.postMessage({ type: 'frame', image, generation, width, height }, [image]);
        const m = await done;
        if (m.type !== 'frame') throw new Error(`unexpected ${m.type}`);
        return m;
      },
    };
  }

  function pixels(bitmap) {
    const c = new OffscreenCanvas(bitmap.width, bitmap.height);
    const x = c.getContext('2d', { willReadFrequently: true });
    x.drawImage(bitmap, 0, 0);
    bitmap.close();
    return x.getImageData(0, 0, c.width, c.height).data;
  }

  /**
   * Alpha of the composed output: the same frame over black and over white.
   * Returns the alpha and the composition over `color` (the app default).
   */
  async function measure(d, source, input, output, generation, color = '#d9e4d9') {
    d.background('#000000');
    const black = pixels((await d.frame(source, ...input, ...output, generation)).image);
    d.background('#ffffff');
    const white = pixels((await d.frame(source, ...input, ...output, generation)).image);
    d.background(color);
    const shown = await d.frame(source, ...input, ...output, generation);
    const alpha = new Float32Array(output[0] * output[1]);
    for (let i = 0; i < alpha.length; i++) {
      const o = i * 4;
      const gap = white[o] - black[o] + white[o + 1] - black[o + 1] + white[o + 2] - black[o + 2];
      alpha[i] = Math.min(1, Math.max(0, 1 - gap / 765));
    }
    return { alpha, shown: shown.image };
  }

  async function png(bitmapOrCanvas) {
    const c = new OffscreenCanvas(bitmapOrCanvas.width, bitmapOrCanvas.height);
    c.getContext('2d').drawImage(bitmapOrCanvas, 0, 0);
    const bytes = new Uint8Array(
      await (await c.convertToBlob({ type: 'image/png' })).arrayBuffer(),
    );
    let s = '';
    for (let i = 0; i < bytes.length; i += 0x8000)
      s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return btoa(s);
  }

  globalThis.MatteLab = {
    W,
    H,
    kinds: Object.keys(SCENES),
    build,
    shrink,
    metrics,
    driver,
    measure,
    png,
  };
})();
