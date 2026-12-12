import { expect, test, type Browser } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { frameCounts, join, leaveAll, remotes, sfuJson, workerStats, type Participant } from './helpers';

// Opt-in measurement of the SFU process (CPU time, memory) with N SFrame-encrypted participants:
//   SFU_MEASURE=1 SFU_ARGS=--debug npx playwright test -c native/sfu/playwright.config.ts sfu-measure
// SFU_ARGS=--debug exposes /debug/stats (pid, counters) without the costly --inspect sampling.
// Browsers run on the same machine, so the numbers are an upper bound for SFU work under
// CPU contention, not a capacity statement.

const sizes = (process.env.SFU_MEASURE_SIZES ?? '3,10').split(',').map(Number);
const windowMs = Number(process.env.SFU_MEASURE_SECONDS ?? 30) * 1000;
/** Number of participants with an open microphone (default: all). */
const mics = process.env.SFU_MEASURE_MICS ? Number(process.env.SFU_MEASURE_MICS) : Infinity;

interface ProcSample {
  cpuMs: number;
  rss: number;
  peakRss: number;
  privateBytes: number;
}

function sampleProcess(pid: number): ProcSample {
  if (process.platform === 'win32') {
    const ps = `$p = Get-Process -Id ${pid}; "{0} {1} {2} {3}" -f $p.TotalProcessorTime.TotalMilliseconds, $p.WorkingSet64, $p.PeakWorkingSet64, $p.PrivateMemorySize64`;
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps]).toString().trim();
    const [cpuMs, rss, peakRss, privateBytes] = out.split(/\s+/).map((x) => Number(x.replace(',', '.')));
    return { cpuMs, rss, peakRss, privateBytes };
  }
  const stat = readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ')[1].split(' ');
  const ticks = Number(stat[11]) + Number(stat[12]);
  const status = readFileSync(`/proc/${pid}/status`, 'utf8');
  const kb = (k: string) => Number(new RegExp(`${k}:\\s+(\\d+)`).exec(status)?.[1] ?? 0) * 1024;
  return { cpuMs: (ticks * 1000) / 100, rss: kb('VmRSS'), peakRss: kb('VmHWM'), privateBytes: kb('RssAnon') };
}

const mb = (b: number) => Math.round((b / 1024 / 1024) * 10) / 10;

/** Machine-wide CPU load snapshot in percent (Windows only), to show the browsers' share. */
function systemLoad(): number | null {
  if (process.platform !== 'win32') return null;
  const ps = '(Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average';
  return Number(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps]).toString().trim());
}

test.skip(!process.env.SFU_MEASURE, 'set SFU_MEASURE=1 to measure');

// One Chromium process cannot open more than about 16 fake microphones, so participants are
// spread over several browser processes.
const PER_BROWSER = 8;

for (const n of sizes) {
  test(`measure SFU with ${n} participants`, async ({ playwright }, testInfo) => {
    test.setTimeout(20 * 60_000);
    const room = `load${n}-${Date.now().toString(36)}`;
    const ps: Participant[] = [];
    const browsers: Browser[] = [];
    try {
      const idle = await sfuJson('/debug/stats');
      const pid: number = idle.pid;
      const base = sampleProcess(pid);

      for (let i = 0; i < n; i++) {
        if (i % PER_BROWSER === 0) browsers.push(await playwright.chromium.launch(testInfo.project.use.launchOptions));
        ps.push(await join(browsers[browsers.length - 1], { room, name: `p${i}`, debug: false, mic: i < mics }));
      }
      for (const p of ps) {
        await expect
          .poll(async () => (await remotes(p)).filter((r) => r.frames >= 20).length, { timeout: 180_000 })
          .toBe(n - 1);
      }
      await ps[0].page.waitForTimeout(5000); // settle (simulcast ramp-up, keyframes)

      const f0 = await Promise.all(ps.map(frameCounts));
      const st0 = await sfuJson('/debug/stats');
      const s0 = sampleProcess(pid);
      const t0 = Date.now();
      const mem: number[] = [];
      while (Date.now() - t0 < windowMs) {
        await ps[0].page.waitForTimeout(5000);
        mem.push(sampleProcess(pid).rss);
      }
      const s1 = sampleProcess(pid);
      const t1 = Date.now();
      const machineLoad = systemLoad();
      const st1 = await sfuJson('/debug/stats');
      const f1 = await Promise.all(ps.map(frameCounts));
      const secs = (t1 - t0) / 1000;

      // Every participant kept decoding every other participant during the window.
      let minFps = Infinity;
      for (let i = 0; i < n; i++) {
        for (const pub of Object.keys(f1[i])) minFps = Math.min(minFps, (f1[i][pub] - (f0[i][pub] ?? 0)) / secs);
      }
      const failures = (await Promise.all(ps.map(workerStats))).reduce(
        (s, w) => s + w.decryptFailed.audio + w.decryptFailed.video,
        0,
      );

      const result = {
        participants: n,
        microphones: Math.min(n, mics),
        browserProcesses: browsers.length,
        windowSeconds: Math.round(secs),
        machineCpuLoadPercent: machineLoad,
        sfuCpuPercentOfOneCore: Math.round(((s1.cpuMs - s0.cpuMs) / (t1 - t0)) * 1000) / 10,
        sfuRssMB: { idleBeforeRoom: mb(base.rss), endOfWindow: mb(s1.rss), max: mb(Math.max(...mem, s1.rss)) },
        sfuPeakRssMB: mb(s1.peakRss),
        sfuPrivateMB: mb(s1.privateBytes),
        framesInPerSec: Math.round((st1.framesIn - st0.framesIn) / secs),
        framesOutPerSec: Math.round((st1.framesOut - st0.framesOut) / secs),
        mbitInPerSec: Math.round(((st1.bytesIn - st0.bytesIn) * 8) / secs / 1e4) / 100,
        mbitOutPerSec: Math.round(((st1.bytesOut - st0.bytesOut) * 8) / secs / 1e4) / 100,
        udpPacketsInPerSec: Math.round((st1.udpIn - st0.udpIn) / secs),
        udpPacketsOutPerSec: Math.round((st1.udpOut - st0.udpOut) / secs),
        keyframeRequestsInWindow: st1.keyframeRequests - st0.keyframeRequests,
        minReceivedVideoFps: Math.round(minFps * 10) / 10,
        decryptFailures: failures,
      };
      console.log(JSON.stringify(result));
      const dir = path.join(import.meta.dirname, '..', 'test-results');
      mkdirSync(dir, { recursive: true });
      writeFileSync(path.join(dir, `measure-${n}.json`), JSON.stringify(result, null, 2));
      expect(failures).toBe(0);
      expect(minFps).toBeGreaterThan(5);
    } finally {
      await leaveAll(ps);
      for (const b of browsers) await b.close();
    }
  });
}
