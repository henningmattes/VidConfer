import { defineConfig } from '@playwright/test';
import path from 'node:path';
// Browser tests of the server mode: the SFU (native/sfu, release build) and a signaling
// server with MEDIA_MODES=p2p,sfu. Run after `npm run build`:
//   npx playwright test -c playwright.sfu.config.ts
// Ports: E2E_PORT (signaling, default 4310), E2E_PORT+2 (SFU media, UDP), E2E_PORT+3 (SFU
// control, loopback). Separate from playwright.config.ts so the Node job needs no Rust.
const port = Number(process.env.E2E_PORT || 4310);
if (!Number.isInteger(port) || port < 1 || port > 65530) throw new Error('E2E_PORT ist ungültig.');
const origin = `http://localhost:${port}`;
const root = import.meta.dirname;
const target = process.env.CARGO_TARGET_DIR || path.join(root, 'native', 'sfu', 'target');
const binary = path.join(
  target,
  'release',
  `vidconfer-sfu${process.platform === 'win32' ? '.exe' : ''}`,
);
// Test secret only (also in tests/sfu-browser/sfu.spec.ts); production uses a credential.
const SFU_SECRET = 'e2e-test-secret-0123456789abcdefghijklmnop';
export default defineConfig({
  testDir: './tests/sfu-browser',
  fullyParallel: false,
  workers: 1,
  timeout: 180_000,
  expect: { timeout: 30_000 },
  reporter: [['list']],
  use: {
    baseURL: origin,
    viewport: { width: 1280, height: 900 },
    headless: true,
    permissions: ['camera', 'microphone'],
    launchOptions: {
      args: [
        '--use-fake-device-for-media-stream',
        '--use-fake-ui-for-media-stream',
        '--autoplay-policy=no-user-gesture-required',
        // The test SFU announces 127.0.0.1; let Chromium use loopback candidates.
        '--allow-loopback-in-peer-connection',
      ],
    },
    screenshot: 'only-on-failure',
    trace: 'off',
  },
  webServer: [
    {
      command: `cargo build --release --locked --manifest-path native/sfu/Cargo.toml -p vidconfer-sfu && "${binary}" --media 127.0.0.1:${port + 2} --control 127.0.0.1:${port + 3} --inspect`,
      url: `http://127.0.0.1:${port + 3}/health`,
      // Never reuse a foreign process on these ports.
      reuseExistingServer: false,
      timeout: 900_000,
      env: { SFU_CONTROL_SECRET: SFU_SECRET, RUST_LOG: 'vidconfer_sfu=warn' },
    },
    {
      command: 'node dist/server/apps/server/index.js',
      url: `${origin}/api/health`,
      reuseExistingServer: false,
      timeout: 20_000,
      env: {
        PORT: String(port),
        ALLOWED_ORIGIN: origin,
        DATA_DIR: './test-results/server-data-sfu',
        ORGANIZER_AUTH: 'off',
        MEDIA_MODES: 'p2p,sfu',
        SFU_CONTROL_URL: `ws://127.0.0.1:${port + 3}/control`,
        SFU_CONTROL_SECRET: SFU_SECRET,
      },
    },
  ],
});
