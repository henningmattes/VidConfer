/// <reference lib="webworker" />
// Composes the protected camera picture: model input, matte and background.
// Runs inside the segmentation worker; any exception must reach the caller,
// which then stops the camera instead of showing an unprocessed picture.
import {
  MODEL_SIZE,
  MatteRefiner,
  boundsInFrame,
  chooseRegion,
  modelRect,
  regionFits,
  type Bounds,
  type Rect,
} from './matte.ts';

/** Runs the model: planar RGB in 0..1 (3 × 256 × 256) to 256 × 256 person probabilities. */
export type Infer = (values: Float32Array) => Promise<Float32Array>;

export interface CompositorOptions {
  /** Upper bound for the pixels refined per frame; larger outputs refine at reduced scale. */
  maxMattePixels?: number;
  /** Whole-frame check for people outside the tracked region, in milliseconds. */
  probeInterval?: number;
}

const sameRect = (a: Rect | undefined, b: Rect) =>
  !!a && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;

const union = (a: Bounds, b?: Bounds): Bounds =>
  b
    ? {
        x0: Math.min(a.x0, b.x0),
        y0: Math.min(a.y0, b.y0),
        x1: Math.max(a.x1, b.x1),
        y1: Math.max(a.y1, b.y1),
      }
    : a;

// The smallest rectangle containing both.
const cover = (a: Rect, b: Rect): Rect => {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return {
    x,
    y,
    width: Math.max(a.x + a.width, b.x + b.width) - x,
    height: Math.max(a.y + a.height, b.y + b.height) - y,
  };
};

export class Compositor {
  background = '#d9e4d9';
  backgroundImage?: ImageBitmap;
  private readonly input = new OffscreenCanvas(MODEL_SIZE, MODEL_SIZE);
  private readonly inputContext = this.input.getContext('2d', { willReadFrequently: true })!;
  private readonly values = new Float32Array(3 * MODEL_SIZE * MODEL_SIZE);
  private readonly guide = new OffscreenCanvas(1, 1);
  private readonly guideContext = this.guide.getContext('2d', { willReadFrequently: true })!;
  private readonly mask = new OffscreenCanvas(1, 1);
  private readonly maskContext = this.mask.getContext('2d')!;
  private maskData?: ImageData;
  private readonly output = new OffscreenCanvas(1280, 720);
  private readonly outputContext = this.output.getContext('2d')!;
  private readonly refiner = new MatteRefiner();
  private readonly maxMattePixels: number;
  private readonly probeInterval: number;
  private pixels: Uint8ClampedArray = new Uint8ClampedArray(0);
  private probabilities: Float32Array = new Float32Array(0);
  private generation = Number.NaN;
  private matteWidth = 0;
  private matteHeight = 0;
  private region?: Rect;
  private previousRegion?: Rect;
  private person?: Bounds;
  private lastFrame = 0;
  private lastProbe = Number.NEGATIVE_INFINITY;
  /** Model runs of the last frame (1, or 2 with a whole-frame check), for diagnostics. */
  runs = 0;

  constructor(
    private readonly infer: Infer,
    options: CompositorOptions = {},
  ) {
    this.maxMattePixels = options.maxMattePixels ?? 1280 * 720;
    this.probeInterval = options.probeInterval ?? 1000;
    this.inputContext.imageSmoothingQuality = 'medium';
  }

  /** The person region of the next frame in matte pixels, for tests and diagnostics. */
  get trackedRegion(): Rect | undefined {
    return this.region && { ...this.region };
  }

