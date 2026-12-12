// Turns the person probabilities of the 256 × 256 segmentation model into a sharp
// and stable alpha matte at output resolution. Pure computation on typed arrays:
// no DOM access. Buffers are sized once for the largest model grid, so moving the
// person region does not allocate; only a larger output width grows the row buffers.

export const MODEL_SIZE = 256;

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Half-open bounding box (x1, y1 exclusive). */
export interface Bounds {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

/**
 * Aspect-preserving placement of a frame region inside the square model input.
 * The model sees the person undistorted; the remaining rows or columns are padding.
 */
export function modelRect(width: number, height: number, size = MODEL_SIZE): Rect {
  if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height)))
    throw new Error('frame-size');
  const scale = size / Math.max(width, height);
  const w = Math.min(size, Math.max(1, Math.round(width * scale)));
  const h = Math.min(size, Math.max(1, Math.round(height * scale)));
  return { x: (size - w) >> 1, y: (size - h) >> 1, width: w, height: h };
}

/**
 * The region of a width × height frame that the model should see next: a square
 * around the person with head room, like the selfie framing the model was trained
 * on. A person touching the lower frame edge keeps it inside the region.
 */
export function chooseRegion(bounds: Bounds, width: number, height: number): Rect {
  const bw = bounds.x1 - bounds.x0;
  const bh = bounds.y1 - bounds.y0;
  const x0 = bounds.x0 - bw * 0.2;
  const x1 = bounds.x1 + bw * 0.2;
  const y0 = bounds.y0 - bh * 0.25;
  const y1 = bounds.y1 >= height - 1 ? height : bounds.y1 + bh * 0.15;
  const side = Math.max(x1 - x0, y1 - y0, 0.4 * Math.min(width, height));
  const w = Math.min(width, Math.round(side));
  const h = Math.min(height, Math.round(side));
  if (w >= width * 0.9 && h >= height * 0.9) return { x: 0, y: 0, width, height };
  const x = Math.min(width - w, Math.max(0, Math.round((x0 + x1 - w) / 2)));
  const y = Math.min(height - h, Math.max(0, Math.round((y0 + y1 - h) / 2)));
  return { x, y, width: w, height: h };
}

/**
 * Whether the current region still suits the person: the bounds stay clear of
 * inner region edges and (with `tight`) the region is not much larger than needed.
 * Keeping the region stable avoids shifting the model input, which causes flicker.
 */
export function regionFits(
  bounds: Bounds,
  region: Rect,
  width: number,
  height: number,
  tight = true,
): boolean {
  const tolerance = 0.03 * Math.max(region.width, region.height);
  const right = region.x + region.width;
  const bottom = region.y + region.height;
  if (region.x > 0 && bounds.x0 < region.x + tolerance) return false;
  if (region.y > 0 && bounds.y0 < region.y + tolerance) return false;
  if (right < width && bounds.x1 > right - tolerance) return false;
  if (bottom < height && bounds.y1 > bottom - tolerance) return false;
  if (!tight) return true;
  const ideal = chooseRegion(bounds, width, height);
  return region.width * region.height <= 1.8 * ideal.width * ideal.height;
}

/** Converts grid bounds of a model rect back to frame pixels of the region it shows. */
export function boundsInFrame(bounds: Bounds, grid: Rect, region: Rect): Bounds {
  const sx = region.width / grid.width;
  const sy = region.height / grid.height;
  return {
    x0: region.x + Math.floor(bounds.x0 * sx),
    y0: region.y + Math.floor(bounds.y0 * sy),
    x1: region.x + Math.ceil(bounds.x1 * sx),
    y1: region.y + Math.ceil(bounds.y1 * sy),
  };
}

export interface MatteSettings {
  /** Guided-filter window radius in mask pixels. */
  radius: number;
  /** Guided-filter regularisation; smaller values follow image edges more closely. */
  epsilon: number;
  /** The refined probability becomes alpha with a smoothstep between these values. */
  low: number;
  high: number;
  /** Largest deviation of the refined value from the model's interpolated probability. */
  margin: number;
  /** Time constant of the temporal smoothing in milliseconds. */
  timeConstant: number;
  /** Local luminance change (0..1) at which the matte follows the model immediately. */
  motion: number;
  /** Disconnected person regions smaller than this share of the largest one are removed. */
  island: number;
}

