<script setup lang="ts">
// Login, setup link and admin page of the optional organiser management
// (ORGANIZER_AUTH=app). Guests never come here: they only need their invitation link.
import { onMounted, ref } from 'vue';
import Icon from './components/Icon.vue';
import Dialog from './components/Dialog.vue';

type Role = 'admin' | 'organizer';
type Status = 'active' | 'invited' | 'expired' | 'disabled';
interface Organizer {
  id: string;
  name: string;
  status: Status;
  createdAt: number;
  lastLoginAt: number | null;
  setupExpiresAt: number | null;
}
interface Created {
  organizer: Organizer;
  setupToken: string;
}
const page = location.pathname.replace(/\/+$/, '');
const view: 'login' | 'admin' | 'setup' =
  page === '/verwaltung' ? 'admin' : page === '/einrichten' ? 'setup' : 'login';
const STATUS: Record<Status, string> = {
  active: 'Aktiv',
  invited: 'Eingeladen',
  expired: 'Link abgelaufen',
  disabled: 'Deaktiviert',
};
const ready = ref(false);
const enabled = ref(false);
const account = ref<{ name: string; role: Role } | null>(null);
let csrf = '';
const busy = ref(false);
const error = ref('');
const loginName = ref('');
const loginPassword = ref('');
let setupToken = '';
const setupName = ref('');
const setupExpires = ref(0);
const password = ref('');
const repeat = ref('');
const setupDone = ref(false);
const organizers = ref<Organizer[]>([]);
const newName = ref('');
const link = ref<{ name: string; url: string; expiresAt: number } | null>(null);
const copied = ref(false);
const confirm = ref<{ action: 'reset' | 'remove'; organizer: Organizer } | null>(null);
const date = (time: number) =>
  new Intl.DateTimeFormat('de', {
    day: '2-digit',
    month: '2-digit',
    year: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  }).format(time);
const message = (e: unknown) =>
  e instanceof Error ? e.message : 'Das hat nicht geklappt. Bitte erneut versuchen.';

