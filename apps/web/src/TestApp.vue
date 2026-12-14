<script setup lang="ts">
// Connection test on /test: what works on this participant's side, before or after a
// failed call, plus an anonymous report to send to the organiser. Needs no room and no
// login. Camera and microphone are only touched after a button press.
import { computed, onBeforeUnmount, onMounted, reactive, ref } from 'vue';
import Icon from './components/Icon.vue';
import './styles/test.css';
import {
  STATUS_LABEL,
  verdict,
  type DeviceOutcome,
  type MediaResult,
  type Results,
  type Status,
} from './diagnostics/assess.ts';
import { buildReport, checkList, type CheckId } from './diagnostics/report.ts';
import {
  detectSupport,
  fetchServer,
  gatherStun,
  loopback,
  probeTurn,
} from './diagnostics/probes.ts';

const results = reactive<Results>({});
const busy = ref(false);
const copied = ref('');
const reportOpen = ref(false);
const reportField = ref<HTMLTextAreaElement>();
const summary = computed(() => verdict(results));
const checks = computed(() => checkList(results));
const report = computed(() =>
  buildReport({ time: new Date(), userAgent: navigator.userAgent, results }),
);
const STATUS_ICON: Record<Status, string> = {
  pending: 'clock',
  running: 'clock',
  ok: 'check',
  warn: 'info',
  fail: 'close',
  skip: 'more',
};
const CHECK_ICON: Record<CheckId, string> = {
  support: 'globe',
  server: 'link',
  media: 'video',
  stun: 'signal',
  turn: 'shield',
  loopback: 'refresh',
};

async function run() {
  if (busy.value) return;
  busy.value = true;
  copied.value = '';
  try {
    results.support = detectSupport();
    results.server = 'running';
    results.stun = results.turn = results.loopback = undefined;
    const { result, stun } = await fetchServer();
    results.server = result;
    if (!results.support.peerConnection) {
      results.loopback = { ok: false, ms: 0 };
      return;
    }
    const tasks: Promise<unknown>[] = [];
    results.loopback = 'running';
    tasks.push(loopback().then((r) => (results.loopback = r)));
    if (result.stunServers) {
      results.stun = 'running';
      tasks.push(gatherStun(stun).then((r) => (results.stun = r)));
    }
    if (result.turn.length) {
      results.turn = 'running';
      tasks.push(Promise.all(result.turn.map((t) => probeTurn(t))).then((r) => (results.turn = r)));
    }
    await Promise.all(tasks);
  } finally {
    busy.value = false;
  }
}

// Camera and microphone: own getUserMedia, no background replacement or encoding, so that
// the check shows the devices themselves.
const preview = ref<HTMLVideoElement>();
// A function ref: the element sits inside the v-for over the checks.
const setPreview = (el: unknown) => {
  preview.value = (el as HTMLVideoElement | null) || undefined;
};
const level = ref(0);
const mediaActive = ref(false);
let stream: MediaStream | undefined;
let audio: AudioContext | undefined;
let frame = 0;
let mediaGeneration = 0;

function outcome(error: unknown): DeviceOutcome {
  const name = (error as { name?: string })?.name;
  if (name === 'NotAllowedError' || name === 'SecurityError') return 'denied';
  if (name === 'NotFoundError' || name === 'OverconstrainedError') return 'missing';
  if (name === 'NotReadableError' || name === 'AbortError') return 'busy';
  return 'error';
}