export const MATTE_DEFAULTS: Readonly<MatteSettings> = Object.freeze({
  radius: 2,
  epsilon: 0.001,
  low: 0.4,
  high: 0.7,
  margin: 0.3,
  timeConstant: 70,
  motion: 0.08,
  island: 0.05,
});

const LUT_SIZE = 1024;
// A person region must cover at least this share of the model grid.
const MINIMUM_PERSON = 0.004;
// Whole-frame detection only places the region; a lower threshold finds people
// that the model sees with little confidence at the small whole-frame scale.
const DETECTION = 0.25;
// ITU-R BT.601 luminance weights for 8-bit channels, scaled to 0..1.
const LR = 0.299 / 255;
const LG = 0.587 / 255;
const LB = 0.114 / 255;

/**
 * Two stages per frame: `update` works at mask resolution (the model's content
 * rectangle, for example 256 × 144) and `render` writes alpha at output resolution.
 */
export class MatteRefiner {
  readonly settings: MatteSettings;
  private width = 0;
  private height = 0;
  private ready = false;
  private readonly state: Float32Array;
  private readonly work: Float32Array;
  private readonly probe: Float32Array;
  private readonly luma: Float32Array;
  private readonly previousLuma: Float32Array;
  private readonly meanI: Float32Array;
  private readonly meanP: Float32Array;
  private readonly corrII: Float32Array;
  private readonly corrIP: Float32Array;
  private readonly coefA: Float32Array;
  private readonly coefB: Float32Array;
  private readonly boxRows: Float32Array;
  private readonly boxColumns = new Float64Array(MODEL_SIZE);
  private readonly labels: Int32Array;
  private readonly sizes: Int32Array;
  private readonly stack: Int32Array;
  private readonly lut = new Uint8Array(LUT_SIZE);
  private columnFor = -1;
  private columnGrid = -1;
  private columns = new Int32Array(0);
  private columnWeights = new Float32Array(0);
  private rowA0 = new Float32Array(0);
  private rowA1 = new Float32Array(0);
  private rowB0 = new Float32Array(0);
  private rowB1 = new Float32Array(0);
  private rowP0 = new Float32Array(0);
  private rowP1 = new Float32Array(0);

  constructor(settings: Partial<MatteSettings> = {}) {
    this.settings = { ...MATTE_DEFAULTS, ...settings };
    const n = MODEL_SIZE * MODEL_SIZE;
    this.state = new Float32Array(n);
    this.work = new Float32Array(n);
    this.probe = new Float32Array(n);
    this.luma = new Float32Array(n);
    this.previousLuma = new Float32Array(n);
    this.meanI = new Float32Array(n);
    this.meanP = new Float32Array(n);
    this.corrII = new Float32Array(n);
    this.corrIP = new Float32Array(n);
    this.coefA = new Float32Array(n);
    this.coefB = new Float32Array(n);
    this.boxRows = new Float32Array(n);
    this.labels = new Int32Array(n);
    this.sizes = new Int32Array(n + 1);
    this.stack = new Int32Array(n);
    const { low, high } = this.settings;
    for (let i = 0; i < LUT_SIZE; i++) {
      const t = Math.min(1, Math.max(0, (i / (LUT_SIZE - 1) - low) / Math.max(1e-6, high - low)));
      this.lut[i] = Math.round(t * t * (3 - 2 * t) * 255);
    }
  }

  /** Forgets the history, for example after a camera change or a new region. */
  reset() {
    this.ready = false;
  }

  /** Smoothed and cleaned probability at mask resolution, for tests and diagnostics. */
  get mask(): { width: number; height: number; data: Float32Array } {
    return { width: this.width, height: this.height, data: this.work };
  }

  /**
   * Bounds of the person regions in a model output without changing any state,
   * for a whole-frame check. Null when no person is found.
   */
  locate(probabilities: Float32Array, rect: Rect): Bounds | null {
    checkLayout(probabilities, MODEL_SIZE * MODEL_SIZE, rect);
    const { probe } = this;
    let i = 0;
    for (let y = 0; y < rect.height; y++) {
      let source = (rect.y + y) * MODEL_SIZE + rect.x;
      for (let x = 0; x < rect.width; x++, i++, source++) {
        const p = probabilities[source];
        if (!Number.isFinite(p)) throw new Error('mask-invalid');
        probe[i] = p;
      }
    }
    return this.components(probe, rect.width, rect.height, DETECTION, false);
  }

