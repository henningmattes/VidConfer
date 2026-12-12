import { defineConfig } from '@playwright/test';
import path from 'node:path';

// Own config for the SFU prototype. Run from the repository root:
//   npx playwright test -c native/sfu/playwright.config.ts
// Ports: UDP 4421 (media), TCP 4422 (signalling + test page). The server is always started
// here and never reused, so a foreign process on 4422 makes the run fail instead of being used.
const root = import.meta.dirname;
const exe = process.platform === 'win32' ? '.exe' : '';
const sfuBin = path.join(root, 'target', 'release', `vidconfer-sfu${exe}`);
const sfuArgs = process.env.SFU_ARGS ?? '--inspect';

export default defineConfig({
  testDir: './tests',
  outputDir: './test-results',
  fullyParallel: false,
  workers: 1,
  timeout: 180_000,
  expect: { timeout: 45_000 },
  reporter: [['list']],
  use: {
    baseURL: 'http://127.0.0.1:4422',
    headless: true,
    viewport: { width: 1280, height: 900 },
    permissions: ['camera', 'microphone'],
    launchOptions: {
      args: [
        '--use-fake-device-for-media-stream',
        '--use-fake-ui-for-media-stream',
        '--autoplay-policy=no-user-gesture-required',
        // The SFU announces 127.0.0.1; let Chromium gather loopback candidates too.
        '--allow-loopback-in-peer-connection',
      ],
    },
    trace: 'off',
    screenshot: 'only-on-failure',
  },
  webServer: {
    command: `cargo build --release -p vidconfer-sfu -p sframe-check && "${sfuBin}" ${sfuArgs}`,
    cwd: root,
    url: 'http://127.0.0.1:4422/health',
    reuseExistingServer: false,
    timeout: 900_000,
    stdout: 'ignore',
    stderr: 'pipe',
  },
});
