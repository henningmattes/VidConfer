/// <reference lib="webworker" />
import * as ort from 'onnxruntime-web/wasm';
import { sha256 as pinnedModelHash } from '../../../../assets/models/model-manifest.json';
import { Compositor } from './compositor.ts';
import { MODEL_SIZE } from './matte.ts';

const scope = self as unknown as DedicatedWorkerGlobalScope;
let session: ort.InferenceSession | undefined;
const probabilities = new Float32Array(MODEL_SIZE * MODEL_SIZE);
let busy = false;

async function infer(values: Float32Array): Promise<Float32Array> {
  if (!session) throw new Error('model');
  const input = new ort.Tensor('float32', values, [1, 3, MODEL_SIZE, MODEL_SIZE]);
  let output: ort.InferenceSession.OnnxValueMapType | undefined;
  try {
    output = await session.run({ pixel_values: input });
    const mask = output.alphas?.data;
    if (!(mask instanceof Float32Array) || mask.length !== probabilities.length)
      throw new Error('mask-layout');
    probabilities.set(mask);
    return probabilities;
  } finally {
    input.dispose();
    if (output) Object.values(output).forEach((t) => t.dispose());
  }
}

const compositor = new Compositor(infer);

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
  try {
    const result = await compositor.compose(image, width, height, generation, started);
    scope.postMessage(
      { type: 'frame', image: result, generation, elapsed: performance.now() - started },
      [result],
    );
  } finally {
    image.close();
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
    const color = /^#[0-9a-f]{6}$/i.test(m.color) ? m.color : '#d9e4d9';
    compositor.background = color;
    compositor.backgroundImage?.close();
    compositor.backgroundImage = m.image;
  }
  if (m.type === 'frame')
    void processFrame(m.image, m.generation, m.width, m.height).catch(() =>
      scope.postMessage({
        type: 'fault',
        reason: 'Der Hintergrundschutz wurde angehalten. Die Kamera bleibt geschützt.',
      }),
    );
};
