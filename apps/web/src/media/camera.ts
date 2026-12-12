const protectedTracks = new WeakSet<MediaStreamTrack>();
const ORIGINAL_BACKGROUND =
  'Hintergrund wird nicht ersetzt: Andere sehen deinen echten Hintergrund.';
export const isProtectedCameraTrack = (track: MediaStreamTrack) => protectedTracks.has(track);

/**
 * Size of the camera picture handed to the worker: at least the output size, and
 * a short side of at least 360 px, so that the model's 256 px input can show the
 * person region in full detail even for the smallest output.
 */
export function workerFrameSize(
  videoWidth: number,
  videoHeight: number,
  width: number,
  height: number,
) {
  const scale = Math.min(
    1,
    Math.max(
      Math.min(width / videoWidth, height / videoHeight),
      360 / Math.min(videoWidth, videoHeight),
    ),
  );
  return {
    width: Math.max(1, Math.round(videoWidth * scale)),
    height: Math.max(1, Math.round(videoHeight * scale)),
  };
}
export interface CameraStatus {
  state: 'idle' | 'loading' | 'ready' | 'error';
  message: string;
  inferenceMs: number;
  frames: number;
}

export class ProtectedCamera {
  readonly stream: MediaStream;
  private canvas = document.createElement('canvas');
  private context: CanvasRenderingContext2D;
  private video = document.createElement('video');
  private raw?: MediaStream;
  private worker?: Worker;
  private workerReady?: Promise<void>;
  private generation = 0;
  private running = false;
  private pending = false;
  private timer?: ReturnType<typeof setTimeout>;
  private watchdog?: ReturnType<typeof setTimeout>;
  private highQuality = false;
  private participants = 1;
  private openMicrophones = 0;
  private backgroundGeneration = 0;
  private frames = 0;
  private notifiedAt = 0;
  private background = '#d9e4d9';
  private backgroundFile?: Blob;
  // Replacing the background is the default. Only the user's explicit choice turns it
  // off; errors never do.
  private replace = true;
  private workerOk = false;
  status: CameraStatus = {
    state: 'idle',
    message: 'Die Kamera ist ausgeschaltet.',
    inferenceMs: 0,
    frames: 0,
  };
  onStatus?: (status: CameraStatus) => void;
  constructor() {
    this.canvas.width = this.outputWidth;
    this.canvas.height = (this.outputWidth * 9) / 16;
    this.context = this.canvas.getContext('2d', { alpha: false })!;
    this.placeholder();
    this.stream =
      typeof this.canvas.captureStream === 'function'
        ? this.canvas.captureStream(20)
        : new MediaStream();
    this.stream.getVideoTracks().forEach((t) => {
      protectedTracks.add(t);
      t.enabled = false;
    });
    this.video.muted = true;
    this.video.autoplay = true;
    this.video.playsInline = true;
  }
  private update(state: CameraStatus['state'], message: string, inferenceMs = 0) {
    const notify =
      state !== this.status.state ||
      message !== this.status.message ||
      state !== 'ready' ||
      performance.now() - this.notifiedAt >= 1000;
    this.status = { state, message, inferenceMs, frames: this.frames };
    if (notify) {
      this.notifiedAt = performance.now();
      this.onStatus?.(this.status);
    }
  }
  private placeholder() {
    this.context.globalCompositeOperation = 'source-over';
    this.context.fillStyle = '#183735';
    this.context.fillRect(0, 0, this.canvas.width, this.canvas.height);
    this.context.fillStyle = '#cee8be';
    this.context.font = '500 28px system-ui';
    this.context.textAlign = 'center';
    this.context.fillText('Geschützte Kamera', this.canvas.width / 2, this.canvas.height / 2);
  }
  private prepare(): Promise<void> {
    if (this.workerReady) return this.workerReady;
    this.workerReady = new Promise((resolve, reject) => {
      this.worker = new Worker(new URL('./segmentation.worker.ts', import.meta.url), {
        type: 'module',
      });
      const startup = setTimeout(() => {
        reject(
          new Error('Das Laden des Hintergrundschutzes dauert zu lange. Bitte erneut versuchen.'),
        );
        this.fail('Der Hintergrundschutz ist noch nicht verfügbar.');
      }, 45_000);
      this.worker.onmessage = (event) => {
        const m = event.data;
        if (m.type === 'ready') {
          clearTimeout(startup);
          this.workerOk = true;
          resolve();
          void this.setBackground(this.background, this.backgroundFile);
        }
        if (m.type === 'fault') {
          clearTimeout(startup);
          reject(new Error(m.reason));
          this.fail(m.reason);
        }
        if (m.type === 'frame') {
          clearTimeout(this.watchdog);
          this.pending = false;
          if (this.running && m.generation === this.generation) {
            this.context.globalCompositeOperation = 'source-over';
            this.context.drawImage(m.image, 0, 0, this.canvas.width, this.canvas.height);
            this.frames++;
            this.update('ready', 'Hintergrund wird auf diesem Gerät ersetzt.', m.elapsed);
          }
          m.image.close();
          if (this.running) this.schedule();
        }
      };
      this.worker.onerror = () => {
        clearTimeout(startup);
        reject(new Error('Der Hintergrundschutz ist auf diesem Gerät nicht verfügbar.'));
        this.fail('Der Hintergrundschutz ist auf diesem Gerät nicht verfügbar.');
      };
      this.worker.postMessage({ type: 'init' });
    });
    return this.workerReady;
  }
  async start(deviceId?: string): Promise<void> {
    this.pause();
    const generation = ++this.generation;
    this.update(
      'loading',
      this.replace ? 'Hintergrundschutz wird vorbereitet …' : 'Kamera wird gestartet …',
    );
    try {
      if (
        !window.isSecureContext ||
        !navigator.mediaDevices?.getUserMedia ||
        !this.canvas.captureStream ||
        !window.OffscreenCanvas
      )
        throw new Error(
          'Für die geschützte Kamera wird ein aktueller Browser über HTTPS benötigt.',
        );
      // Without replacement the model is not needed; it is loaded once replacement is chosen.
      if (this.replace) await this.prepare();
      if (generation !== this.generation) return;
      const raw = await navigator.mediaDevices.getUserMedia({
        video: {
          width: { ideal: 1280 },
          height: { ideal: 720 },
          frameRate: { ideal: 20, max: 24 },
          ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
        },
        audio: false,
      });
      if (generation !== this.generation) {
        raw.getTracks().forEach((t) => t.stop());
        return;
      }
      this.raw = raw;
      this.video.srcObject = raw;
      await this.video.play();
      if (generation !== this.generation) {
        raw.getTracks().forEach((t) => t.stop());
        return;
      }
      this.running = true;
      this.stream.getVideoTracks().forEach((t) => {
        t.enabled = true;
      });
      this.schedule();
    } catch (error) {
      if (generation === this.generation)
        this.fail(
          error instanceof Error && error.name === 'NotAllowedError'
            ? 'Kamerazugriff wurde nicht erlaubt. Du kannst ohne Kamera beitreten.'
            : error instanceof Error
              ? error.message
              : 'Die Kamera konnte nicht gestartet werden.',
        );
      throw error;
    }
  }
  get frameRate() {
    if (this.participants > 16 && this.openMicrophones > 12) return this.highQuality ? 3 : 2;
    return this.highQuality
      ? this.crowded
        ? 6
        : this.participants > 8
          ? 12
          : 20
      : this.participants > 8
        ? 5
        : 8;
  }
  private get crowded() {
    return this.participants > 16 && this.openMicrophones > 4;
  }
  get bitrate() {
    if (this.participants > 16 && this.openMicrophones > 12)
      return this.highQuality ? 120_000 : 40_000;
    if (this.highQuality) return this.crowded ? 180_000 : 500_000;
    // Up to eight participants a muted camera gets 640 × 360. Below about 300 kbit/s
    // Chromium starts the encoder at no more than 320 × 240, so the budget is 300 kbit/s.
    return this.crowded ? 60_000 : this.participants > 8 ? 100_000 : 300_000;
  }
  private get outputWidth() {
    if (this.highQuality) return this.crowded ? 384 : this.participants > 8 ? 640 : 1280;
    return this.participants > 8 ? 320 : 640;
  }
  private schedule() {
    clearTimeout(this.timer);
    this.timer = setTimeout(
      () => {
        void this.frame();
      },
      Math.round(1000 / this.frameRate),
    );
  }
  private async frame() {
    if (!this.running || this.pending || this.video.readyState < 2) {
      if (this.running) this.schedule();
      return;
    }
    if (!this.replace) {
      this.drawOriginal();
      this.frames++;
      this.update('ready', ORIGINAL_BACKGROUND);
      this.schedule();
      return;
    }
    if (!this.workerOk) {
      // Replacement was just chosen: never show the room while the model is loading.
      this.placeholder();
      this.schedule();
      return;
    }
    this.pending = true;
    const generation = this.generation;
    try {
      const width = this.canvas.width;
      const height = this.canvas.height;
      // Keep enough detail for the model while producing the smaller composed
      // output only once, before it reaches all RTP senders.
      const size = workerFrameSize(this.video.videoWidth, this.video.videoHeight, width, height);
      const image = await createImageBitmap(this.video, {
        resizeWidth: size.width,
        resizeHeight: size.height,
        resizeQuality: 'medium',
      });
      if (!this.running || generation !== this.generation) {
        image.close();
        this.pending = false;
        return;
      }
      this.watchdog = setTimeout(
        () => this.fail('Der Hintergrundschutz reagiert nicht. Die Kamera wurde angehalten.'),
        8000,
      );
      this.worker?.postMessage({ type: 'frame', image, generation, width, height }, [image]);
    } catch {
      this.fail('Das Kamerabild konnte nicht sicher verarbeitet werden.');
    }
  }
  private fail(message: string) {
    this.pause();
    this.worker?.terminate();
    this.worker = undefined;
    this.workerReady = undefined;
    this.workerOk = false;
    this.update('error', message);
  }
  // Only on the user's explicit choice: the same canvas track, without segmentation.
  private drawOriginal() {
    const { width, height } = this.canvas;
    const scale = Math.min(width / this.video.videoWidth, height / this.video.videoHeight);
    const w = this.video.videoWidth * scale;
    const h = this.video.videoHeight * scale;
    this.context.globalCompositeOperation = 'source-over';
    this.context.fillStyle = '#183735';
    this.context.fillRect(0, 0, width, height);
    this.context.drawImage(this.video, (width - w) / 2, (height - h) / 2, w, h);
  }
  get replacing() {
    return this.replace;
  }
  /** The user's explicit choice. It is never changed automatically, for example after errors. */
  async setReplacement(enabled: boolean) {
    if (this.replace === enabled) return;
    this.replace = enabled;
    if (!this.running) return;
    if (!enabled) {
      clearTimeout(this.watchdog);
      this.pending = false;
      this.schedule();
      return;
    }
    // Hide the room at once; composed frames resume as soon as the model is ready.
    this.placeholder();
    if (this.workerOk) return;
    this.update('loading', 'Hintergrundschutz wird vorbereitet …');
    try {
      await this.prepare();
    } catch {
      /* prepare() has already turned the camera off and reported the error. */
    }
  }
  private resize() {
    const width = this.outputWidth;
    if (this.canvas.width !== width) {
      this.canvas.width = width;
      this.canvas.height = (width * 9) / 16;
      this.placeholder();
    }
  }
  setQuality(microphoneOn: boolean) {
    this.highQuality = microphoneOn;
    this.resize();
  }
  setParticipantCount(count: number, openMicrophones = 0): boolean {
    const before = `${this.outputWidth}:${this.frameRate}:${this.bitrate}`;
    this.participants = count;
    this.openMicrophones = openMicrophones;
    this.resize();
    return before !== `${this.outputWidth}:${this.frameRate}:${this.bitrate}`;
  }
  async setBackground(color: string, file?: Blob) {
    const generation = ++this.backgroundGeneration;
    this.background = color;
    this.backgroundFile = file;
    const worker = this.worker;
    if (!worker) return;
    const image = file ? await createImageBitmap(file) : undefined;
    if (generation !== this.backgroundGeneration || this.worker !== worker) {
      image?.close();
      return;
    }
    worker.postMessage({ type: 'background', color, image }, image ? [image] : []);
  }
  pause() {
    this.generation++;
    this.running = false;
    this.pending = false;
    clearTimeout(this.timer);
    clearTimeout(this.watchdog);
    this.raw?.getTracks().forEach((t) => t.stop());
    this.raw = undefined;
    this.video.pause();
    this.video.srcObject = null;
    this.placeholder();
    this.stream.getVideoTracks().forEach((t) => {
      t.enabled = false;
    });
    this.update('idle', 'Die Kamera ist ausgeschaltet.');
  }
  dispose() {
    this.backgroundGeneration++;
    this.pause();
    this.stream.getTracks().forEach((t) => t.stop());
    this.worker?.terminate();
  }
}
