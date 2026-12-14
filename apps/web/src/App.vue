<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { Conference } from './conference.ts';
import Icon from './components/Icon.vue';
import VideoTile from './components/VideoTile.vue';
import MediaModeChoice from './components/MediaModeChoice.vue';
import ServerModeStatus from './components/ServerModeStatus.vue';
import AudioSink from './components/AudioSink.vue';
import Dialog from './components/Dialog.vue';
import Whiteboard from './components/Whiteboard.vue';
import MuteMenu from './components/MuteMenu.vue';
import ConnectionDiagnosis from './components/ConnectionDiagnosis.vue';
import type { ChatMode } from '../../../packages/protocol/index.ts';
import { MAX_CHAT_TEXT } from '../../../packages/protocol/chat.ts';

const conference = new Conference();
const state = conference.state;
const modal = ref<
  | ''
  | 'create'
  | 'settings'
  | 'invite'
  | 'about'
  | 'end'
  | 'remove'
  | 'network'
  | 'clear-board'
  | 'deny-renew'
  | 'diagnosis'
>('');
// The participant the diagnosis dialog shows; empty for this device's own diagnosis.
const diagnosisPeer = ref('');
function openDiagnosis(id = '') {
  diagnosisPeer.value = id;
  modal.value = 'diagnosis';
}
const title = ref('Unsere Konferenz');
const roomPassword = ref('');
const duration = ref(120);
const waitingRoom = ref(false);
const joinLink = ref('');
const participantsOpen = ref(false);
const chatOpen = ref(false);
const chatDraft = ref('');
const chatSeen = ref(0);
const chatList = ref<HTMLElement>();
const chatInput = ref<HTMLTextAreaElement>();
const chatButton = ref<HTMLButtonElement>();
const chatModes: { value: ChatMode; label: string }[] = [
  { value: 'all', label: 'Alle' },
  { value: 'host', label: 'Nur Gastgeber' },
  { value: 'off', label: 'Aus' },
];
const chatUnread = computed(() =>
  chatOpen.value ? 0 : Math.max(0, state.chatIncoming - chatSeen.value),
);
const canChat = computed(
  () =>
    state.authenticated && (state.chatMode === 'all' || (state.chatMode === 'host' && state.host)),
);
const chatHint = computed(() =>
  !state.authenticated
    ? 'Der Chat ist verfügbar, sobald du zugelassen bist.'
    : state.chatMode === 'off'
      ? 'Der Gastgeber hat den Chat ausgeschaltet.'
      : state.chatMode === 'host' && !state.host
        ? 'Nur der Gastgeber kann gerade schreiben.'
        : '',
);
const unverifiedText =
  'Für diesen Raum liegt kein vom Gastgeber signierter Zustand vor, etwa weil er vor dem letzten Update angelegt wurde oder der Vermittlungsdienst ihn zurückhält. Warteraum, Chat und Whiteboard stehen deshalb auf der Voreinstellung (Warteraum aus, Chat und Whiteboard für alle). Bitte prüfen und bei Bedarf neu einstellen.';
// The whiteboard opens and closes on this device only; its content is shared.
const whiteboardOpen = ref(false);
const whiteboardSeen = ref(0);
const whiteboardButton = ref<HTMLButtonElement>();
const whiteboardUnseen = computed(
  () => !whiteboardOpen.value && state.whiteboardActivity > whiteboardSeen.value,
);
const whiteboardOff = computed(() => state.whiteboardMode === 'off' && !state.host);
const whiteboardLabel = computed(() =>
  whiteboardOff.value
    ? 'Whiteboard, vom Gastgeber ausgeschaltet'
    : whiteboardUnseen.value
      ? 'Whiteboard, neue Zeichnungen'
      : undefined,
);
watch(
  () => state.whiteboardActivity,
  (value) => {
    if (whiteboardOpen.value || value < whiteboardSeen.value) whiteboardSeen.value = value;
  },
);
// Switched off by the host: the board closes; focus moves only if it was inside the board.
watch(whiteboardOff, (off) => {
  if (off && whiteboardOpen.value)
    void closeWhiteboard(!!document.activeElement?.closest('#whiteboard'));
});
watch(
  () => state.stage,
  (stage) => {
    if (stage !== 'call') whiteboardOpen.value = false;
  },
);
function toggleWhiteboard() {
  if (whiteboardOpen.value) return closeWhiteboard();
  if (whiteboardOff.value) {
    conference.notify('Der Gastgeber hat das Whiteboard ausgeschaltet.');
    return;
  }
  whiteboardOpen.value = true;
  whiteboardSeen.value = state.whiteboardActivity;
}
async function closeWhiteboard(returnFocus = true) {
  whiteboardOpen.value = false;
  await nextTick();
  if (returnFocus) whiteboardButton.value?.focus();
}
async function clearBoard() {
  modal.value = '';
  await conference.clearWhiteboard();
}
const clock = (time: number) =>
  new Intl.DateTimeFormat('de', { hour: '2-digit', minute: '2-digit' }).format(time);
watch(
  () => state.chatIncoming,
  (value) => {
    if (chatOpen.value || value < chatSeen.value) chatSeen.value = value;
  },
);
// Keyed on the newest message: the length stays constant once the history limit is reached.
watch(
  () => state.chat.at(-1)?.key,
  async () => {
    const list = chatList.value;
    const atEnd = !list || list.scrollHeight - list.scrollTop - list.clientHeight < 80;
    await nextTick();
    if (list && (atEnd || state.chat.at(-1)?.self)) list.scrollTop = list.scrollHeight;
  },
);
async function toggleChat() {
  if (chatOpen.value) return closeChat();
  chatOpen.value = true;
  chatSeen.value = state.chatIncoming;
  await nextTick();
  if (chatList.value) chatList.value.scrollTop = chatList.value.scrollHeight;
  (canChat.value ? chatInput.value : chatList.value)?.focus();
}
async function closeChat() {
  chatOpen.value = false;
  await nextTick();
  chatButton.value?.focus();
}
function sendChat() {
  if (conference.sendChat(chatDraft.value)) chatDraft.value = '';
}
function chatKey(event: KeyboardEvent) {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    sendChat();
  }
}
const audioBlocked = ref(false);
const focusPeer = ref('');
const removeTarget = ref('');
const denyTarget = ref('');
const denyName = computed(
  () => state.waiting.find((guest) => guest.id === denyTarget.value)?.name || 'Der Gast',
);
// Renewing the link also turns away everyone else who is not admitted yet.
const renewAffected = computed(() => {
  const others = state.waiting.filter((guest) => guest.id !== denyTarget.value).length;
  if (!others) return 'Alle anderen';
  return `Alle anderen – auch ${others === 1 ? 'die weitere Person' : `die ${others} weiteren Personen`} im Warteraum –`;
});
const now = ref(Date.now());
const gallery = ref<HTMLElement>();
const gallerySize = ref({ width: 960, height: 600 });
const deferredInstall = ref<Event & { prompt: () => Promise<void> }>();
const updateReady = ref<ServiceWorkerRegistration>();
let observer: ResizeObserver | undefined;
let timer: ReturnType<typeof setInterval>;
const cameraStream = computed(
  () => state.localStreams.find((s) => s.info.kind === 'camera')?.stream,
);
const localScreens = computed(() => state.localStreams.filter((s) => s.info.kind === 'screen'));
const screens = computed(() => [
  ...localScreens.value.map((s) => ({
    id: s.stream.id,
    stream: s.stream,
    name: `${s.info.label} · Du`,
    self: true,
  })),
  ...state.peers.flatMap((p) =>
    p.streams
      .filter((s) => s.info.kind === 'screen')
      .map((s) => ({
        id: s.stream.id,
        stream: s.stream,
        name: `${s.info.label} · ${p.name}`,
        self: false,
      })),
  ),
]);
const audioStreams = computed(() =>
  state.peers.flatMap((p) =>
    p.streams.filter((s) => s.info.kind === 'audio').map((s) => ({ ...s, peer: p.id })),
  ),
);
const anyMicrophoneOn = computed(() => state.peers.some((p) => p.microphoneOn));
const focused = computed(() =>
  focusPeer.value === 'self'
    ? {
        stream: cameraStream.value,
        name: state.name,
        self: true,
        cameraOn: state.cameraOn,
        microphoneOn: state.microphoneOn,
      }
    : state.peers.find((p) => p.id === focusPeer.value)
      ? (() => {
          const p = state.peers.find((p) => p.id === focusPeer.value)!;
          return {
            stream: p.streams.find((s) => s.info.kind === 'camera')?.stream,
            name: p.name,
            self: false,
            cameraOn: p.cameraOn,
            microphoneOn: p.microphoneOn,
          };
        })()
      : undefined,
);
const stageOpen = computed(() => !!(screens.value.length || focused.value || whiteboardOpen.value));
const stageLabel = computed(() =>
  [
    whiteboardOpen.value ? 'Whiteboard' : '',
    screens.value.length
      ? `${screens.value.length} ${screens.value.length === 1 ? 'Freigabe' : 'Freigaben'}`
      : focused.value
        ? 'Großansicht'
        : '',
  ]
    .filter(Boolean)
    .join(' · '),
);
const count = computed(() => state.peers.length + 1);
const connected = computed(() => state.peers.filter((p) => p.status === 'connected').length);
const relayed = computed(() => state.peers.filter((p) => p.route === 'relay').length);
const PEER_STATUS: Record<string, string> = {
  authenticating: 'Wird geprüft …',
  connecting: 'Verbindet …',
  disconnected: 'Unterbrochen',
  failed: 'Fehlgeschlagen',
};
const peerRoute = (p: (typeof state.peers)[number]) =>
  p.status !== 'connected'
    ? PEER_STATUS[p.status] || p.status
    : p.route === 'sfu'
      ? 'Über Server (Ende-zu-Ende-verschlüsselt)'
      : p.route === 'relay'
        ? 'Über Relay (verschlüsselt)'
        : p.route === 'direct'
          ? 'Direkt'
          : 'Verbunden';