async function startMedia() {
  stopMedia();
  const generation = ++mediaGeneration;
  results.media = 'running';
  const devices = navigator.mediaDevices;
  let camera: DeviceOutcome = 'ok';
  let microphone: DeviceOutcome = 'ok';
  let tracks: MediaStreamTrack[] = [];
  if (!devices?.getUserMedia) camera = microphone = 'error';
  else
    try {
      tracks = (await devices.getUserMedia({ video: true, audio: true })).getTracks();
    } catch (error) {
      // Find out which of the two fails; a refusal applies to both.
      if (outcome(error) === 'denied') camera = microphone = 'denied';
      else {
        try {
          tracks.push(...(await devices.getUserMedia({ video: true })).getTracks());
        } catch (e) {
          camera = outcome(e);
        }
        try {
          tracks.push(...(await devices.getUserMedia({ audio: true })).getTracks());
        } catch (e) {
          microphone = outcome(e);
        }
      }
    }
  if (generation !== mediaGeneration) {
    for (const t of tracks) t.stop();
    return;
  }
  // Only the number of devices per kind; their names are never read.
  const list = (await devices?.enumerateDevices?.().catch(() => [])) || [];
  // Windows lists the default and communications devices a second time under these IDs.
  const count = (kind: MediaDeviceKind) =>
    list.filter((d) => d.kind === kind && !['default', 'communications'].includes(d.deviceId))
      .length;
  results.media = {
    cameras: count('videoinput'),
    microphones: count('audioinput'),
    speakers: count('audiooutput'),
    camera,
    microphone,
    signal: false,
  } satisfies MediaResult;
  if (!tracks.length) return;
  stream = new MediaStream(tracks);
  mediaActive.value = true;
  if (preview.value && stream.getVideoTracks().length) {
    preview.value.srcObject = new MediaStream(stream.getVideoTracks());
    preview.value.play().catch(() => {});
  }
  if (stream.getAudioTracks().length) meter(new MediaStream(stream.getAudioTracks()));
}

function meter(source: MediaStream) {
  try {
    audio = new AudioContext();
    const analyser = audio.createAnalyser();
    analyser.fftSize = 1024;
    audio.createMediaStreamSource(source).connect(analyser);
    const samples = new Float32Array(analyser.fftSize);
    const tick = () => {
      analyser.getFloatTimeDomainData(samples);
      let sum = 0;
      for (const s of samples) sum += s * s;
      const rms = Math.sqrt(sum / samples.length);
      level.value = Math.min(1, rms * 5);
      const media = results.media;
      if (rms > 0.01 && media && media !== 'running' && !media.signal) media.signal = true;
      frame = requestAnimationFrame(tick);
    };
    void audio.resume().catch(() => {});
    tick();
  } catch {
    // Without Web Audio there is no meter; the microphone may still work.
  }
}

function stopMedia() {
  mediaGeneration++;
  cancelAnimationFrame(frame);
  for (const t of stream?.getTracks() || []) t.stop();
  stream = undefined;
  void audio?.close().catch(() => {});
  audio = undefined;
  if (preview.value) preview.value.srcObject = null;
  level.value = 0;
  mediaActive.value = false;
  if (results.media === 'running') results.media = undefined;
}

async function copyReport() {
  const text = report.value;
  try {
    await navigator.clipboard.writeText(text);
    copied.value =
      'Kopiert. Füge den Bericht in eine Nachricht an die Person ein, die die Konferenz organisiert.';
  } catch {
    // Without clipboard access: show the text, selected, for copying by hand.
    reportOpen.value = true;
    copied.value =
      'Kopieren ging nicht automatisch. Der Bericht ist unten markiert – kopiere ihn mit Strg+C bzw. ⌘+C.';
    requestAnimationFrame(() => reportField.value?.select());
  }
}

onMounted(() => {
  document.title = 'Verbindungstest · VidConfer';
  window.addEventListener('pagehide', stopMedia);
  void run();
});
onBeforeUnmount(() => {
  window.removeEventListener('pagehide', stopMedia);
  stopMedia();
});
</script>

