/// <reference lib="webworker" />
import * as ort from 'onnxruntime-web/wasm';
import { sha256 as pinnedModelHash } from '../../../../assets/models/model-manifest.json';

const scope = self as unknown as DedicatedWorkerGlobalScope;
let session: ort.InferenceSession | undefined;
let background = '#d9e4d9';
let backgroundImage: ImageBitmap | undefined;
const inputCanvas = new OffscreenCanvas(256, 256);
const inputContext = inputCanvas.getContext('2d', { willReadFrequently: true })!;
const maskCanvas = new OffscreenCanvas(256, 256);
const maskContext = maskCanvas.getContext('2d')!;
const composite = new OffscreenCanvas(1280, 720);
const context = composite.getContext('2d')!;
const rgba = new Uint8ClampedArray(256 * 256 * 4);
const values = new Float32Array(256 * 256 * 3);
let busy = false;

async function initialize() {
  ort.env.wasm.wasmPaths = '/runtime/1.31.1/';
  ort.env.wasm.numThreads = 1;
  ort.env.wasm.proxy = false;
  ort.env.logLevel = 'fatal';
  const manifestResponse = await fetch('/models/model-manifest.json', {
    cache: 'no-store',
    credentials: 'same-origin',
  });
  if (!manifestResponse.ok) throw new Error('model-manifest');
  const manifest = await manifestResponse.json();
  if (manifest.file !== 'selfie-segmentation.onnx' || manifest.sha256 !== pinnedModelHash)
    throw new Error('model-manifest');
  const response = await fetch(`/models/${manifest.file}?sha256=${manifest.sha256}`, {
    credentials: 'same-origin',
  });
  if (!response.ok) throw new Error('model');
  const bytes = await response.arrayBuffer();
  const hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (b) =>
    b.toString(16).padStart(2, '0'),
  ).join('');
  if (hash !== manifest.sha256) throw new Error('model-checksum');
  session = await ort.InferenceSession.create(bytes, {
    executionProviders: ['wasm'],
    graphOptimizationLevel: 'all',
    logSeverityLevel: 4,
  });
  if (session.inputNames[0] !== 'pixel_values' || session.outputNames[0] !== 'alphas')
    throw new Error('model-layout');
  scope.postMessage({ type: 'ready' });
}

async function processFrame(image: ImageBitmap, generation: number, width: number, height: number) {
  if (busy || !session) {
    image.close();
    return;
  }
  busy = true;
  const started = performance.now();
  let input: ort.Tensor | undefined;
  let output: ort.InferenceSession.OnnxValueMapType | undefined;
  try {
    inputContext.drawImage(image, 0, 0, 256, 256);
    const data = inputContext.getImageData(0, 0, 256, 256).data;
    const plane = 256 * 256;
    for (let p = 0; p < plane; p++) {
      values[p] = data[p * 4] / 255;
      values[p + plane] = data[p * 4 + 1] / 255;
      values[p + plane * 2] = data[p * 4 + 2] / 255;
    }
    input = new ort.Tensor('float32', values, [1, 3, 256, 256]);
    output = await session.run({ pixel_values: input });
    const mask = output.alphas.data as Float32Array;
    if (mask.length !== plane) throw new Error('mask-layout');
    for (let p = 0; p < plane; p++) {
      const probability = mask[p];
      if (!Number.isFinite(probability)) throw new Error('mask-invalid');
      const t = Math.min(1, Math.max(0, (probability - 0.45) / 0.3));
      rgba[p * 4] = 255;
      rgba[p * 4 + 1] = 255;
      rgba[p * 4 + 2] = 255;
      rgba[p * 4 + 3] = Math.round(t * t * (3 - 2 * t) * 255);
    }
    maskContext.putImageData(new ImageData(rgba, 256, 256), 0, 0);
    if (composite.width !== width || composite.height !== height) {
      composite.width = width;
      composite.height = height;
    }
    const foregroundScale = Math.min(width / image.width, height / image.height);
    const foregroundWidth = image.width * foregroundScale;
    const foregroundHeight = image.height * foregroundScale;
    const x = (width - foregroundWidth) / 2;
    const y = (height - foregroundHeight) / 2;
    context.globalCompositeOperation = 'source-over';
    context.clearRect(0, 0, composite.width, composite.height);
    context.drawImage(image, x, y, foregroundWidth, foregroundHeight);
    context.globalCompositeOperation = 'destination-in';
    context.drawImage(maskCanvas, x, y, foregroundWidth, foregroundHeight);
    context.globalCompositeOperation = 'destination-over';
    if (backgroundImage) {
      const scale = Math.max(
        composite.width / backgroundImage.width,
        composite.height / backgroundImage.height,
      );
      context.drawImage(
        backgroundImage,
        (composite.width - backgroundImage.width * scale) / 2,
        (composite.height - backgroundImage.height * scale) / 2,
        backgroundImage.width * scale,
        backgroundImage.height * scale,
      );
    }
    context.fillStyle = background;
    context.fillRect(0, 0, composite.width, composite.height);
    context.globalCompositeOperation = 'source-over';
    const result = composite.transferToImageBitmap();
    scope.postMessage(
      { type: 'frame', image: result, generation, elapsed: performance.now() - started },
      [result],
    );
  } finally {
    image.close();
    input?.dispose();
    if (output) Object.values(output).forEach((t) => t.dispose());
    busy = false;
  }
}

scope.onmessage = (event) => {
  const m = event.data;
  if (m.type === 'init')
    void initialize().catch(() =>
      scope.postMessage({
        type: 'fault',
        reason: 'Der Hintergrundschutz konnte nicht gestartet werden.',
      }),
    );
  if (m.type === 'background') {
    background = /^#[0-9a-f]{6}$/i.test(m.color) ? m.color : '#d9e4d9';
    backgroundImage?.close();
    backgroundImage = m.image;
  }
  if (m.type === 'frame')
    void processFrame(m.image, m.generation, m.width, m.height).catch(() =>
      scope.postMessage({
        type: 'fault',
        reason: 'Der Hintergrundschutz wurde angehalten. Die Kamera bleibt geschützt.',
      }),
    );
};
