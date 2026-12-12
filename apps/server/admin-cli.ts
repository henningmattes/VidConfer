// Admin accounts for the optional organiser management (ORGANIZER_AUTH=app). They are
// created only here, on the server itself; the web interface cannot create admins.
//
//   node dist/server/apps/server/admin-cli.js admin setzen <Name>
//   node dist/server/apps/server/admin-cli.js admin liste
//   node dist/server/apps/server/admin-cli.js admin entfernen <Name>
//
// Uses DATA_DIR like the server (default ./data) and must run as the account that owns
// it, for example `sudo vidconfer-verwaltung …` in the nginx/systemd variant.
import { resolve } from 'node:path';
import { existsSync, statSync } from 'node:fs';
import { loadEnvFile } from 'node:process';
import { createInterface, type Interface } from 'node:readline';
import {
  AccountStore,
  NameTakenError,
  PASSWORD_MIN,
  hashAccountPassword,
  isAcceptablePassword,
  isAccountName,
} from './accounts.ts';
import { organizerAuthMode } from './mode.ts';

const USAGE =
  'Aufruf: node dist/server/apps/server/admin-cli.js admin setzen <Name> | admin liste | admin entfernen <Name>';

class CliError extends Error {}
function fail(message: string): never {
  throw new CliError(message);
}

// Interactive: hidden input in raw mode, nothing is echoed. Piped input (automation and
// tests) is read line by line; it never appears in the shell history either.
let reader: Interface | undefined;
let lines: AsyncIterator<string> | undefined;
async function readPassword(prompt: string): Promise<string> {
  const input = process.stdin;
  if (!input.isTTY) {
    process.stdout.write(prompt);
    reader ??= createInterface({ input, terminal: false });
    lines ??= reader[Symbol.asyncIterator]();
    const next = await lines.next();
    process.stdout.write('\n');
    return next.done ? '' : next.value;
  }
  process.stdout.write(prompt);
  input.setRawMode(true);
  input.setEncoding('utf8');
  input.resume();
  return new Promise((done, reject) => {
    let value = '';
    const finish = (error?: Error) => {
      input.off('data', receive);
      input.setRawMode(false);
      input.pause();
      process.stdout.write('\n');
      if (error) reject(error);
      else done(value);
    };
    const receive = (chunk: string) => {
      for (const character of chunk) {
        if (character === '\r' || character === '\n') return finish();
        if (character === '\u0003' || character === '\u0004')
          return finish(new Error('Abgebrochen.'));
        if (character === '\u007f' || character === '\b') value = [...value].slice(0, -1).join('');
        else if (character >= ' ') value += character;
      }
    };
    input.on('data', receive);
  });
}

async function main(args: string[]) {
  if (existsSync('.env')) loadEnvFile('.env');
  // New files only for the owner, like the service with UMask=0077.
  process.umask(0o077);
  const [area, command, name, ...rest] = args;
  if (area !== 'admin' || rest.length) fail(USAGE);
  const dataDir = resolve(process.env.DATA_DIR || 'data');
  // Files created by another account, such as root, would lock the service out of them.
  if (
    typeof process.getuid === 'function' &&
    existsSync(dataDir) &&
    statSync(dataDir).uid !== process.getuid()
  )
    fail(
      `${dataDir} gehört einem anderen Benutzer. Bitte als dieser Benutzer ausführen, im nginx/systemd-Betrieb mit: sudo vidconfer-verwaltung admin …`,
    );
  const mode = organizerAuthMode(process.env.ORGANIZER_AUTH);
  const origin = (process.env.ALLOWED_ORIGIN || '').split(',')[0].trim();
  const open = () => new AccountStore(resolve(dataDir, 'accounts.sqlite'));
  if (command === 'liste' && name === undefined) {
    const store = open();
    try {
      const admins = store.list('admin');
      process.stdout.write(
        admins.length ? `${admins.map((a) => a.name).join('\n')}\n` : 'Keine Admin-Konten.\n',
      );
    } finally {
      store.close();
    }
  } else if (command === 'entfernen' && name !== undefined) {
    if (!isAccountName(name)) fail(`Ungültiger Name: ${name}`);
    const store = open();
    try {
      if (!store.removeAdmin(name)) fail(`Kein Admin-Konto „${name}“.`);
      process.stdout.write(`Admin-Konto „${name}“ entfernt; seine Sitzungen sind beendet.\n`);
    } finally {
      store.close();
    }
  } else if (command === 'setzen' && name !== undefined) {
    if (!isAccountName(name))
      fail(
        `Ungültiger Name: ${name} (bis zu 64 Zeichen: Buchstaben ohne Umlaute, Ziffern, . _ @ -)`,
      );
    process.stdout.write(
      `VidConfer-Admin „${name}“ (verwaltet Veranstalter unter /verwaltung; das Linux-Passwort bleibt unverändert).\n`,
    );
    const first = await readPassword(`Neues Passwort für ${name}: `);
    const second = await readPassword('Passwort wiederholen: ');
    reader?.close();
    if (first !== second || !isAcceptablePassword(first))
      fail(
        `Die Passwörter stimmen nicht überein oder sind kürzer als ${PASSWORD_MIN} beziehungsweise länger als 256 Zeichen.`,
      );
    const hash = await hashAccountPassword(first);
    const store = open();
    try {
      const result = store.setAdmin(name, hash);
      process.stdout.write(
        result === 'created'
          ? `Admin-Konto „${name}“ angelegt.\n`
          : `Passwort von „${name}“ geändert; bestehende Sitzungen sind beendet.\n`,
      );
    } catch (error) {
      if (error instanceof NameTakenError)
        fail(`„${name}“ ist bereits ein Veranstalterkonto. Bitte einen anderen Namen wählen.`);
      throw error;
    } finally {
      store.close();
    }
    process.stdout.write(
      mode === 'app'
        ? `Anmelden unter ${origin || 'https://<Domain>'}/verwaltung\n`
        : 'Hinweis: ORGANIZER_AUTH=app ist nicht gesetzt. Die Verwaltung wirkt erst, wenn der Dienst in diesem Modus läuft.\n',
    );
  } else fail(USAGE);
}

main(process.argv.slice(2)).catch((error: unknown) => {
  reader?.close();
  process.stderr.write(
    `${error instanceof CliError || error instanceof Error ? error.message : 'Unbekannter Fehler.'}\n`,
  );
  process.exitCode = 1;
});