const resolutionHint = computed(() => {
  const { choice, width, height, frameRate } = state.resolution;
  const now = `${width} × ${height}, höchstens ${frameRate} Bilder/s`;
  if (choice === 'auto')
    return `Auto wählt nach Teilnehmerzahl, Verbindung und Rechenzeit, gerade ${now}.`;
  if (count.value > 8)
    return `Mehr als 8 Teilnehmer: gesendet wird höchstens ${now}. Jede Verbindung braucht eigene Bandbreite; sie kann knapp werden.`;
  return `Gilt auch bei ausgeschaltetem Mikrofon: ${now}. Jede Verbindung braucht eigene Bandbreite.`;
});
const sendResolution = computed(() => {
  const { choice, width, height } = state.resolution;
  const target = `Ziel ${width} × ${height} (${choice === 'auto' ? 'Auto' : choice})`;
  const { sendWidth, sendHeight } = state.network;
  return sendWidth ? `${sendWidth} × ${sendHeight}, ${target}` : target;
});
const gridStyle = computed(() => {
  let columns = 1;
  let best = 0;
  for (let c = 1; c <= Math.min(10, count.value); c++) {
    const rows = Math.ceil(count.value / c);
    const w = (gallerySize.value.width - (c - 1) * 10) / c;
    const h = (gallerySize.value.height - (rows - 1) * 10) / rows;
    const area = Math.min(w, (h * 16) / 9) ** 2;
    if (area > best) {
      best = area;
      columns = c;
    }
  }
  return {
    gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
    gridTemplateRows: `repeat(${Math.ceil(count.value / columns)}, minmax(0, 1fr))`,
  };
});
const elapsed = computed(() => {
  const seconds = Math.max(0, Math.floor((now.value - state.startedAt) / 1000));
  return `${Math.floor(seconds / 3600) ? `${Math.floor(seconds / 3600)}:` : ''}${String(Math.floor(seconds / 60) % 60).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`;
});
const expiry = computed(() =>
  state.room
    ? new Intl.DateTimeFormat('de', {
        hour: '2-digit',
        minute: '2-digit',
        day: '2-digit',
        month: '2-digit',
      }).format(state.room.expiresAt)
    : '',
);
const colors = [
  { value: '#d9e4d9', name: 'Salbei' },
  { value: '#e6d9c5', name: 'Sand' },
  { value: '#b9cfdf', name: 'Himmel' },
  { value: '#263e47', name: 'Nacht' },
  { value: '#d9cbdc', name: 'Lavendel' },
];
const videoDevices = computed(() => state.devices.filter((d) => d.kind === 'videoinput'));
const audioDevices = computed(() => state.devices.filter((d) => d.kind === 'audioinput'));
function focus(id: string) {
  focusPeer.value = focusPeer.value === id ? '' : id;
}
// Only with ORGANIZER_AUTH=app: room creation needs a signed-in organiser. Otherwise the
// app does not ask and the reverse proxy decides, as before.
const organizerAuth = ref(false);
const organizer = ref<{ name: string; role: 'admin' | 'organizer'; csrf: string } | null>(null);
let organizerChecked = false;
async function loadOrganizer(force = false) {
  if (organizerChecked && !force) return;
  organizerChecked = true;
  try {
    if (!force)
      organizerAuth.value = (await (await fetch('/api/config')).json()).organizerAuth === true;
    if (!organizerAuth.value) return;
    const session = await (await fetch('/api/auth/session', { cache: 'no-store' })).json();
    organizer.value = session.account ? { ...session.account, csrf: session.csrf } : null;
  } catch {
    /* Without an answer the server decides when the room is created. */
  }
}
function startConference() {
  if (organizerAuth.value && !organizer.value) location.assign('/anmelden');
  else modal.value = 'create';
}
async function logout() {
  try {
    await fetch('/api/auth/logout', {
      method: 'POST',
      headers: organizer.value ? { 'X-CSRF-Token': organizer.value.csrf } : {},
    });
  } finally {
    organizer.value = null;
  }
}
async function create() {
  await conference.create(
    title.value,
    roomPassword.value,
    duration.value,
    waitingRoom.value,
    organizer.value?.csrf,
  );
  if (state.stage === 'preview') modal.value = '';
  // For example a session that ended meanwhile: show the current login state.
  else if (organizerAuth.value) await loadOrganizer(true);
}
function selectBackground(event: Event) {
  const file = (event.target as HTMLInputElement).files?.[0];
  if (file) void conference.background(state.background, file);
}
async function enableAudio() {
  audioBlocked.value = false;
  for (const audio of document.querySelectorAll('audio'))
    try {
      await audio.play();
    } catch {
      audioBlocked.value = true;
    }
}
function keyboard(event: KeyboardEvent) {
  if (['INPUT', 'TEXTAREA', 'SELECT'].includes((event.target as HTMLElement)?.tagName)) return;
  if (event.altKey && event.code === 'KeyM') {
    event.preventDefault();
    void conference.microphone();
  }
  if (event.altKey && event.code === 'KeyV') {
    event.preventDefault();
    void conference.camera();
  }
}
function installPrompt(event: Event) {
  event.preventDefault();
  deferredInstall.value = event as typeof deferredInstall.value;
}
async function install() {
  if (deferredInstall.value) {
    await deferredInstall.value.prompt();
    deferredInstall.value = undefined;
  } else
    conference.notify(
      'Auf iPhone und iPad: im Teilen-Menü „Zum Home-Bildschirm hinzufügen“ wählen. Am Computer findest du „Installieren“ im Browsermenü.',
    );
}
async function endRoom() {
  modal.value = '';
  await conference.admin('end');
}
async function removePeer() {
  modal.value = '';
  await conference.admin('remove', removeTarget.value);
}
async function denyAndRenew() {
  modal.value = '';
  await conference.denyAndRenewInvite(denyTarget.value);
}
function beforeUnload(event: BeforeUnloadEvent) {
  if (state.stage === 'call') {
    event.preventDefault();
    event.returnValue = '';
  }
}
watch(
  () => state.stage,
  (stage) => {
    if (stage === 'home') void loadOrganizer();
  },
);
onMounted(async () => {
  // Guests opening an invitation never need this check.
  if (!location.pathname.startsWith('/room/')) void loadOrganizer();
  await conference.init();
  timer = setInterval(() => {
    now.value = Date.now();
    if (gallery.value)
      gallerySize.value = { width: gallery.value.clientWidth, height: gallery.value.clientHeight };
  }, 1000);
  observer = new ResizeObserver(() => {
    if (gallery.value)
      gallerySize.value = { width: gallery.value.clientWidth, height: gallery.value.clientHeight };
  });
  await nextTick();
  if (gallery.value) observer.observe(gallery.value);
  window.addEventListener('keydown', keyboard);
  window.addEventListener('beforeinstallprompt', installPrompt);
  window.addEventListener('beforeunload', beforeUnload);
  if ('serviceWorker' in navigator && import.meta.env.PROD) {
    try {
      const registration = await navigator.serviceWorker.register('/sw.js');
      if (registration.waiting) updateReady.value = registration;
      registration.addEventListener('updatefound', () => {
        const worker = registration.installing;
        worker?.addEventListener('statechange', () => {
          if (worker.state === 'installed' && navigator.serviceWorker.controller)
            updateReady.value = registration;
        });
      });
    } catch {
      /* Browser participation does not require installation. */
    }
  }
});
onBeforeUnmount(() => {
  conference.dispose();
  clearInterval(timer);
  observer?.disconnect();
  window.removeEventListener('keydown', keyboard);
  window.removeEventListener('beforeinstallprompt', installPrompt);
  window.removeEventListener('beforeunload', beforeUnload);
});
</script>