  /** Bounds of the current cleaned mask in grid pixels, or null without a person. */
  bounds(): Bounds | null {
    if (!this.ready) return null;
    return this.components(this.work, this.width, this.height, this.settings.low, false);
  }

  /**
   * Mask-resolution stage. `probabilities` is the model output and `pixels` the
   * RGBA model input, both MODEL_SIZE × MODEL_SIZE; `rect` is the content area.
   * Throws on malformed output so that the caller can fail closed.
   */
  update(probabilities: Float32Array, pixels: Uint8ClampedArray, rect: Rect, elapsedMs: number) {
    const size = MODEL_SIZE;
    checkLayout(probabilities, size * size, rect);
    if (pixels.length !== size * size * 4) throw new Error('mask-layout');
    const { width: w, height: h } = rect;
    if (w !== this.width || h !== this.height) {
      this.width = w;
      this.height = h;
      this.ready = false;
    }
    const { state, work, luma, previousLuma } = this;
    let i = 0;
    for (let y = 0; y < h; y++) {
      let source = (rect.y + y) * size + rect.x;
      for (let x = 0; x < w; x++, i++, source++) {
        const p = probabilities[source];
        if (!Number.isFinite(p)) throw new Error('mask-invalid');
        work[i] = p < 0 ? 0 : p > 1 ? 1 : p;
        const o = source * 4;
        luma[i] = pixels[o] * LR + pixels[o + 1] * LG + pixels[o + 2] * LB;
      }
    }
    const n = w * h;
    if (!this.ready) {
      state.set(work.subarray(0, n));
      this.ready = true;
    } else {
      // Exponential smoothing against flicker; local image change (movement)
      // raises the rate to 1 so that the matte never trails a moving person.
      const base = 1 - Math.exp(-Math.max(1, elapsedMs) / this.settings.timeConstant);
      const gain = 1 / this.settings.motion;
      for (let j = 0; j < n; j++) {
        const change = luma[j] - previousLuma[j];
        const k = Math.min(1, base + (change < 0 ? -change : change) * gain);
        state[j] += k * (work[j] - state[j]);
      }
    }
    previousLuma.set(luma.subarray(0, n));
    work.set(state.subarray(0, n));
    this.components(work, w, h, this.settings.low, true);
    this.coefficients();
  }

  /**
   * Output-resolution stage. `guide` is the RGBA camera image of the region
   * (width × height) that the last `update` saw. Its alpha goes to `target`
   * (targetWidth × targetHeight RGBA) at left/top; alpha elsewhere becomes 0.
   * Only alpha bytes are written.
   */
  render(
    guide: Uint8ClampedArray,
    width: number,
    height: number,
    target: Uint8ClampedArray,
    targetWidth: number,
    targetHeight: number,
    left = 0,
    top = 0,
  ) {
    if (!this.ready) throw new Error('matte-empty');
    if (
      !Number.isInteger(width) ||
      !Number.isInteger(height) ||
      !Number.isInteger(left) ||
      !Number.isInteger(top) ||
      width < 1 ||
      height < 1 ||
      left < 0 ||
      top < 0 ||
      left + width > targetWidth ||
      top + height > targetHeight ||
      guide.length !== width * height * 4 ||
      target.length !== targetWidth * targetHeight * 4
    )
      throw new Error('matte-size');
    if (this.columnFor !== width || this.columnGrid !== this.width) this.prepareColumns(width);
    const gh = this.height;
    const scaleY = gh / height;
    const lut = this.lut;
    const last = LUT_SIZE - 1;
    const margin = this.settings.margin;
    for (let o = 3, end = top * targetWidth * 4; o < end; o += 4) target[o] = 0;
    for (let o = (top + height) * targetWidth * 4 + 3; o < target.length; o += 4) target[o] = 0;
    let cachedY0 = -1;
    let cachedY1 = -1;
    for (let y = 0; y < height; y++) {
      let fy = (y + 0.5) * scaleY - 0.5;
      if (fy < 0) fy = 0;
      let y0 = fy | 0;
      if (y0 > gh - 1) y0 = gh - 1;
      const y1 = y0 < gh - 1 ? y0 + 1 : y0;
      const wy = Math.min(1, fy - y0);
      if (y0 !== cachedY0) {
        if (y0 === cachedY1) {
          let t = this.rowA0;
          this.rowA0 = this.rowA1;
          this.rowA1 = t;
          t = this.rowB0;
          this.rowB0 = this.rowB1;
          this.rowB1 = t;
          t = this.rowP0;
          this.rowP0 = this.rowP1;
          this.rowP1 = t;
        } else this.fillRow(y0, this.rowA0, this.rowB0, this.rowP0, width);
        cachedY0 = y0;
        cachedY1 = -1;
      }
      if (y1 !== cachedY1) {
        this.fillRow(y1, this.rowA1, this.rowB1, this.rowP1, width);
        cachedY1 = y1;
      }
      const a0 = this.rowA0;
      const a1 = this.rowA1;
      const b0 = this.rowB0;
      const b1 = this.rowB1;
      const p0 = this.rowP0;
      const p1 = this.rowP1;
      const row = (top + y) * targetWidth;
      for (let o = row * 4 + 3, end = (row + left) * 4; o < end; o += 4) target[o] = 0;
      for (let o = (row + left + width) * 4 + 3, end = (row + targetWidth) * 4; o < end; o += 4)
        target[o] = 0;
      let g = y * width * 4;
      let t = (row + left) * 4 + 3;
      for (let x = 0; x < width; x++, g += 4, t += 4) {
        const a = a0[x] + wy * (a1[x] - a0[x]);
        const b = b0[x] + wy * (b1[x] - b0[x]);
        const p = p0[x] + wy * (p1[x] - p0[x]);
        let q = a * (guide[g] * LR + guide[g + 1] * LG + guide[g + 2] * LB) + b;
        // Image edges may move the boundary only near the model's own boundary.
        if (q > p + margin) q = p + margin;
        else if (q < p - margin) q = p - margin;
        let k = (q * last + 0.5) | 0;
        if (k < 0) k = 0;
        else if (k > last) k = last;
        target[t] = lut[k];
      }
    }
  }

