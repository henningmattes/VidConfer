import { spawn } from 'node:child_process';
const children = [
  spawn(process.execPath, ['node_modules/tsx/dist/cli.mjs', 'watch', 'apps/server/index.ts'], {
    stdio: 'inherit',
    env: {
      ...process.env,
      ALLOWED_ORIGIN: process.env.ALLOWED_ORIGIN || 'http://localhost:5173,http://127.0.0.1:5173',
    },
  }),
  spawn(
    process.execPath,
    ['node_modules/vite/bin/vite.js', '--config', 'apps/web/vite.config.ts'],
    { stdio: 'inherit' },
  ),
];
for (const child of children)
  child.on('exit', (code) => {
    if (code) {
      children.forEach((c) => c.kill());
      process.exitCode = code;
    }
  });
for (const signal of ['SIGINT', 'SIGTERM'])
  process.on(signal, () => {
    children.forEach((c) => c.kill());
    process.exit();
  });
