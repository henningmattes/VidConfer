import { readFile } from 'node:fs/promises';
import type { BrowserContext, Page } from '@playwright/test';

// Same default and variable as playwright.config.ts.
export const PORT = Number(process.env.E2E_PORT || 4310);
export const ORIGIN = `http://localhost:${PORT}`;

export async function installMediaInstrumentation(context: BrowserContext, human = true) {
  const image = human
    ? `data:image/png;base64,${(await readFile('tests/fixtures/astronaut.png')).toString('base64')}`
    : '';
  await context.addInitScript(
    ({ image }) => {
      const w = window as unknown as {
        __rawCamera: MediaStreamTrack[];
        __attachments: { id: string; kind: string }[];
        __workers: Worker[];
        __sockets: WebSocket[];
      };
      w.__rawCamera = [];
      w.__attachments = [];
      w.__workers = [];
      w.__sockets = [];
      const nativeAdd = RTCPeerConnection.prototype.addTrack;
      RTCPeerConnection.prototype.addTrack = function (track, ...streams) {
        w.__attachments.push({ id: track.id, kind: track.kind });
        return nativeAdd.call(this, track, ...streams);
      };
      const trace = {
        pcs: [] as RTCPeerConnection[],
        errors: [] as {
          index: number;
          method: string;
          error: string;
          before: string;
          after: string;
        }[],
      };
      (window as any).__rtcTrace = trace;
      const NativePC = window.RTCPeerConnection;
      window.RTCPeerConnection = class extends NativePC {
        constructor(config?: RTCConfiguration) {
          super(config);
          trace.pcs.push(this);
        }
      };
      for (const method of [
        'setLocalDescription',
        'setRemoteDescription',
        'addIceCandidate',
      ] as const) {
        const native = NativePC.prototype[method] as (...args: any[]) => Promise<any>;
        (NativePC.prototype as any)[method] = function (this: RTCPeerConnection, ...args: any[]) {
          const before = this.signalingState;
          return native.apply(this, args).catch((error) => {
            trace.errors.push({
              index: trace.pcs.indexOf(this),
              method,
              error: error.name,
              before,
              after: this.signalingState,
            });
            throw error;
          });
        };
      }
      const WorkerClass = window.Worker;
      window.Worker = class extends WorkerClass {
        constructor(url: string | URL, options?: WorkerOptions) {
          super(url, options);
          w.__workers.push(this);
        }
      };
      const SocketClass = window.WebSocket;
      window.WebSocket = class extends SocketClass {
        constructor(url: string | URL, protocols?: string | string[]) {
          super(url, protocols);
          w.__sockets.push(this);
        }
      };
      if (image) {
        const get = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
        navigator.mediaDevices.getUserMedia = async (constraints) => {
          if (!constraints?.video) return get(constraints);
          const picture = new Image();
          picture.src = image;
          await picture.decode();
          const canvas = document.createElement('canvas');
          canvas.width = 1280;
          canvas.height = 720;
          const ctx = canvas.getContext('2d')!;
          ctx.drawImage(picture, 0, 0, canvas.width, canvas.height);
          const raw = canvas.captureStream(20);
          raw.getVideoTracks().forEach((t) => w.__rawCamera.push(t));
          // Keep the synthetic source live, just like a camera, without real hardware.
          const interval = setInterval(() => {
            ctx.drawImage(picture, 0, 0, canvas.width, canvas.height);
          }, 100);
          raw
            .getVideoTracks()
            .forEach((t) => t.addEventListener('ended', () => clearInterval(interval)));
          return raw;
        };
      }
      let screenNumber = 0;
      navigator.mediaDevices.getDisplayMedia = async () => {
        const number = ++screenNumber;
        const canvas = document.createElement('canvas');
        canvas.width = 1280;
        canvas.height = 720;
        const ctx = canvas.getContext('2d')!;
        // A method remains self-contained when tsx serializes this browser
        // fixture; an assigned function would inject a module-only __name helper.
        const painter = {
          paint() {
            ctx.fillStyle = number % 2 ? '#e2d8bc' : '#abc7d5';
            ctx.fillRect(0, 0, 1280, 720);
            ctx.fillStyle = '#254336';
            ctx.font = '50px sans-serif';
            ctx.fillText(`Testfenster ${number}`, 90, 160);
            ctx.font = '24px sans-serif';
            ctx.fillText('Synthetische Fensterquelle für den Integrationstest', 90, 230);
            ctx.fillText(new Date().toISOString(), 90, 300);
          },
        };
        painter.paint();
        const stream = canvas.captureStream(10);
        const interval = setInterval(() => painter.paint(), 200);
        stream
          .getVideoTracks()
          .forEach((t) => t.addEventListener('ended', () => clearInterval(interval)));
        return stream;
      };
    },
    { image },
  );
}
export async function createRoom(page: Page, password = '', waitingRoom = false) {
  await page.goto(`${ORIGIN}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  if (password) await page.locator('#room-password').fill(password);
  if (waitingRoom) await page.locator('#room-waiting').check();
  // The server allows six new rooms per minute and address. A fast suite can exceed
  // that; then wait for the next window, as a person would, instead of failing.
  for (let attempt = 0; ; attempt++) {
    const created = page.waitForResponse(
      (r) => r.url().endsWith('/api/rooms') && r.request().method() === 'POST',
    );
    await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    const response = await created;
    if (response.status() !== 429 || attempt >= 2) break;
    await page.waitForTimeout((Number(response.headers()['retry-after']) || 60) * 1000 + 500);
  }
  await page.locator('#display-name').waitFor();
  return page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
}
export async function preview(page: Page, name: string, camera = true) {
  await page.locator('#display-name').fill(name);
  if (camera) {
    await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
    await page.waitForFunction(
      () =>
        document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
      undefined,
      { timeout: 45_000 },
    );
  }
}
export async function join(page: Page, name: string, camera = true, password = '') {
  await preview(page, name, camera);
  if (password) await page.locator('#conference-password').fill(password);
  await page.getByTestId('join-button').click();
  await page.locator('.call-toolbar').waitFor();
}
// Keeps every RTCDataChannel of the page, so a test can act like a modified client and
// send its own messages over an already authenticated channel.
export async function captureDataChannels(context: BrowserContext) {
  await context.addInitScript(() => {
    const w = window as unknown as { __channels: RTCDataChannel[] };
    w.__channels = [];
    const create = RTCPeerConnection.prototype.createDataChannel;
    RTCPeerConnection.prototype.createDataChannel = function (
      this: RTCPeerConnection,
      ...args: Parameters<RTCPeerConnection['createDataChannel']>
    ) {
      const channel = create.apply(this, args);
      w.__channels.push(channel);
      return channel;
    };
    const NativePC = window.RTCPeerConnection;
    window.RTCPeerConnection = class extends NativePC {
      constructor(config?: RTCConfiguration) {
        super(config);
        this.addEventListener('datachannel', (event) => w.__channels.push(event.channel));
      }
    };
  });
}
export async function sendOnChannels(page: Page, message: object) {
  return page.evaluate((data) => {
    let sent = 0;
    for (const channel of (window as any).__channels as RTCDataChannel[])
      if (channel.readyState === 'open') {
        channel.send(data);
        sent++;
      }
    return sent;
  }, JSON.stringify(message));
}
export async function rawWasNeverSent(page: Page) {
  return page.evaluate(() => {
    const w = window as any;
    const raw = new Set(w.__rawCamera.map((t: MediaStreamTrack) => t.id));
    return w.__attachments.every(
      (t: { id: string; kind: string }) => t.kind !== 'video' || !raw.has(t.id),
    );
  });
}