<template>
  <div class="app" :class="{ 'in-call': state.stage === 'call' }">
    <template v-if="state.stage !== 'call'">
      <header class="site-header">
        <button class="brand" aria-label="VidConfer Startseite" @click="conference.home()">
          <span class="brand-icon"><Icon name="video" :size="25" /></span
          ><span>Vid<span class="brand-light">Confer</span></span>
        </button>
        <div class="header-right" :class="{ 'with-account': organizerAuth }">
          <span class="private-note"><span class="status-dot" /> Privat. Direkt. Ohne Konto.</span
          ><template v-if="organizerAuth && organizer"
            ><span class="account-chip"><Icon name="users" :size="15" />{{ organizer.name }}</span
            ><a
              v-if="organizer.role === 'admin'"
              class="button button-small button-quiet"
              href="/verwaltung"
              aria-label="Verwaltung"
              ><Icon name="settings" :size="16" /><span class="install-label">Verwaltung</span></a
            ><button class="button button-small button-quiet" @click="logout">
              Abmelden
            </button></template
          ><a v-else-if="organizerAuth" class="button button-small button-quiet" href="/anmelden"
            >Anmelden</a
          ><button
            class="button button-small button-quiet"
            aria-label="Als App nutzen"
            @click="install"
          >
            <Icon name="download" :size="16" /><span class="install-label">Als App nutzen</span>
          </button>
        </div>
      </header>
    </template>

    <main v-if="state.stage === 'home'" class="home">
      <section class="hero-copy">
        <span class="eyebrow"><span class="status-dot" /> DEIN RAUM FÜR GUTE GESPRÄCHE</span>
        <h1>Einfach<br />zusammen<span class="hero-accent">kommen.</span></h1>
        <p class="hero-description">
          Menschen verbinden. Ideen teilen. Ganz ohne Konto.<br />Deine Videokonferenz beginnt mit
          einem Link.
        </p>
        <div class="hero-actions">
          <button class="button button-primary button-large" @click="startConference">
            <Icon name="plus" />Konferenz starten<Icon name="arrow" /></button
          ><a class="text-link" href="#teilnehmen"
            >Ich habe eine Einladung<Icon name="chevron" :size="16"
          /></a>
        </div>
        <div class="hero-trust">
          <span><Icon name="shield" :size="17" /> Direkt verschlüsselt</span
          ><span><Icon name="eye" :size="17" /> Hintergrund bleibt lokal</span>
        </div>
      </section>
      <section class="home-visual" aria-label="Illustration einer Videokonferenz">
        <div class="visual-top">
          <span class="tiny-logo"><Icon name="video" :size="18" /> VidConfer</span
          ><span class="visual-label">Dein gemeinsamer Raum</span
          ><span class="visual-dots">•••</span>
        </div>
        <div class="illustration-grid">
          <div class="illustration-person person-one">
            <div class="drawn-head" />
            <div class="drawn-body" />
            <span>Platz für dich</span><Icon name="mic" :size="14" />
          </div>
          <div class="illustration-person person-two">
            <div class="drawn-head" />
            <div class="drawn-body" />
            <span>Für gute Ideen</span><Icon name="mic-off" :size="14" />
          </div>
          <div class="illustration-person person-three">
            <div class="drawn-head" />
            <div class="drawn-body" />
            <span>Für neue Perspektiven</span><Icon name="mic-off" :size="14" />
          </div>
          <div class="illustration-invite">
            <span class="invite-circle"><Icon name="plus" :size="30" /></span
            ><strong>Und alle, die dazugehören.</strong><small>Ein Link genügt.</small>
          </div>
        </div>
        <div class="visual-controls">
          <span><Icon name="mic" :size="17" /></span><span><Icon name="video" :size="17" /></span
          ><span><Icon name="screen" :size="17" /></span
          ><span class="fake-leave"><Icon name="leave" :size="18" /></span>
        </div>
        <div class="floating-note">
          <span class="floating-note-icon"><Icon name="lock" :size="20" /></span>
          <div>
            <strong>Dein Gespräch gehört euch.</strong
            ><span>Ohne Werbetracking. Ohne Cloud-Verarbeitung.</span>
          </div>
        </div>
      </section>
      <section id="teilnehmen" class="join-card">
        <div class="join-card-icon"><Icon name="link" :size="26" /></div>
        <div class="join-card-copy">
          <h2>Schon eingeladen?</h2>
          <p>Füge deinen Einladungslink ein und komm dazu.</p>
          <a class="text-link text-link-small" href="/test"
            ><Icon name="signal" :size="14" />Verbindung testen</a
          >
        </div>
        <form class="join-link-form" @submit.prevent="conference.openLink(joinLink)">
          <label class="sr-only" for="join-link">Einladungslink</label
          ><input
            id="join-link"
            v-model="joinLink"
            type="url"
            required
            placeholder="Einladungslink einfügen"
            autocomplete="off"
          /><button class="button button-dark" type="submit">
            Teilnehmen<Icon name="arrow" :size="18" />
          </button>
        </form>
      </section>
      <p v-if="state.error" class="alert alert-error home-error" role="alert">{{ state.error }}</p>
      <section class="home-benefits">
        <div>
          <span class="benefit-number">01</span>
          <h3>Einladen, fertig.</h3>
          <p>Raum starten, Link teilen, zusammenkommen. Kein Konto und kein Umweg.</p>
        </div>
        <div>
          <span class="benefit-number">02</span>
          <h3>Bei dir verarbeitet.</h3>
          <p>
            Dein gewählter Hintergrund wird auf deinem Gerät eingesetzt, bevor das Bild gesendet
            wird.
          </p>
        </div>
        <div>
          <span class="benefit-number">03</span>
          <h3>Raum für Zusammenarbeit.</h3>
          <p>Kameras, Bildschirm und mehrere ausgewählte Fenster – gemeinsam im Blick.</p>
        </div>
      </section>
    </main>

    <main v-else-if="state.stage === 'loading'" class="center-page">
      <span class="spinner" />
      <h1>Dein Raum wird geöffnet …</h1>
    </main>

    <main v-else-if="state.stage === 'preview'" class="preview-page">
      <div class="page-intro">
        <span class="eyebrow">GLEICH GEHT’S LOS</span>
        <h1>{{ state.room?.title || 'Einladung prüfen' }}</h1>
        <p>Ein kurzer Blick auf Kamera und Mikrofon. Dann bist du dabei.</p>
      </div>
      <div v-if="state.room" class="preview-layout">
        <section class="preview-camera">
          <VideoTile
            :stream="cameraStream"
            :name="state.name || 'Deine Vorschau'"
            self
            :camera-on="state.cameraOn && state.camera.state === 'ready'"
            :microphone-on="state.microphoneOn"
            @expand="() => {}"
          />
          <div v-if="!state.cameraOn" class="preview-camera-action">
            <button class="button button-light" @click="conference.camera(true)">
              <Icon name="video" :size="18" />Kameravorschau einschalten
            </button>
          </div>
          <div class="preview-controls">
            <button
              class="round-control"
              :class="{ off: !state.microphoneOn }"
              :aria-label="state.microphoneOn ? 'Mikrofon ausschalten' : 'Mikrofon einschalten'"
              @click="conference.microphone()"
            >
              <Icon :name="state.microphoneOn ? 'mic' : 'mic-off'" /></button
            ><button
              class="round-control"
              :class="{ off: !state.cameraOn }"
              :aria-label="state.cameraOn ? 'Kamera ausschalten' : 'Kamera einschalten'"
              @click="conference.camera()"
            >
              <Icon :name="state.cameraOn ? 'video' : 'video-off'" /></button
            ><button
              class="round-control"
              aria-label="Geräte und Hintergrund"
              @click="modal = 'settings'"
            >
              <Icon name="settings" />
            </button>
          </div>
          <p class="camera-notice" :class="{ 'is-error': state.camera.state === 'error' }">
            <Icon
              :name="
                state.camera.state === 'loading'
                  ? 'clock'
                  : state.background === 'none'
                    ? 'eye'
                    : 'shield'
              "
              :size="16"
            />{{ state.camera.message }}
          </p>
        </section>
        <section class="preview-form">
          <span class="room-type"
            ><Icon :name="state.host ? 'video' : 'link'" :size="17" />{{
              state.host ? 'Deine Konferenz ist bereit' : 'Du bist eingeladen'
            }}</span
          >
          <h2>{{ state.host ? 'Schön, dass du da bist.' : 'Wie dürfen wir dich nennen?' }}</h2>
          <form @submit.prevent="conference.join()">
            <label for="display-name">Dein Anzeigename</label
            ><input
              id="display-name"
              v-model="state.name"
              maxlength="60"
              autocomplete="nickname"
              placeholder="Zum Beispiel: Alex"
              required
            /><template v-if="state.room.passwordRequired && !state.host"
              ><label for="conference-password">Konferenzpasswort</label
              ><input
                id="conference-password"
                v-model="state.password"
                type="password"
                autocomplete="current-password"
                placeholder="Passwort aus deiner Einladung"
                required
            /></template>
            <p v-if="state.error" class="alert alert-error" role="alert">{{ state.error }}</p>
            <button
              class="button button-primary button-full button-large"
              type="submit"
              :disabled="state.busy"
              data-testid="join-button"
            >
              Jetzt beitreten<Icon name="arrow" />
            </button>
          </form>
          <p class="join-privacy">
            <Icon name="shield" :size="16" />Kein Konto. Keine Telemetrie. Direkte Verbindungen.
          </p>
          <!-- New tab: the invitation and the camera preview stay open here. -->
          <p class="join-privacy">
            <a class="text-link text-link-small" href="/test" target="_blank" rel="noopener"
              ><Icon name="signal" :size="14" />Verbindung testen</a
            >
          </p>
          <div v-if="state.host" class="preview-invite">
            <h3>Hol die anderen dazu.</h3>
            <p>Teile diesen Link mit deinen Teilnehmern.</p>
            <div class="copy-field">
              <input
                :value="state.guestLink"
                readonly
                aria-label="Einladungslink"
                @focus="($event.target as HTMLInputElement).select()"
              /><button
                class="icon-button"
                aria-label="Einladungslink kopieren"
                @click="conference.copyInvite()"
              >
                <Icon name="copy" />
              </button>
            </div>
            <button class="text-link text-link-small" @click="conference.copyHostLink()">
              Persönlichen Gastgeberlink sichern<Icon name="lock" :size="13" />
            </button>
            <p v-if="state.waitingRoom" class="form-hint preview-waiting">
              <Icon name="clock" :size="14" />Warteraum eingeschaltet: Gäste warten, bis du sie
              zulässt.
            </p>
            <p
              v-if="state.stateUnverified"
              class="alert alert-warning state-unverified"
              role="alert"
              data-testid="state-unverified"
            >
              {{ unverifiedText }}
            </p>
          </div>
          <p class="expiry-note">
            <Icon name="clock" :size="14" />Einladung gültig bis {{ expiry }}
          </p>
        </section>
      </div>
      <div v-else class="invalid-invite">
        <p class="alert alert-error" role="alert">{{ state.error }}</p>
        <button class="button button-primary" @click="conference.home()">Zur Startseite</button>
      </div>
    </main>

    <template v-else-if="state.stage === 'call'">
      <header class="call-header">
        <button class="brand" aria-label="VidConfer Informationen" @click="modal = 'about'">
          <span class="brand-icon"><Icon name="video" :size="23" /></span
          ><span>Vid<span class="brand-light">Confer</span></span>
        </button>
        <div class="call-title">
          <h1>{{ state.room?.title }}</h1>
          <span
            ><span class="status-dot" />{{ elapsed }}<span class="title-divider">|</span
            >{{ count }} {{ count === 1 ? 'Teilnehmer' : 'Teilnehmer'
            }}<Icon v-if="state.locked" name="lock" :size="13"
          /></span>
        </div>
        <button class="security-badge" @click="modal = 'network'">
          <Icon name="shield" :size="17" /><span>{{
            !state.authenticated
              ? 'Zugang wird geprüft'
              : state.mediaMode === 'sfu'
                ? 'Über Server & Ende-zu-Ende'
                : 'Direkt & verschlüsselt'
          }}</span>
        </button>
      </header>
      <div
        v-if="state.status || !state.signalOnline || audioBlocked || updateReady"
        class="call-status"
        role="status"
      >
        <span v-if="state.status">{{ state.status }}</span
        ><button
          v-if="audioBlocked"
          class="button button-small button-primary"
          @click="enableAudio"
        >
          <Icon name="mic" :size="16" />Ton aktivieren</button
        ><span v-if="updateReady">Eine Aktualisierung ist nach der Konferenz verfügbar.</span>
      </div>
      <div class="conference-body">
        <main class="conference-stage" :class="{ 'has-shares': stageOpen }">
          <section
            v-if="stageOpen"
            class="shared-stage"
            :class="{ 'has-whiteboard': whiteboardOpen }"
          >
            <div class="shared-stage-header">
              <span
                ><Icon
                  :name="screens.length ? 'screen' : whiteboardOpen ? 'whiteboard' : 'video'"
                  :size="16"
                />{{ stageLabel }}</span
              ><button v-if="focused" class="text-link" @click="focusPeer = ''">
                <Icon name="close" :size="14" />Großansicht schließen
              </button>
            </div>
            <div class="shares-grid">
              <Whiteboard
                v-if="whiteboardOpen"
                :conference="conference"
                :class="{ wide: screens.length || focused }"
                @close="closeWhiteboard"
                @clear="modal = 'clear-board'"
              /><VideoTile
                v-for="screen in screens"
                :key="screen.id"
                :stream="screen.stream"
                :name="screen.name"
                :self="screen.self"
                kind="screen"
                :camera-on="true"
                @stop="conference.stopShare(screen.id)"
                @expand="() => {}"
              /><VideoTile
                v-if="focused"
                :stream="focused.stream"
                :name="focused.name"
                :self="focused.self"
                :camera-on="focused.cameraOn"
                :microphone-on="focused.microphoneOn"
                @expand="focusPeer = ''"
              />
            </div>
          </section>
          <section
            ref="gallery"
            class="camera-gallery"
            :style="gridStyle"
            :class="{ dense: count > 9 }"
            aria-label="Teilnehmergalerie"
            data-testid="camera-gallery"
          >
            <VideoTile
              :stream="cameraStream"
              :name="state.name"
              self
              :camera-on="state.cameraOn && state.camera.state === 'ready'"
              :microphone-on="state.microphoneOn"
              :compact="count > 9"
              data-peer-id="self"
              @expand="focus('self')"
            /><VideoTile
              v-for="peer in state.peers"
              :key="peer.id"
              :stream="peer.streams.find((s) => s.info.kind === 'camera')?.stream"
              :name="peer.name"
              :camera-on="peer.cameraOn"
              :microphone-on="peer.microphoneOn"
              :status="peer.status"
              :compact="count > 9"
              :data-peer-id="peer.id"
              mute-menu
              :can-mute="state.host"
              :local-muted="state.localMuted.includes(peer.id)"
              @expand="focus(peer.id)"
              @mute="conference.muteParticipant(peer.id)"
              @toggle-local="conference.toggleLocalMute(peer.id)"
            />
          </section>
          <div v-if="state.inWaitingRoom" class="waiting-notice" data-testid="waiting-notice">
            <Icon name="clock" :size="22" />
            <div>
              <strong>Du bist im Warteraum.</strong
              ><span
                >Der Gastgeber wurde informiert und lässt dich gleich herein. Bitte dieses Fenster
                geöffnet lassen.</span
              >
            </div>
          </div>
          <div v-if="state.authenticated && !state.peers.length" class="empty-conference">
            <span>Dein Raum ist offen.</span
            ><button @click="modal = 'invite'">
              Andere einladen<Icon name="link" :size="14" />
            </button>
          </div>
          <div class="mute-notice" :class="{ shown: state.muteNotice }">
            <Icon v-if="state.muteNotice" name="mic-off" :size="18" /><span
              class="mute-notice-text"
              role="status"
              aria-live="polite"
              aria-atomic="true"
              data-testid="mute-notice"
              >{{ state.muteNotice
              }}<small v-if="state.muteNotice"
                >Du kannst es jederzeit wieder einschalten.</small
              ></span
            ><button
              v-if="state.muteNotice"
              class="icon-button"
              aria-label="Hinweis zur Stummschaltung schließen"
              @click="conference.dismissMuteNotice()"
            >
              <Icon name="close" :size="15" />
            </button>
          </div>
          <div v-if="state.camera.state === 'error'" class="camera-error-banner">
            <Icon name="shield" :size="14" />{{ state.camera.message }}
          </div>
        </main>
        <aside v-if="participantsOpen" class="participants-panel">
          <header>
            <h2>
              Teilnehmer <span>{{ count }}/30</span>
            </h2>
            <button
              class="icon-button"
              aria-label="Teilnehmerliste schließen"
              @click="participantsOpen = false"
            >
              <Icon name="close" :size="19" />
            </button>
          </header>
          <section v-if="state.host" class="waiting-room" aria-labelledby="waiting-room-title">
            <div class="waiting-room-head">
              <h3 id="waiting-room-title">
                Warteraum<span v-if="state.waiting.length">{{ state.waiting.length }}</span>
              </h3>
              <button
                class="switch"
                role="switch"
                :aria-checked="state.waitingRoom"
                aria-label="Warteraum"
                aria-describedby="waiting-room-hint"
                @click="conference.setWaitingRoom(!state.waitingRoom)"
              >
                <span class="switch-knob" />
              </button>
            </div>
            <p id="waiting-room-hint" class="waiting-room-hint">
              {{
                state.waitingRoom
                  ? 'Neue Gäste warten, bis du sie zulässt.'
                  : 'Gäste mit gültiger Einladung kommen direkt herein.'
              }}
            </p>
            <p
              v-if="state.locked && state.waiting.length"
              class="waiting-room-locked"
              data-testid="waiting-locked"
            >
              <Icon name="lock" :size="13" />Der Raum ist gesperrt. Wartende kommen erst herein,
              wenn du ihn wieder öffnest.
            </p>
            <p v-if="state.stateUnverified" class="waiting-room-unverified">
              {{ unverifiedText }}
            </p>
            <ul v-if="state.waiting.length" class="waiting-list" aria-label="Wartende Gäste">
              <li
                v-for="guest in state.waiting"
                :key="guest.id"
                class="waiting-row"
                data-testid="waiting-guest"
              >
                <span class="participant-avatar">{{ guest.name[0]?.toUpperCase() }}</span>
                <div>
                  <strong>{{ guest.name }}</strong
                  ><span>wartet seit {{ clock(guest.since) }} Uhr</span>
                </div>
                <div class="waiting-actions">
                  <button
                    class="button button-small button-primary"
                    :aria-label="`${guest.name} zulassen`"
                    :disabled="state.locked"
                    @click="conference.admitWaiting(guest.id)"
                  >
                    Zulassen</button
                  ><button
                    class="button button-small button-quiet"
                    :aria-label="`${guest.name} ablehnen`"
                    @click="conference.denyWaiting(guest.id)"
                  >
                    Ablehnen</button
                  ><button
                    class="text-link waiting-renew"
                    :aria-label="`${guest.name} ablehnen und Einladungslink erneuern`"
                    @click="
                      denyTarget = guest.id;
                      modal = 'deny-renew';
                    "
                  >
                    Ablehnen und Link erneuern …
                  </button>
                </div>
              </li>
            </ul>
            <button
              v-if="state.waiting.length"
              class="button button-primary button-full"
              :disabled="state.locked"
              @click="conference.admitAllWaiting()"
            >
              Alle zulassen
            </button>
          </section>
          <div class="participant-row">
            <span class="participant-avatar">{{ state.name[0]?.toUpperCase() }}</span>
            <div>
              <strong>{{ state.name }} <small>(Du)</small></strong
              ><span>{{ state.host ? 'Gastgeber' : 'Teilnehmer' }}</span>
            </div>
            <Icon :name="state.microphoneOn ? 'mic' : 'mic-off'" :size="16" />
          </div>
          <div
            v-for="peer in state.peers"
            :key="peer.id"
            class="participant-row"
            :data-peer-id="peer.id"
            :data-microphone-on="peer.microphoneOn"
          >
            <span class="participant-avatar">{{ peer.name[0]?.toUpperCase() }}</span>
            <div>
              <strong>{{ peer.name }}</strong
              ><span>{{
                peer.status === 'failed'
                  ? 'Nicht direkt erreichbar'
                  : peer.status !== 'connected'
                    ? 'Verbindet …'
                    : peer.role === 'host'
                      ? 'Gastgeber'
                      : 'Sicher verbunden'
              }}</span>
            </div>
            <button
              class="icon-button peer-diagnosis"
              :aria-label="`Verbindung zu ${peer.name} prüfen`"
              title="Verbindung prüfen"
              data-testid="peer-diagnosis"
              @click="openDiagnosis(peer.id)"
            >
              <Icon name="signal" :size="14" /></button
            ><MuteMenu
              :name="peer.name"
              :microphone-on="peer.microphoneOn"
              :can-mute="state.host"
              :local-muted="state.localMuted.includes(peer.id)"
              :size="14"
              @mute="conference.muteParticipant(peer.id)"
              @toggle-local="conference.toggleLocalMute(peer.id)"
            /><button
              v-if="state.host"
              class="icon-button remove-peer"
              :aria-label="`${peer.name} entfernen`"
              @click="
                removeTarget = peer.id;
                modal = 'remove';
              "
            >
              <Icon name="close" :size="14" />
            </button>
          </div>
          <div class="panel-actions">
            <button class="button button-primary button-full" @click="modal = 'invite'">
              <Icon name="plus" :size="17" />Einladen</button
            ><button
              v-if="state.host && state.peers.length"
              class="button button-quiet button-full"
              :disabled="!anyMicrophoneOn"
              :title="
                anyMicrophoneOn
                  ? 'Für alle stummschalten (Gastgeber): Jeder kann sein Mikrofon danach wieder einschalten.'
                  : 'Alle Mikrofone der anderen sind bereits aus.'
              "
              data-testid="mute-all"
              @click="conference.muteAll()"
            >
              <Icon name="mic-off" :size="16" />Alle stummschalten</button
            ><button
              v-if="state.host"
              class="button button-quiet button-full"
              @click="conference.admin(state.locked ? 'unlock' : 'lock')"
            >
              <Icon name="lock" :size="16" />{{
                state.locked ? 'Raum wieder öffnen' : 'Raum für neue Teilnehmer sperren'
              }}</button
            ><button
              v-if="state.peers.some((p) => p.status === 'failed')"
              class="button button-quiet button-full"
              @click="conference.retryConnections()"
            >
              <Icon name="refresh" :size="16" />Verbindungen erneut versuchen
            </button>
          </div>
        </aside>
        <aside
          v-show="chatOpen"
          id="chat-panel"
          class="chat-panel"
          aria-labelledby="chat-title"
          @keydown.esc.stop="closeChat"
        >
          <header>
            <h2 id="chat-title">Chat</h2>
            <button class="icon-button" aria-label="Chat schließen" @click="closeChat">
              <Icon name="close" :size="19" />
            </button>
          </header>
          <fieldset v-if="state.host" class="chat-mode">
            <legend>Wer darf schreiben?</legend>
            <div class="chat-mode-options">
              <label v-for="option in chatModes" :key="option.value"
                ><input
                  type="radio"
                  name="chat-mode"
                  :value="option.value"
                  :checked="state.chatMode === option.value"
                  @change="conference.setChatMode(option.value)"
                /><span>{{ option.label }}</span></label
              >
            </div>
          </fieldset>
          <p class="chat-note">
            <Icon name="lock" :size="13" />Du siehst nur Nachrichten ab deinem Beitritt. Sie gehen
            verschlüsselt direkt an die verbundenen Teilnehmer und werden nicht gespeichert.
          </p>
          <ol ref="chatList" class="chat-messages" aria-label="Chatverlauf" tabindex="0">
            <li
              v-for="message in state.chat"
              :key="message.key"
              class="chat-message"
              :class="{ own: message.self, 'from-host': message.host, deleted: message.deleted }"
              :data-message-id="message.id"
              :data-sender-id="message.from"
            >
              <div class="chat-meta">
                <strong>{{ message.name }}<span v-if="message.self"> (Du)</span></strong
                ><span v-if="message.host" class="host-badge">Gastgeber</span
                ><time :datetime="new Date(message.at).toISOString()">{{ clock(message.at) }}</time
                ><button
                  v-if="state.host && !message.deleted"
                  class="icon-button chat-delete"
                  :aria-label="`Nachricht von ${message.self ? 'dir' : message.name} löschen`"
                  @click="conference.deleteChat(message.key)"
                >
                  <Icon name="trash" :size="14" />
                </button>
              </div>
              <p v-if="message.deleted" class="chat-text chat-deleted">
                Vom Gastgeber für alle gelöscht.
              </p>
              <p v-else class="chat-text">{{ message.text }}</p>
            </li>
            <li v-if="!state.chat.length" class="chat-empty">Noch keine Nachrichten.</li>
          </ol>
          <form class="chat-form" @submit.prevent="sendChat">
            <label class="sr-only" for="chat-input">Nachricht an alle</label
            ><textarea
              id="chat-input"
              ref="chatInput"
              v-model="chatDraft"
              rows="2"
              :maxlength="MAX_CHAT_TEXT"
              :disabled="!canChat"
              :placeholder="canChat ? 'Nachricht an alle …' : ''"
              aria-describedby="chat-hint"
              @keydown="chatKey"
            /><button
              class="icon-button chat-send"
              type="submit"
              aria-label="Nachricht senden"
              :disabled="!canChat || !chatDraft.trim()"
            >
              <Icon name="send" :size="18" />
            </button>
          </form>
          <p id="chat-hint" class="chat-hint">
            {{
              chatHint ||
              (chatDraft.length > MAX_CHAT_TEXT - 200
                ? `${chatDraft.length} von ${MAX_CHAT_TEXT} Zeichen`
                : 'Enter sendet, Umschalt+Enter beginnt eine neue Zeile.')
            }}
          </p>
        </aside>
      </div>
      <div class="sr-only" aria-live="polite" aria-atomic="true" data-testid="chat-live">
        {{ state.chatAnnouncement }}
      </div>
      <div class="sr-only" aria-live="polite" aria-atomic="true" data-testid="whiteboard-live">
        {{ state.whiteboardAnnouncement }}
      </div>
      <footer class="call-toolbar">
        <div class="toolbar-group toolbar-main">
          <button
            class="toolbar-button"
            :class="{ off: !state.microphoneOn }"
            :aria-label="state.microphoneOn ? 'Mikrofon ausschalten' : 'Mikrofon einschalten'"
            title="Mikrofon · Alt+M"
            @click="conference.microphone()"
          >
            <span><Icon :name="state.microphoneOn ? 'mic' : 'mic-off'" :size="23" /></span
            ><small>{{ state.microphoneOn ? 'Mikrofon an' : 'Mikrofon aus' }}</small></button
          ><button
            class="toolbar-button"
            :class="{ off: !state.cameraOn }"
            :aria-label="state.cameraOn ? 'Kamera ausschalten' : 'Kamera einschalten'"
            title="Kamera · Alt+V"
            @click="conference.camera()"
          >
            <span><Icon :name="state.cameraOn ? 'video' : 'video-off'" :size="23" /></span
            ><small>{{ state.cameraOn ? 'Kamera an' : 'Kamera aus' }}</small>
          </button>
          <div class="toolbar-divider" />
          <button
            class="toolbar-button"
            :class="{ active: localScreens.length }"
            :disabled="!state.authenticated || localScreens.length >= 2"
            @click="conference.share()"
          >
            <span><Icon name="screen" :size="23" /></span
            ><small>{{ localScreens.length ? 'Weiteres Fenster' : 'Bildschirm teilen' }}</small>
          </button>
        </div>
        <div class="toolbar-group toolbar-secondary">
          <button
            ref="whiteboardButton"
            class="toolbar-button"
            :class="{ active: whiteboardOpen, off: whiteboardOff }"
            :aria-expanded="whiteboardOpen"
            :aria-label="whiteboardLabel"
            aria-controls="whiteboard"
            :disabled="!state.authenticated"
            data-testid="whiteboard-toggle"
            @click="toggleWhiteboard"
          >
            <span
              ><Icon name="whiteboard" :size="23" /><b
                v-if="whiteboardUnseen"
                class="toolbar-badge"
                aria-hidden="true"
                data-testid="whiteboard-unseen"
                >neu</b
              ></span
            ><small>Whiteboard</small></button
          ><button
            ref="chatButton"
            class="toolbar-button"
            :class="{ active: chatOpen }"
            :aria-expanded="chatOpen"
            :aria-label="
              chatUnread
                ? `Chat, ${chatUnread} ${chatUnread === 1 ? 'ungelesene Nachricht' : 'ungelesene Nachrichten'}`
                : undefined
            "
            aria-controls="chat-panel"
            data-testid="chat-toggle"
            @click="toggleChat"
          >
            <span
              ><Icon name="chat" :size="23" /><b
                v-if="chatUnread"
                class="toolbar-badge"
                aria-hidden="true"
                data-testid="chat-unread"
                >{{ chatUnread > 99 ? '99+' : chatUnread }}</b
              ></span
            ><small>Chat</small></button
          ><button
            class="toolbar-button"
            :class="{ active: participantsOpen }"
            :aria-label="
              state.host && state.waiting.length
                ? `${count} Teilnehmer, ${state.waiting.length} im Warteraum`
                : undefined
            "
            @click="participantsOpen = !participantsOpen"
          >
            <span
              ><Icon name="users" :size="23" /><b>{{ count }}</b
              ><b
                v-if="state.host && state.waiting.length"
                class="toolbar-badge"
                aria-hidden="true"
                >{{ state.waiting.length }}</b
              ></span
            ><small>Teilnehmer</small></button
          ><button class="toolbar-button" @click="modal = 'invite'">
            <span><Icon name="link" :size="23" /></span><small>Einladen</small></button
          ><button class="toolbar-button" aria-label="Einstellungen" @click="modal = 'settings'">
            <span><Icon name="settings" :size="23" /></span><small>Einstellungen</small>
          </button>
        </div>
        <div class="toolbar-group toolbar-leave">
          <button class="button button-leave" @click="conference.leave()">
            <Icon name="leave" :size="22" /><span>Verlassen</span></button
          ><button v-if="state.host" class="end-room-button" @click="modal = 'end'">
            Für alle beenden
          </button>
        </div>
      </footer>
      <AudioSink
        v-for="source in audioStreams"
        :key="source.stream.id"
        :stream="source.stream"
        :peer="source.peer"
        :muted="state.localMuted.includes(source.peer)"
        @blocked="audioBlocked = true"
      />
    </template>

    <main v-else class="center-page left-page">
      <span class="left-icon"><Icon name="video" :size="36" /></span>
      <h1>{{ state.leftReason }}</h1>
      <p>Danke für die gemeinsame Zeit.</p>
      <button class="button button-primary" @click="conference.home()">
        Zur Startseite<Icon name="arrow" :size="18" />
      </button>
    </main>

    <footer v-if="state.stage !== 'call'" class="site-footer">
      <span>VidConfer <span class="footer-dot">·</span> Gespräche verbinden.</span>
      <div>
        <button @click="modal = 'about'">Datenschutz & Open Source</button
        ><span class="footer-version">v0.1.0</span>
      </div>
    </footer>
    <div v-if="state.toast" class="toast" role="status">
      <Icon name="info" :size="18" />{{ state.toast
      }}<button class="icon-button" aria-label="Hinweis schließen" @click="state.toast = ''">
        <Icon name="close" :size="16" />
      </button>
    </div>

    <Dialog v-if="modal === 'create'" title="Deine Konferenz starten" @close="modal = ''"
      ><p class="dialog-description">Ein eigener Raum für euch. Teile danach einfach den Link.</p>
      <form @submit.prevent="create">
        <label for="room-title">Name der Konferenz</label
        ><input id="room-title" v-model="title" maxlength="60" required autofocus /><label
          for="room-password"
          >Passwort <span class="label-optional">optional</span></label
        ><input
          id="room-password"
          v-model="roomPassword"
          type="password"
          maxlength="200"
          autocomplete="new-password"
          placeholder="Zusätzlicher Schutz für deinen Raum"
        /><label for="room-duration">Einladung gültig für</label
        ><select id="room-duration" v-model="duration">
          <option :value="60">1 Stunde</option>
          <option :value="120">2 Stunden</option>
          <option :value="240">4 Stunden</option>
          <option :value="480">8 Stunden</option>
          <option :value="1440">24 Stunden</option>
        </select>
        <p class="form-hint">Die Konferenz endet spätestens mit Ablauf der Einladung.</p>
        <label class="checkbox-field" for="room-waiting"
          ><input id="room-waiting" v-model="waitingRoom" type="checkbox" /><span
            >Warteraum: Gäste erst nach meiner Zulassung hereinlassen</span
          ></label
        >
        <MediaModeChoice v-model="state.createMediaMode" />
        <p v-if="state.error" class="alert alert-error" role="alert">{{ state.error }}</p>
        <button
          class="button button-primary button-full button-large"
          type="submit"
          :disabled="state.busy"
        >
          <span v-if="state.busy" class="spinner" /><Icon v-else name="plus" />{{
            state.busy ? 'Raum wird erstellt …' : 'Raum erstellen'
          }}
        </button>
      </form></Dialog
    >
    <Dialog v-if="modal === 'settings'" title="Geräte & Hintergrund" @close="modal = ''"
      ><section class="settings-section">
        <h3>Deine Geräte</h3>
        <label for="camera-device">Kamera</label
        ><select
          id="camera-device"
          @change="conference.camera(state.cameraOn, ($event.target as HTMLSelectElement).value)"
        >
          <option value="">Standardkamera</option>
          <option
            v-for="(device, index) in videoDevices"
            :key="device.deviceId"
            :value="device.deviceId"
          >
            {{ device.label || `Kamera ${index + 1}` }}
          </option></select
        ><label for="audio-device">Mikrofon</label
        ><select
          id="audio-device"
          @change="
            conference.microphone(state.microphoneOn, ($event.target as HTMLSelectElement).value)
          "
        >
          <option value="">Standardmikrofon</option>
          <option
            v-for="(device, index) in audioDevices"
            :key="device.deviceId"
            :value="device.deviceId"
          >
            {{ device.label || `Mikrofon ${index + 1}` }}
          </option></select
        ><label for="camera-resolution">Kameraauflösung</label
        ><select
          id="camera-resolution"
          :value="state.resolution.choice"
          @change="conference.setResolution(($event.target as HTMLSelectElement).value)"
        >
          <option value="auto">Auto (empfohlen)</option>
          <option value="360p">360p (640 × 360)</option>
          <option value="540p">540p (960 × 540)</option>
          <option value="720p">720p (1280 × 720)</option>
        </select>
        <p class="form-hint" data-testid="resolution-hint">
          {{ resolutionHint }}
        </p>
      </section>
      <section class="settings-section">
        <h3>Dein Hintergrund</h3>
        <p>
          {{
            state.background === 'none'
              ? 'Wird nicht ersetzt: Andere sehen deinen echten Hintergrund.'
              : 'Wird auf diesem Gerät ersetzt, bevor das Bild gesendet wird.'
          }}
        </p>
        <div class="background-colors">
          <button
            class="background-none"
            :class="{ selected: state.background === 'none' }"
            :aria-pressed="state.background === 'none'"
            aria-label="Hintergrund nicht ersetzen"
            title="Nicht ersetzen"
            @click="conference.background('none')"
          >
            <Icon :name="state.background === 'none' ? 'check' : 'eye'" :size="19" /></button
          ><button
            v-for="color in colors"
            :key="color.value"
            :style="{ background: color.value }"
            :class="{ selected: state.background === color.value }"
            :aria-label="`Hintergrund ${color.name}`"
            :title="color.name"
            @click="conference.background(color.value)"
          >
            <Icon v-if="state.background === color.value" name="check" :size="19" /></button
          ><label class="background-upload" title="Eigenes Bild"
            ><Icon name="image" :size="22" /><input
              type="file"
              accept="image/png,image/jpeg,image/webp"
              aria-label="Eigenes Hintergrundbild auswählen"
              @change="selectBackground"
          /></label>
        </div>
        <p class="form-hint">
          Eigene Bilder bleiben auf deinem Gerät. Die automatische Freistellung kann an Konturen
          ungenau sein. „Nicht ersetzen“ gilt nur, bis du die Konferenz verlässt.
        </p>
        <p class="camera-notice">
          <Icon :name="state.background === 'none' ? 'eye' : 'shield'" :size="15" />{{
            state.camera.message
          }}
        </p>
      </section>
      <button class="button button-primary button-full" @click="modal = ''">Fertig</button></Dialog
    >
    <Dialog v-if="modal === 'invite'" title="Andere einladen" @close="modal = ''"
      ><p class="dialog-description">
        Alle mit diesem Link und gegebenenfalls dem Konferenzpasswort können teilnehmen.
      </p>
      <label for="invitation">Einladungslink</label
      ><textarea
        id="invitation"
        :value="state.guestLink"
        readonly
        rows="3"
        @focus="($event.target as HTMLTextAreaElement).select()"
      /><button
        class="button button-primary button-full"
        :disabled="!state.canInvite"
        @click="conference.copyInvite()"
      >
        <Icon name="copy" :size="18" />Link kopieren
      </button>
      <p v-if="state.inviteRenewedAt" class="form-hint" data-testid="invite-renewed">
        Um {{ clock(state.inviteRenewedAt) }} Uhr erneuert. Ältere Links gelten nicht mehr.
      </p>
      <p v-if="state.room?.passwordRequired" class="form-hint">
        Teile das Passwort am besten getrennt vom Link.
      </p>
      <p class="expiry-note"><Icon name="clock" :size="15" />Gültig bis {{ expiry }}</p>
      <div v-if="state.host" class="host-link-notice">
        <Icon name="lock" :size="20" />
        <div>
          <strong>Deinen Zugang privat aufbewahren.</strong>
          <p>Der persönliche Gastgeberlink enthält deine Verwaltungsrechte.</p>
          <button class="text-link" @click="conference.copyHostLink()">
            Gastgeberlink kopieren
          </button>
        </div>
      </div></Dialog
    >
    <Dialog v-if="modal === 'about'" title="Privat verbunden" @close="modal = ''"
      ><div class="about-mark"><Icon name="shield" :size="32" /></div>
      <p>
        VidConfer verbindet Teilnehmer direkt über WebRTC. Audio, Kamerabilder und Freigaben werden
        zwischen authentifizierten Gegenstellen verschlüsselt.
      </p>
      <p>
        Das Kamerabild wird auf deinem Gerät freigestellt. Gesendet wird ausschließlich das
        bearbeitete Bild oder ein Platzhalter. Es gibt keine Telemetrie, Cloud-Verarbeitung oder
        externen Modellabrufe.
      </p>
      <p>
        Direkte Verbindungen können anderen Teilnehmern deine öffentliche IP-Adresse offenlegen.
        Manche Netze erlauben keine direkte Verbindung. Nur wenn der Betreiber ein eigenes
        TURN-Relay eingerichtet hat, laufen solche Verbindungen darüber; es leitet nur
        verschlüsselte Pakete weiter.
      </p>
      <p>
        Der aktuelle Entwicklungsstand wird auf echten Geräten weiter geprüft. Eine unabhängige
        Sicherheitsprüfung steht noch aus.
      </p>
      <div class="about-license">
        <strong>Freie Software · Apache-2.0</strong>
        <p>Mit Herkunftshinweisen für die enthaltenen Bibliotheken und Modelle.</p>
        <a href="/legal/THIRD_PARTY_NOTICES.txt" target="_blank" rel="noopener"
          >Lizenz- und Herkunftshinweise ansehen</a
        >
      </div></Dialog
    >
    <Dialog v-if="modal === 'end'" title="Konferenz für alle beenden?" @close="modal = ''"
      ><p class="dialog-description">
        Alle Teilnehmer werden getrennt. Dieser Raum kann anschließend nicht erneut betreten werden.
      </p>
      <div class="dialog-actions">
        <button class="button button-quiet" @click="modal = ''">Abbrechen</button
        ><button class="button button-leave" @click="endRoom">Für alle beenden</button>
      </div></Dialog
    >
    <Dialog v-if="modal === 'clear-board'" title="Whiteboard für alle löschen?" @close="modal = ''"
      ><p class="dialog-description">
        Alle Striche verschwinden bei allen verbundenen Teilnehmern. Das lässt sich nicht rückgängig
        machen; exportiere das Whiteboard vorher als PNG, wenn du es behalten möchtest.
      </p>
      <div class="dialog-actions">
        <button class="button button-quiet" @click="modal = ''">Abbrechen</button
        ><button class="button button-leave" data-testid="confirm-clear" @click="clearBoard">
          Alles löschen
        </button>
      </div></Dialog
    >
    <Dialog v-if="modal === 'remove'" title="Teilnahme beenden?" @close="modal = ''"
      ><p class="dialog-description">
        {{ state.peers.find((p) => p.id === removeTarget)?.name }} wird aus der Konferenz entfernt.
        Der Einladungslink wird für künftige Beitritte erneuert.
      </p>
      <div class="dialog-actions">
        <button class="button button-quiet" @click="modal = ''">Abbrechen</button
        ><button class="button button-leave" @click="removePeer">Teilnehmer entfernen</button>
      </div></Dialog
    >
    <Dialog
      v-if="modal === 'deny-renew'"
      title="Ablehnen und Einladungslink erneuern?"
      @close="modal = ''"
      ><p class="dialog-description">
        {{ denyName }} wird abgelehnt. Zugleich erhält die Konferenz einen neuen Einladungslink: Der
        bisherige Link gilt danach nicht mehr, auch nicht für eine neue Anfrage.
      </p>
      <p class="dialog-description">
        Wer schon in der Konferenz ist, bleibt verbunden. {{ renewAffected }} brauchen den neuen
        Link. Du findest ihn unter „Einladen“; „Link kopieren“ liefert den neuen.
      </p>
      <div class="dialog-actions">
        <button class="button button-quiet" @click="modal = ''">Abbrechen</button
        ><button class="button button-leave" data-testid="confirm-deny-renew" @click="denyAndRenew">
          Ablehnen und Link erneuern
        </button>
      </div></Dialog
    >
    <Dialog v-if="modal === 'network'" title="Deine Verbindung" @close="modal = ''"
      ><ServerModeStatus :conference="conference" />
      <div class="connection-summary">
        <Icon name="shield" :size="25" />
        <div>
          <strong>{{ connected }} von {{ state.peers.length }} Gegenstellen verbunden</strong
          ><span v-if="relayed"
            >{{ relayed }} davon über das TURN-Relay des Servers; es leitet nur verschlüsselte
            Pakete weiter.</span
          ><span v-else>{{
            state.mediaMode === 'sfu'
              ? 'Medien laufen Ende-zu-Ende-verschlüsselt über den Server.'
              : 'Medien werden direkt zwischen Geräten übertragen.'
          }}</span>
        </div>
      </div>
      <dl v-if="state.peers.length" class="network-list" data-testid="peer-routes">
        <div v-for="p in state.peers" :key="p.id">
          <dt>{{ p.name }}</dt>
          <dd>
            {{ peerRoute(p)
            }}<button
              class="route-diagnosis"
              :aria-label="`Diagnose der Verbindung zu ${p.name}`"
              data-testid="route-diagnosis"
              @click="openDiagnosis(p.id)"
            >
              Diagnose
            </button>
          </dd>
        </div>
      </dl>
      <dl class="network-list">
        <div>
          <dt>Video-Upload und Audio</dt>
          <dd>{{ Math.round(state.network.uploadKbps) }} kbit/s</dd>
        </div>
        <div>
          <dt>Video-Download und Audio</dt>
          <dd>{{ Math.round(state.network.downloadKbps) }} kbit/s</dd>
        </div>
        <div>
          <dt>Größte gemessene Laufzeit</dt>
          <dd>{{ Math.round(state.network.roundTripMs) }} ms</dd>
        </div>
        <div>
          <dt>Gesendete Kameraauflösung</dt>
          <dd data-testid="send-resolution">{{ sendResolution }}</dd>
        </div>
        <div>
          <dt>Lokale Hintergrundverarbeitung</dt>
          <dd>
            {{
              state.camera.inferenceMs
                ? `${Math.round(state.camera.inferenceMs)} ms/Bild`
                : 'Kamera aus'
            }}
          </dd>
        </div>
        <div>
          <dt>Vermittlungsdienst</dt>
          <dd>{{ state.signalOnline ? 'Erreichbar' : 'Unterbrochen' }}</dd>
        </div>
      </dl>
      <p class="form-hint">
        Die Werte werden nur auf diesem Gerät angezeigt. 30 Kameras auf unterschiedlichen
        Mobilgeräten und Internetanschlüssen sind noch nicht abschließend geprüft.
      </p>
      <button class="button button-quiet button-full" @click="conference.retryConnections()">
        <Icon name="refresh" :size="16" />Unterbrochene Verbindungen erneut versuchen</button
      ><button
        class="button button-quiet button-full route-own"
        data-testid="own-diagnosis"
        @click="openDiagnosis()"
      >
        <Icon name="signal" :size="16" />Meine Diagnose kopieren
      </button></Dialog
    >
    <ConnectionDiagnosis
      v-if="modal === 'diagnosis'"
      :key="diagnosisPeer"
      :conference="conference"
      :peer="diagnosisPeer || undefined"
      @peer="openDiagnosis"
      @close="modal = ''"
    />
  </div>
</template>