  // Labels person regions (4-connected, values at or above `threshold`). With
  // `clean`, removes regions smaller than `settings.island` of the largest one
  // from `values`. Returns the bounds of the remaining regions.
  private components(
    values: Float32Array,
    w: number,
    h: number,
    threshold: number,
    clean: boolean,
  ): Bounds | null {
    const { labels, sizes, stack } = this;
    const n = w * h;
    labels.fill(0, 0, n);
    let count = 0;
    let largest = 0;
    for (let start = 0; start < n; start++) {
      if (labels[start] || values[start] < threshold) continue;
      const label = ++count;
      let top = 0;
      let size = 0;
      labels[start] = label;
      stack[top++] = start;
      while (top) {
        const p = stack[--top];
        size++;
        const x = p % w;
        if (x > 0 && !labels[p - 1] && values[p - 1] >= threshold) {
          labels[p - 1] = label;
          stack[top++] = p - 1;
        }
        if (x < w - 1 && !labels[p + 1] && values[p + 1] >= threshold) {
          labels[p + 1] = label;
          stack[top++] = p + 1;
        }
        if (p >= w && !labels[p - w] && values[p - w] >= threshold) {
          labels[p - w] = label;
          stack[top++] = p - w;
        }
        if (p < n - w && !labels[p + w] && values[p + w] >= threshold) {
          labels[p + w] = label;
          stack[top++] = p + w;
        }
      }
      sizes[label] = size;
      if (size > largest) largest = size;
    }
    const limit = Math.max(1, largest * this.settings.island);
    let x0 = w;
    let y0 = h;
    let x1 = 0;
    let y1 = 0;
    for (let p = 0; p < n; p++) {
      const label = labels[p];
      if (!label) continue;
      if (sizes[label] < limit) {
        if (clean) values[p] = 0;
        continue;
      }
      const x = p % w;
      const y = (p - x) / w;
      if (x < x0) x0 = x;
      if (x >= x1) x1 = x + 1;
      if (y < y0) y0 = y;
      if (y >= y1) y1 = y + 1;
    }
    if (largest < MINIMUM_PERSON * n || x1 <= x0) return null;
    return { x0, y0, x1, y1 };
  }

