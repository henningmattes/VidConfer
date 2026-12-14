// The plain-text report of the connection test ("Ergebnis kopieren"). Pure. It contains
// what helps the organiser and nothing that identifies the participant: browser family and
// major version instead of the user agent, the operating system family, check results,
// candidate counts and ICE error codes. No IP addresses, no mDNS names, no device labels.
import {
  STATUS_LABEL,
  assessLoopback,
  assessMedia,
  assessServer,
  assessStun,
  assessSupport,
  assessTurn,
  verdict,
  type Assessment,
  type Results,
} from './assess.ts';

export interface BrowserInfo {
  family: string;
  version: string;
  os: string;
}

// Reads browser family, major version and OS family from the user agent string; the
// string itself is never kept. Order matters: Edge and Opera also claim to be Chrome,
// Chrome also claims to be Safari.
export function describeBrowser(userAgent: string): BrowserInfo {
  const ua = userAgent || '';
  const major = (re: RegExp) => re.exec(ua)?.[1] || '';
  let family = 'Unbekannt';
  let version = '';
  for (const [name, re] of [
    ['Edge', /\bEdg(?:e|A|iOS)?\/(\d+)/],
    ['Opera', /\bOPR\/(\d+)/],
    ['Samsung Internet', /\bSamsungBrowser\/(\d+)/],
    ['Firefox', /\b(?:Firefox|FxiOS)\/(\d+)/],
    // Also HeadlessChrome.
    ['Chrome', /(?:Chrome|CriOS)\/(\d+)/],
    ['Safari', /\bVersion\/(\d+)(?:\.\d+)*(?: Mobile\/\S+)? Safari\//],
  ] as const) {
    const v = major(re);
    if (v) {
      family = name;
      version = v;
      break;
    }
  }
  const os = /\bAndroid\b/.test(ua)
    ? 'Android'
    : /\b(iPhone|iPad|iPod)\b/.test(ua)
      ? 'iOS/iPadOS'
      : /\bCrOS\b/.test(ua)
        ? 'ChromeOS'
        : /\bWindows\b/.test(ua)
          ? 'Windows'
          : /\bMac OS X\b|\bMacintosh\b/.test(ua)
            ? 'macOS'
            : /\bLinux\b|\bX11\b/.test(ua)
              ? 'Linux'
              : 'Unbekannt';
  return { family, version, os };
}

// The version the server reports, only if it looks like one.
export const safeVersion = (value: unknown) =>
  typeof value === 'string' && /^[0-9A-Za-z.+-]{1,32}$/.test(value) ? value : 'unbekannt';

// "14.12.2026, 10:23 (UTC+01:00)": local time with its offset, so that the organiser can
// match the report with a failed call.
export function formatTime(date: Date) {
  const pad = (n: number) => String(n).padStart(2, '0');
  const offset = -date.getTimezoneOffset();
  const sign = offset >= 0 ? '+' : '-';
  const abs = Math.abs(offset);
  return (
    `${pad(date.getDate())}.${pad(date.getMonth() + 1)}.${date.getFullYear()}, ` +
    `${pad(date.getHours())}:${pad(date.getMinutes())} ` +
    `(UTC${sign}${pad(Math.floor(abs / 60))}:${pad(abs % 60)})`
  );
}

export interface ReportInput {
  time: Date;
  userAgent: string;
  results: Results;
}

export type CheckId = 'support' | 'server' | 'media' | 'stun' | 'turn' | 'loopback';
export function checkList(
  results: Results,
): { id: CheckId; title: string; assessment: Assessment }[] {
  return [
    { id: 'support', title: 'Browser', assessment: assessSupport(results.support) },
    { id: 'server', title: 'Server', assessment: assessServer(results.server) },
    { id: 'media', title: 'Kamera und Mikrofon', assessment: assessMedia(results.media) },
    {
      id: 'stun',
      title: 'STUN (öffentliche Adresse)',
      assessment: assessStun(results.stun, results.server),
    },
    { id: 'turn', title: 'Relay (TURN)', assessment: assessTurn(results.turn, results.server) },
    { id: 'loopback', title: 'WebRTC im Browser', assessment: assessLoopback(results.loopback) },
  ];
}

export function buildReport({ time, userAgent, results }: ReportInput): string {
  const browser = describeBrowser(userAgent);
  const server = results.server && results.server !== 'running' ? results.server : undefined;
  const summary = verdict(results);
  const lines = [
    'VidConfer-Verbindungstest',
    `Zeitpunkt: ${formatTime(time)}`,
    `Browser: ${browser.family}${browser.version ? ` ${browser.version}` : ''}`,
    `Betriebssystem: ${browser.os}`,
    `VidConfer: ${server?.reachable ? safeVersion(server.version) : 'unbekannt'}`,
    `Ergebnis: ${summary.title}`,
  ];
  for (const { title, assessment } of checkList(results)) {
    lines.push('', `## ${title}: ${STATUS_LABEL[assessment.status]}`);
    for (const detail of assessment.details) lines.push(`- ${detail}`);
  }
  return lines.join('\n') + '\n';
}