  async compose(
    image: ImageBitmap,
    width: number,
    height: number,
    generation: number,
    now: number,
  ): Promise<ImageBitmap> {
    if (!(width > 0 && height > 0 && image.width > 0 && image.height > 0))
      throw new Error('frame-size');
    // Placement of the camera picture in the output, as before: fitted and centred.
    const fit = Math.min(width / image.width, height / image.height);
    const frameWidth = image.width * fit;
    const frameHeight = image.height * fit;
    const frameX = (width - frameWidth) / 2;
    const frameY = (height - frameHeight) / 2;
    // The matte is refined at output size, limited to maxMattePixels.
    const reduce = Math.min(1, Math.sqrt(this.maxMattePixels / (frameWidth * frameHeight)));
    const mw = Math.max(1, Math.round(frameWidth * reduce));
    const mh = Math.max(1, Math.round(frameHeight * reduce));
    if (generation !== this.generation || mw !== this.matteWidth || mh !== this.matteHeight) {
      this.generation = generation;
      this.matteWidth = mw;
      this.matteHeight = mh;
      this.region = undefined;
      this.previousRegion = undefined;
      this.person = undefined;
      this.lastProbe = Number.NEGATIVE_INFINITY;
      this.lastFrame = now;
      this.refiner.reset();
      this.mask.width = mw;
      this.mask.height = mh;
      // White, fully transparent; render() writes only the alpha bytes.
      this.maskData = new ImageData(mw, mh);
      new Uint32Array(this.maskData.data.buffer).fill(0x00ffffff);
    }
    const elapsed = now - this.lastFrame;
    this.lastFrame = now;
    const full: Rect = { x: 0, y: 0, width: mw, height: mh };
    let region = this.region ?? full;
    this.runs = 0;
    const probe = now - this.lastProbe >= this.probeInterval;
    if (probe) this.lastProbe = now;
    // Look at the whole frame now and then, so that a person entering outside the
    // tracked region is found, and the region can shrink again. Without a region
    // the main run below covers the whole frame anyway.
    if (probe && !sameRect(region, full)) {
      const grid = await this.run(image, full);
      const found = this.refiner.locate(this.probabilities, grid);
      if (found) {
        const bounds = union(boundsInFrame(found, grid, full), this.person);
        if (!regionFits(bounds, region, mw, mh)) region = chooseRegion(bounds, mw, mh);
      }
    }
    const grid = await this.run(image, region);
    if (!sameRect(this.previousRegion, region)) this.refiner.reset();
    this.previousRegion = region;
    this.refiner.update(this.probabilities, this.pixels, grid, elapsed);
    // Edge-aware upsampling uses the camera picture of the region at matte size.
    const sx = image.width / mw;
    const sy = image.height / mh;
    if (this.guide.width !== region.width || this.guide.height !== region.height) {
      this.guide.width = region.width;
      this.guide.height = region.height;
    }
    this.guideContext.drawImage(
      image,
      region.x * sx,
      region.y * sy,
      region.width * sx,
      region.height * sy,
      0,
      0,
      region.width,
      region.height,
    );
    const guide = this.guideContext.getImageData(0, 0, region.width, region.height).data;
    const maskData = this.maskData!;
    this.refiner.render(
      guide,
      region.width,
      region.height,
      maskData.data,
      mw,
      mh,
      region.x,
      region.y,
    );
    this.maskContext.putImageData(maskData, 0, 0);
    // Track the person. The whole-frame view places the region; between whole-frame
    // checks the region only grows when the person reaches its edge, so it cannot
    // drift away from the person.
    if (sameRect(region, full)) {
      const found = this.refiner.locate(this.probabilities, grid);
      this.person = found ? boundsInFrame(found, grid, full) : undefined;
      this.region = this.person ? chooseRegion(this.person, mw, mh) : undefined;
    } else {
      const found = this.refiner.bounds();
      this.person = found ? boundsInFrame(found, grid, region) : undefined;
      if (!this.person) this.region = undefined;
      else if (!regionFits(this.person, region, mw, mh, false))
        this.region = cover(region, chooseRegion(this.person, mw, mh));
      else this.region = region;
    }
    return this.composite(image, width, height, frameX, frameY, frameWidth, frameHeight);
  }

  // Model input: the region undistorted, centred, edges repeated into the padding.
  private async run(image: ImageBitmap, region: Rect): Promise<Rect> {
    const context = this.inputContext;
    const sx = image.width / this.matteWidth;
    const sy = image.height / this.matteHeight;
    const x = region.x * sx;
    const y = region.y * sy;
    const w = region.width * sx;
    const h = region.height * sy;
    const rect = modelRect(region.width, region.height);
    context.drawImage(image, x, y, w, h, rect.x, rect.y, rect.width, rect.height);
    const right = rect.x + rect.width;
    const bottom = rect.y + rect.height;
    if (rect.y > 0) context.drawImage(image, x, y, w, 1, rect.x, 0, rect.width, rect.y);
    if (bottom < MODEL_SIZE)
      context.drawImage(image, x, y + h - 1, w, 1, rect.x, bottom, rect.width, MODEL_SIZE - bottom);
    if (rect.x > 0) context.drawImage(image, x, y, 1, h, 0, rect.y, rect.x, rect.height);
    if (right < MODEL_SIZE)
      context.drawImage(image, x + w - 1, y, 1, h, right, rect.y, MODEL_SIZE - right, rect.height);
    const pixels = context.getImageData(0, 0, MODEL_SIZE, MODEL_SIZE).data;
    const values = this.values;
    const plane = MODEL_SIZE * MODEL_SIZE;
    for (let p = 0, o = 0; p < plane; p++, o += 4) {
      values[p] = pixels[o] / 255;
      values[p + plane] = pixels[o + 1] / 255;
      values[p + plane * 2] = pixels[o + 2] / 255;
    }
    this.probabilities = await this.infer(values);
    this.pixels = pixels;
    this.runs++;
    return rect;
  }

  private composite(
    image: ImageBitmap,
    width: number,
    height: number,
    x: number,
    y: number,
    w: number,
    h: number,
  ): ImageBitmap {
    const { output, outputContext: context, backgroundImage } = this;
    if (output.width !== width || output.height !== height) {
      output.width = width;
      output.height = height;
    }
    context.globalCompositeOperation = 'source-over';
    context.clearRect(0, 0, width, height);
    context.drawImage(image, x, y, w, h);
    context.globalCompositeOperation = 'destination-in';
    context.drawImage(this.mask, x, y, w, h);
    context.globalCompositeOperation = 'destination-over';
    if (backgroundImage) {
      const scale = Math.max(width / backgroundImage.width, height / backgroundImage.height);
      context.drawImage(
        backgroundImage,
        (width - backgroundImage.width * scale) / 2,
        (height - backgroundImage.height * scale) / 2,
        backgroundImage.width * scale,
        backgroundImage.height * scale,
      );
    }
    context.fillStyle = this.background;
    context.fillRect(0, 0, width, height);
    context.globalCompositeOperation = 'source-over';
    return output.transferToImageBitmap();
  }
}