  // Guided filter (He, Sun, Tang) at mask resolution with the luminance as guide.
  // The coefficients are later interpolated to output resolution, as in the fast
  // guided filter (He, Sun 2015), so that edges follow the camera image.
  private coefficients() {
    const { luma, work, meanI, meanP, corrII, corrIP, coefA, coefB } = this;
    const n = this.width * this.height;
    const epsilon = this.settings.epsilon;
    this.box(luma, meanI);
    this.box(work, meanP);
    for (let i = 0; i < n; i++) coefA[i] = luma[i] * luma[i];
    this.box(coefA, corrII);
    for (let i = 0; i < n; i++) coefA[i] = luma[i] * work[i];
    this.box(coefA, corrIP);
    for (let i = 0; i < n; i++) {
      const mi = meanI[i];
      const a = (corrIP[i] - mi * meanP[i]) / (corrII[i] - mi * mi + epsilon);
      corrII[i] = a;
      corrIP[i] = meanP[i] - a * mi;
    }
    this.box(corrII, coefA);
    this.box(corrIP, coefB);
  }

  // Normalised box mean with radius `settings.radius`, shrinking at the borders.
  private box(source: Float32Array, target: Float32Array) {
    const { width: w, height: h, boxRows: rows, boxColumns: columns } = this;
    const r = this.settings.radius;
    for (let y = 0; y < h; y++) {
      const row = y * w;
      let sum = 0;
      for (let k = 0; k <= r && k < w; k++) sum += source[row + k];
      for (let x = 0; x < w; x++) {
        const count = Math.min(x + r, w - 1) - Math.max(x - r, 0) + 1;
        rows[row + x] = sum / count;
        if (x + r + 1 < w) sum += source[row + x + r + 1];
        if (x - r >= 0) sum -= source[row + x - r];
      }
    }
    columns.fill(0, 0, w);
    for (let k = 0; k <= r && k < h; k++) {
      const row = k * w;
      for (let x = 0; x < w; x++) columns[x] += rows[row + x];
    }
    for (let y = 0; y < h; y++) {
      const count = Math.min(y + r, h - 1) - Math.max(y - r, 0) + 1;
      const row = y * w;
      for (let x = 0; x < w; x++) target[row + x] = columns[x] / count;
      if (y + r + 1 < h) {
        const add = (y + r + 1) * w;
        for (let x = 0; x < w; x++) columns[x] += rows[add + x];
      }
      if (y - r >= 0) {
        const remove = (y - r) * w;
        for (let x = 0; x < w; x++) columns[x] -= rows[remove + x];
      }
    }
  }

  private prepareColumns(width: number) {
    const gw = this.width;
    if (this.columns.length < width) {
      this.columns = new Int32Array(width);
      this.columnWeights = new Float32Array(width);
      this.rowA0 = new Float32Array(width);
      this.rowA1 = new Float32Array(width);
      this.rowB0 = new Float32Array(width);
      this.rowB1 = new Float32Array(width);
      this.rowP0 = new Float32Array(width);
      this.rowP1 = new Float32Array(width);
    }
    const scaleX = gw / width;
    for (let x = 0; x < width; x++) {
      let fx = (x + 0.5) * scaleX - 0.5;
      if (fx < 0) fx = 0;
      let x0 = fx | 0;
      if (x0 > gw - 1) x0 = gw - 1;
      this.columns[x] = x0;
      this.columnWeights[x] = x0 < gw - 1 ? Math.min(1, fx - x0) : 0;
    }
    this.columnFor = width;
    this.columnGrid = gw;
  }

  // Interpolates one grid row of the coefficients and the probability horizontally.
  private fillRow(
    gridRow: number,
    a: Float32Array,
    b: Float32Array,
    p: Float32Array,
    width: number,
  ) {
    const { coefA, coefB, work, columns, columnWeights } = this;
    const offset = gridRow * this.width;
    const last = this.width - 1;
    for (let x = 0; x < width; x++) {
      const column = columns[x];
      const c = offset + column;
      const next = column < last ? c + 1 : c;
      const t = columnWeights[x];
      a[x] = coefA[c] + t * (coefA[next] - coefA[c]);
      b[x] = coefB[c] + t * (coefB[next] - coefB[c]);
      p[x] = work[c] + t * (work[next] - work[c]);
    }
  }
}

function checkLayout(probabilities: Float32Array, length: number, rect: Rect) {
  const { x, y, width, height } = rect;
  if (
    probabilities.length !== length ||
    !Number.isInteger(x) ||
    !Number.isInteger(y) ||
    !Number.isInteger(width) ||
    !Number.isInteger(height) ||
    x < 0 ||
    y < 0 ||
    width < 1 ||
    height < 1 ||
    x + width > MODEL_SIZE ||
    y + height > MODEL_SIZE
  )
    throw new Error('mask-layout');
}