<template>
  <div class="app test-app">
    <header class="site-header">
      <a class="brand" href="/" aria-label="VidConfer Startseite">
        <span class="brand-icon"><Icon name="video" :size="25" /></span
        ><span>Vid<span class="brand-light">Confer</span></span>
      </a>
      <div class="header-right">
        <a class="button button-small button-quiet" href="/">Zur Startseite</a>
      </div>
    </header>

    <main class="test-page">
      <div class="test-intro">
        <span class="eyebrow"><span class="status-dot" /> VERBINDUNGSTEST</span>
        <h1>Klappt die Verbindung bei dir?</h1>
        <p>
          Diese Seite prüft, was auf deinem Gerät und in deinem Netz funktioniert – vor einer
          Konferenz oder nachdem eine Verbindung nicht geklappt hat. Es wird nichts gespeichert. Der
          Bericht zum Kopieren enthält keine Adressen und keine Gerätenamen.
        </p>
      </div>

      <section
        class="test-summary"
        :class="`is-${summary.status}`"
        :data-status="summary.status"
        aria-labelledby="test-summary-title"
      >
        <span class="test-summary-icon" aria-hidden="true">
          <span v-if="summary.status === 'running'" class="spinner" /><Icon
            v-else
            :name="STATUS_ICON[summary.status]"
            :size="28"
          />
        </span>
        <div class="test-summary-copy" aria-live="polite" aria-atomic="true">
          <span class="test-summary-label">Ergebnis: {{ STATUS_LABEL[summary.status] }}</span>
          <h2 id="test-summary-title" data-testid="test-verdict">{{ summary.title }}</h2>
          <p v-if="summary.status === 'running'">
            Das dauert höchstens etwa 20 Sekunden. Kamera und Mikrofon prüfst du unten separat.
          </p>
          <ul v-else>
            <li v-for="line in summary.advice" :key="line">{{ line }}</li>
          </ul>
        </div>
        <div class="test-actions">
          <button
            class="button button-primary"
            :disabled="summary.status === 'running'"
            @click="copyReport"
          >
            <Icon name="copy" :size="18" />Ergebnis kopieren</button
          ><button class="button button-quiet" :disabled="busy" @click="run">
            <Icon name="refresh" :size="18" />Erneut testen
          </button>
        </div>
        <p v-if="copied" class="test-copied" role="status">{{ copied }}</p>
      </section>

      <section class="test-checks" aria-labelledby="test-checks-title">
        <h2 id="test-checks-title" class="sr-only">Einzelne Prüfungen</h2>
        <article
          v-for="check in checks"
          :key="check.id"
          class="test-check"
          :class="`is-${check.assessment.status}`"
          :data-check="check.id"
          :data-status="check.assessment.status"
        >
          <div class="test-check-head">
            <span class="test-check-icon" aria-hidden="true"
              ><Icon :name="CHECK_ICON[check.id]" :size="18"
            /></span>
            <h3>{{ check.title }}</h3>
            <span class="test-badge"
              ><span v-if="check.assessment.status === 'running'" class="spinner" /><Icon
                v-else
                :name="STATUS_ICON[check.assessment.status]"
                :size="14"
              />{{ STATUS_LABEL[check.assessment.status] }}</span
            >
          </div>
          <p class="test-check-text">{{ check.assessment.text }}</p>
          <div v-if="check.id === 'media'" class="test-media">
            <div v-show="mediaActive" class="test-media-live">
              <video :ref="setPreview" muted playsinline aria-label="Kameravorschau" />
              <div class="test-meter-row">
                <Icon name="mic" :size="16" />
                <div
                  class="test-meter"
                  role="meter"
                  aria-label="Mikrofonpegel"
                  aria-valuemin="0"
                  aria-valuemax="100"
                  :aria-valuenow="Math.round(level * 100)"
                >
                  <span :style="{ transform: `scaleX(${level})` }" />
                </div>
              </div>
            </div>
            <button v-if="mediaActive" class="button button-quiet" @click="stopMedia">
              <Icon name="video-off" :size="18" />Prüfung beenden
            </button>
            <button
              v-else
              class="button button-dark"
              :disabled="results.media === 'running'"
              @click="startMedia"
            >
              <Icon name="video" :size="18" />{{
                results.media ? 'Erneut prüfen' : 'Kamera und Mikrofon prüfen'
              }}
            </button>
          </div>
          <ul v-if="check.assessment.details.length" class="test-details">
            <li v-for="detail in check.assessment.details" :key="detail">{{ detail }}</li>
          </ul>
        </article>
      </section>

      <details
        class="test-report"
        :open="reportOpen"
        @toggle="reportOpen = ($event.target as HTMLDetailsElement).open"
      >
        <summary>Bericht ansehen</summary>
        <p>Genau dieser Text wird kopiert.</p>
        <textarea
          ref="reportField"
          :value="report"
          readonly
          rows="16"
          aria-label="Bericht"
          spellcheck="false"
        />
      </details>
    </main>

    <footer class="site-footer">
      <span>VidConfer <span class="footer-dot">·</span> Verbindungstest</span>
      <div><span class="footer-version">v0.1.0</span></div>
    </footer>
  </div>
</template>