async function api(url: string, method = 'GET', body?: object) {
  const response = await fetch(url, {
    method,
    cache: 'no-store',
    headers: {
      ...(body ? { 'Content-Type': 'application/json' } : {}),
      ...(method !== 'GET' && csrf ? { 'X-CSRF-Token': csrf } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  const result = await response.json().catch(() => ({}));
  if (response.status === 401 && view === 'admin' && url.startsWith('/api/admin/')) {
    // The session ran out: back to the login form.
    account.value = null;
    csrf = '';
  }
  if (!response.ok) throw new Error(result.error || 'Die Anfrage ist fehlgeschlagen.');
  return result;
}
async function loadOrganizers() {
  organizers.value = (await api('/api/admin/organizers')).organizers;
}
async function run(work: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  error.value = '';
  try {
    await work();
  } catch (e) {
    error.value = message(e);
  } finally {
    busy.value = false;
  }
}

onMounted(async () => {
  try {
    if (view === 'setup') {
      // The token travels in the URL fragment, never to a server log, and leaves the
      // address bar and browser history at once.
      setupToken = location.hash.slice(1);
      history.replaceState(null, '', '/einrichten');
    }
    enabled.value = (await api('/api/config')).organizerAuth === true;
    if (!enabled.value) return;
    const session = await api('/api/auth/session');
    account.value = session.account;
    csrf = session.csrf || '';
    if (view === 'setup') {
      if (!setupToken)
        throw new Error('Dieser Link ist unvollständig. Bitte den ganzen Einrichtungslink öffnen.');
      const info = await api('/api/auth/setup-info', 'POST', { token: setupToken });
      setupName.value = info.name;
      setupExpires.value = info.expiresAt;
    } else if (view === 'admin' && account.value?.role === 'admin') await loadOrganizers();
  } catch (e) {
    error.value = message(e);
  } finally {
    ready.value = true;
  }
});

const login = () =>
  run(async () => {
    const result = await api('/api/auth/login', 'POST', {
      name: loginName.value.trim(),
      password: loginPassword.value,
    });
    loginPassword.value = '';
    csrf = result.csrf;
    if (view === 'login') {
      location.assign(result.account.role === 'admin' ? '/verwaltung' : '/');
      return;
    }
    account.value = result.account;
    if (result.account.role === 'admin') await loadOrganizers();
  });
const logout = () =>
  run(async () => {
    await api('/api/auth/logout', 'POST');
    account.value = null;
    csrf = '';
    organizers.value = [];
    link.value = null;
  });
const setup = () =>
  run(async () => {
    if (password.value !== repeat.value) throw new Error('Die Passwörter stimmen nicht überein.');
    if ([...password.value].length < 10)
      throw new Error('Das Passwort muss mindestens 10 Zeichen lang sein.');
    const result = await api('/api/auth/setup', 'POST', {
      token: setupToken,
      password: password.value,
    });
    password.value = repeat.value = setupToken = '';
    account.value = result.account;
    csrf = result.csrf;
    setupDone.value = true;
  });
function showLink(result: Created) {
  link.value = {
    name: result.organizer.name,
    url: `${location.origin}/einrichten#${result.setupToken}`,
    expiresAt: result.organizer.setupExpiresAt || 0,
  };
  copied.value = false;
}
const create = () =>
  run(async () => {
    showLink(await api('/api/admin/organizers', 'POST', { name: newName.value.trim() }));
    newName.value = '';
    await loadOrganizers();
  });
const toggle = (organizer: Organizer) =>
  run(async () => {
    await api(
      `/api/admin/organizers/${organizer.id}/${organizer.status === 'disabled' ? 'enable' : 'disable'}`,
      'POST',
    );
    await loadOrganizers();
  });
const confirmed = () =>
  run(async () => {
    const pending = confirm.value;
    confirm.value = null;
    if (!pending) return;
    if (pending.action === 'reset')
      showLink(await api(`/api/admin/organizers/${pending.organizer.id}/reset`, 'POST'));
    else {
      await api(`/api/admin/organizers/${pending.organizer.id}`, 'DELETE');
      if (link.value?.name === pending.organizer.name) link.value = null;
    }
    await loadOrganizers();
  });
async function copy() {
  if (!link.value) return;
  try {
    await navigator.clipboard.writeText(link.value.url);
    copied.value = true;
  } catch {
    error.value = 'Kopieren war nicht möglich. Bitte den Link markieren und kopieren.';
  }
}
</script>

<template>
  <div class="app account-app">
    <header class="site-header">
      <a class="brand" href="/" aria-label="VidConfer Startseite">
        <span class="brand-icon"><Icon name="video" :size="25" /></span
        ><span>Vid<span class="brand-light">Confer</span></span>
      </a>
      <div v-if="account" class="header-right account-bar">
        <span class="account-chip"><Icon name="users" :size="15" />{{ account.name }}</span
        ><button class="button button-small button-quiet" :disabled="busy" @click="logout">
          Abmelden
        </button>
      </div>
    </header>

    <main class="account-page">
      <div v-if="!ready" class="center-page"><span class="spinner" /></div>

      <section v-else-if="!enabled" class="account-card">
        <h1>Nicht verfügbar</h1>
        <p>Die Veranstalterverwaltung ist auf diesem Server nicht eingeschaltet.</p>
        <p v-if="error" class="alert alert-error" role="alert">{{ error }}</p>
        <a class="button button-dark button-full" href="/">Zur Startseite</a>
      </section>

      <section v-else-if="view === 'setup'" class="account-card">
        <template v-if="setupDone">
          <span class="eyebrow"><span class="status-dot" /> FERTIG</span>
          <h1>Passwort gespeichert</h1>
          <p>
            Du bist als <strong>{{ account?.name }}</strong> angemeldet und kannst jetzt Konferenzen
            anlegen.
          </p>
          <a class="button button-primary button-full button-large" href="/"
            >Zur Startseite<Icon name="arrow" :size="18"
          /></a>
        </template>
        <template v-else-if="setupName">
          <span class="eyebrow">EINRICHTUNG</span>
          <h1>Passwort festlegen</h1>
          <p>
            Für das Veranstalterkonto <strong>{{ setupName }}</strong
            >. Der Link gilt bis {{ date(setupExpires) }} Uhr und nur einmal. Die Verwaltung erfährt
            dein Passwort nicht.
          </p>
          <form @submit.prevent="setup">
            <input type="text" autocomplete="username" :value="setupName" hidden readonly />
            <label for="setup-password">Neues Passwort</label
            ><input
              id="setup-password"
              v-model="password"
              type="password"
              autocomplete="new-password"
              minlength="10"
              maxlength="256"
              required
            /><label for="setup-repeat">Passwort wiederholen</label
            ><input
              id="setup-repeat"
              v-model="repeat"
              type="password"
              autocomplete="new-password"
              minlength="10"
              maxlength="256"
              required
            />
            <p class="form-hint">Mindestens 10 Zeichen.</p>
            <p v-if="error" class="alert alert-error" role="alert">{{ error }}</p>
            <button
              class="button button-primary button-full button-large"
              type="submit"
              :disabled="busy"
            >
              Passwort speichern
            </button>
          </form>
        </template>
        <template v-else>
          <h1>Link nicht nutzbar</h1>
          <p class="alert alert-error" role="alert">{{ error }}</p>
          <p>Bitte bei der Verwaltung einen neuen Einrichtungslink anfordern.</p>
        </template>
      </section>

      <section v-else-if="view === 'login' && account" class="account-card">
        <span class="eyebrow"><span class="status-dot" /> ANGEMELDET</span>
        <h1>Hallo {{ account.name }}</h1>
        <p>Du kannst Konferenzen anlegen.</p>
        <div class="account-links">
          <a class="button button-primary button-full" href="/">Zur Startseite</a
          ><a
            v-if="account.role === 'admin'"
            class="button button-quiet button-full"
            href="/verwaltung"
            >Verwaltung</a
          >
        </div>
      </section>

      <section v-else-if="!account" class="account-card">
        <span class="eyebrow">{{ view === 'admin' ? 'VERWALTUNG' : 'VERANSTALTER' }}</span>
        <h1>Anmelden</h1>
        <p v-if="view === 'admin'">Die Verwaltung ist nur mit einem Admin-Konto erreichbar.</p>
        <p v-else>
          Zum Anlegen von Konferenzen. Gäste brauchen keine Anmeldung, nur ihren Einladungslink.
        </p>
        <form @submit.prevent="login">
          <label for="login-name">Name</label
          ><input
            id="login-name"
            v-model="loginName"
            autocomplete="username"
            autocapitalize="none"
            spellcheck="false"
            maxlength="64"
            required
            autofocus
          /><label for="login-password">Passwort</label
          ><input
            id="login-password"
            v-model="loginPassword"
            type="password"
            autocomplete="current-password"
            maxlength="256"
            required
          />
          <p v-if="error" class="alert alert-error" role="alert">{{ error }}</p>
          <button
            class="button button-primary button-full button-large"
            type="submit"
            :disabled="busy"
          >
            Anmelden
          </button>
        </form>
      </section>

      <section v-else-if="account.role !== 'admin'" class="account-card">
        <h1>Kein Zugriff</h1>
        <p>
          Die Verwaltung ist nur mit einem Admin-Konto erreichbar. Admin-Konten legt der
          Serverbetreiber auf dem Server an.
        </p>
        <a class="button button-dark button-full" href="/">Zur Startseite</a>
      </section>

      <section v-else class="account-admin">
        <div class="page-intro">
          <span class="eyebrow">VERWALTUNG</span>
          <h1>Veranstalter</h1>
          <p>
            Veranstalter dürfen Konferenzen anlegen. Gäste brauchen kein Konto, nur ihren
            Einladungslink.
          </p>
        </div>
        <form class="account-create" @submit.prevent="create">
          <label for="organizer-name">Neuer Veranstalter</label>
          <div class="account-create-row">
            <input
              id="organizer-name"
              v-model="newName"
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              maxlength="64"
              placeholder="zum Beispiel anna.schmidt"
              required
            /><button class="button button-primary" type="submit" :disabled="busy">
              <Icon name="plus" :size="18" />Anlegen
            </button>
          </div>
          <p class="form-hint">
            Anmeldename: Buchstaben ohne Umlaute, Ziffern sowie . _ @ - (Groß- und Kleinschreibung
            egal). Das Passwort legt die Person über ihren Einrichtungslink selbst fest.
          </p>
        </form>
        <p v-if="error" class="alert alert-error" role="alert">{{ error }}</p>
        <div v-if="link" class="account-link" data-testid="setup-link">
          <h2>Einrichtungslink für {{ link.name }}</h2>
          <p>
            Nur jetzt sichtbar. Gültig bis {{ date(link.expiresAt) }} Uhr und nur einmal verwendbar.
            Bitte auf einem vertraulichen Weg weitergeben.
          </p>
          <div class="copy-field">
            <input
              aria-label="Einrichtungslink"
              readonly
              :value="link.url"
              @focus="($event.target as HTMLInputElement).select()"
            /><button class="icon-button" aria-label="Einrichtungslink kopieren" @click="copy">
              <Icon :name="copied ? 'check' : 'copy'" :size="17" />
            </button>
          </div>
          <button class="text-link" @click="link = null">Ausblenden</button>
        </div>
        <div v-if="organizers.length" class="account-table-wrap">
          <table class="account-table">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Status</th>
                <th scope="col">Angelegt</th>
                <th scope="col">Letzte Anmeldung</th>
                <th scope="col"><span class="sr-only">Aktionen</span></th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="o in organizers" :key="o.id" :data-testid="`organizer-${o.name}`">
                <td class="account-name">{{ o.name }}</td>
                <td>
                  <span class="account-status" :class="`is-${o.status}`">{{
                    STATUS[o.status]
                  }}</span>
                </td>
                <td>{{ date(o.createdAt) }}</td>
                <td>{{ o.lastLoginAt ? date(o.lastLoginAt) : '–' }}</td>
                <td>
                  <div class="account-actions">
                    <button
                      class="button button-small button-quiet"
                      :aria-label="`${o.name} ${o.status === 'disabled' ? 'aktivieren' : 'deaktivieren'}`"
                      :disabled="busy"
                      @click="toggle(o)"
                    >
                      {{ o.status === 'disabled' ? 'Aktivieren' : 'Deaktivieren' }}</button
                    ><button
                      class="button button-small button-quiet"
                      :aria-label="`Neuer Einrichtungslink für ${o.name}`"
                      :disabled="busy"
                      @click="confirm = { action: 'reset', organizer: o }"
                    >
                      Neuer Link</button
                    ><button
                      class="button button-small button-quiet"
                      :aria-label="`${o.name} entfernen`"
                      :disabled="busy"
                      @click="confirm = { action: 'remove', organizer: o }"
                    >
                      Entfernen
                    </button>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <p v-else class="account-empty">Noch keine Veranstalter angelegt.</p>
        <p class="form-hint">
          Admin-Konten verwaltet nur der Serverbetreiber auf dem Server über die Kommandozeile.
          Deaktivieren und Entfernen beenden keine bereits angelegten Konferenzen.
        </p>
      </section>
    </main>

    <Dialog
      v-if="confirm"
      :title="
        confirm.action === 'reset' ? 'Neuen Einrichtungslink erstellen?' : 'Veranstalter entfernen?'
      "
      @close="confirm = null"
      ><p class="dialog-description">
        <template v-if="confirm.action === 'reset'"
          >Das bisherige Passwort von {{ confirm.organizer.name }} gilt danach nicht mehr, alle
          Sitzungen enden. Mit dem neuen Link legt {{ confirm.organizer.name }} ein neues Passwort
          fest.</template
        ><template v-else
          >{{ confirm.organizer.name }} kann danach keine Konferenzen mehr anlegen. Bereits
          angelegte Konferenzen bleiben bestehen.</template
        >
      </p>
      <div class="dialog-actions">
        <button class="button button-quiet" @click="confirm = null">Abbrechen</button
        ><button
          class="button"
          :class="confirm.action === 'reset' ? 'button-primary' : 'button-leave'"
          @click="confirmed"
        >
          {{ confirm.action === 'reset' ? 'Neuen Link erstellen' : 'Entfernen' }}
        </button>
      </div></Dialog
    >

    <footer class="site-footer">
      <span>VidConfer <span class="footer-dot">·</span> Veranstalterverwaltung</span>
    </footer>
  </div>
</template>
