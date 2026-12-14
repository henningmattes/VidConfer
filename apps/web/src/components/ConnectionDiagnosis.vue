<script setup lang="ts">
// Connection diagnosis in the call: for one peer (verdict, counters, copy) or, without
// `peer`, for this device and all peers. Statistics are read only while this is open.
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import type { Conference } from '../conference.ts';
import Dialog from './Dialog.vue';
import Icon from './Icon.vue';
import {
  candidateLine,
  candidateText,
  formatReport,
  iceServerUrls,
  serverLine,
  signalLine,
  stateLine,
  verdict,
  type Environment,
  type PeerDiagnostics,
} from '../diagnostics/peer.ts';

const props = defineProps<{ conference: Conference; peer?: string }>();
const emit = defineEmits<{ close: []; peer: [id: string] }>();
const state = props.conference.state;
const peers = ref<PeerDiagnostics[]>([]);
const env = ref<Environment>();
const copyFailed = ref(false);
// Whether the text shown below is the report of all peers (after "Meine Diagnose kopieren").
const showAll = ref(false);
const loaded = ref(false);
let timer: ReturnType<typeof setInterval> | undefined;
let serverTimer: ReturnType<typeof setInterval> | undefined;
let closed = false;

const name = computed(
  () => state.peers.find((p) => p.id === props.peer)?.name || 'diesem Teilnehmer',
);
const urls = computed(() => (env.value ? iceServerUrls(env.value.iceServers) : []));
const current = computed(() =>
  props.peer ? peers.value.find((p) => p.id === props.peer) : undefined,
);
const result = computed(() => (current.value ? verdict(current.value, urls.value) : undefined));
const allReport = computed(() => (env.value ? formatReport(env.value, peers.value) : ''));
const report = computed(() =>
  !props.peer
    ? allReport.value
    : env.value
      ? formatReport(env.value, current.value ? [current.value] : [])
      : '',
);
const nameOf = (id: string) => state.peers.find((p) => p.id === id)?.name || 'Teilnehmer';
const total = (counts: Record<string, number>) => Object.values(counts).reduce((a, b) => a + b, 0);
const sfu = computed(() => state.mediaMode === 'sfu');

async function refresh() {
  const [e, p] = await Promise.all([
    props.conference.diagnosticEnvironment(),
    props.conference.peerDiagnostics(),
  ]);
  if (closed) return;
  env.value = e;
  peers.value = p;
  loaded.value = true;
}
async function refreshServer() {
  const ids = props.peer ? [props.peer] : state.peers.map((p) => p.id);
  if (ids.length && !sfu.value) await props.conference.refreshServerCounts(ids);
  if (!closed) await refresh();
}
// Copies the text refreshed moments ago, without waiting first: some browsers allow the
// clipboard only right inside the click.
async function copy(all = false) {
  if (!env.value) await refresh();
  showAll.value = all;
  copyFailed.value = !(await props.conference.copyDiagnosis(all ? allReport.value : report.value));
}
onMounted(() => {
  void refresh().then(refreshServer);
  timer = setInterval(() => void refresh(), 2000);
  // The server answers once per second and connection; one peer is asked every few seconds.
  if (props.peer) serverTimer = setInterval(() => void refreshServer(), 6000);
});
onBeforeUnmount(() => {
  closed = true;
  clearInterval(timer);
  clearInterval(serverTimer);
});
</script>
<template>
  <Dialog
    :title="peer ? `Verbindung zu ${name}` : 'Meine Verbindungsdiagnose'"
    wide
    @close="emit('close')"
  >
    <div class="diagnosis" data-testid="diagnosis">
      <template v-if="peer">
        <p v-if="sfu" class="alert alert-warning">
          Die Konferenz läuft über den Server. Die Diagnose je Teilnehmer gilt nur für direkte
          Verbindungen; maßgeblich ist hier die Server-Verbindung:
          {{ state.sfu?.state || 'unbekannt' }}.
        </p>
        <div
          v-else-if="result"
          class="diag-verdict"
          :data-level="result.level"
          :data-code="result.code"
          data-testid="diag-verdict"
          role="status"
        >
          <Icon :name="result.level === 'ok' ? 'check' : 'info'" :size="22" />
          <strong>{{ result.text }}</strong>
        </div>
        <p v-else-if="loaded" class="alert alert-warning">
          Für diesen Teilnehmer gibt es noch keine Verbindungsdaten.
        </p>
        <dl v-if="current" class="network-list diag-list">
          <div>
            <dt>Signale gesendet</dt>
            <dd data-testid="diag-sent">
              {{ total(current.sent) }}<small>{{ signalLine(current.sent) }}</small>
            </dd>
          </div>
          <div>
            <dt>Signale empfangen</dt>
            <dd data-testid="diag-received">
              {{ total(current.received)
              }}<small
                >{{ signalLine(current.received)
                }}{{ current.rejected ? `; abgewiesen ${current.rejected}` : '' }}</small
              >
            </dd>
          </div>
          <div>
            <dt>Zählung des Servers</dt>
            <dd data-testid="diag-server">
              <small>{{ serverLine(current.server) }}</small>
            </dd>
          </div>
          <div>
            <dt>Eigene Kandidaten</dt>
            <dd>
              <small>{{ candidateLine(current.local) }}</small>
            </dd>
          </div>
          <div>
            <dt>Kandidaten der Gegenstelle</dt>
            <dd>
              <small
                >{{ candidateLine(current.remote)
                }}{{
                  current.remoteDiscarded ? `; verworfen ${current.remoteDiscarded}` : ''
                }}</small
              >
            </dd>
          </div>
          <div>
            <dt>Gewählter Weg</dt>
            <dd>
              <small>{{
                current.stats?.selected
                  ? `${candidateText(current.stats.selected.local)} ↔ ${candidateText(current.stats.selected.remote)}${current.stats.selected.rttMs !== undefined ? `, ${current.stats.selected.rttMs} ms` : ''}`
                  : 'noch keiner'
              }}</small>
            </dd>
          </div>
          <div v-if="current.stats">
            <dt>Übertragen</dt>
            <dd>
              <small
                >{{ Math.round(current.stats.bytesSent / 1024) }} KiB gesendet,
                {{ Math.round(current.stats.bytesReceived / 1024) }} KiB empfangen</small
              >
            </dd>
          </div>
          <div v-if="current.errors.length || current.iceRestarts || current.resets">
            <dt>Fehler und Neustarts</dt>
            <dd>
              <small
                >{{ current.errors.reduce((n, e) => n + e.count, 0) }} ICE-Fehler, ICE-Neustarts
                {{ current.iceRestarts }}, neue Verbindungen {{ current.resets }}</small
              >
            </dd>
          </div>
        </dl>
        <details v-if="current?.states.length" class="diag-details">
          <summary>Verlauf der Zustände</summary>
          <p class="diag-mono">{{ stateLine(current.states) }}</p>
        </details>
      </template>
      <template v-else>
        <p class="dialog-description">
          Diese Diagnose beschreibt deine Seite der Verbindungen. Wenn eine Verbindung nicht
          zustande kommt, kopieren beide Seiten ihre Diagnose und senden sie an die Organisation.
        </p>
        <ul v-if="!sfu && peers.length" class="diag-peers" data-testid="diag-peers">
          <li v-for="p in peers" :key="p.id">
            <button class="diag-peer" @click="emit('peer', p.id)">
              <span>{{ nameOf(p.id) }}</span
              ><small :data-level="verdict(p, urls).level">{{ verdict(p, urls).text }}</small>
            </button>
          </li>
        </ul>
      </template>
      <details class="diag-details" :open="!peer || copyFailed">
        <summary>Text, der kopiert wird</summary>
        <pre class="diag-report" data-testid="diag-report" tabindex="0">{{
          showAll ? allReport : report
        }}</pre>
      </details>
      <p class="form-hint">
        Ohne Namen, IP-Adressen, Schlüssel oder Einladungslink. Der Chat läuft über dieselben
        Verbindungen; sende die Diagnose deshalb per Mail oder Messenger.
      </p>
      <div class="dialog-actions diag-actions">
        <a class="button button-quiet" href="/test" target="_blank" rel="noopener"
          ><Icon name="signal" :size="16" />Verbindung testen</a
        ><button
          v-if="peer"
          class="button button-quiet"
          data-testid="diag-copy-all"
          @click="copy(true)"
        >
          Meine Diagnose kopieren</button
        ><button class="button button-primary" data-testid="diag-copy" @click="copy()">
          <Icon name="copy" :size="16" />{{
            peer ? 'Diagnose kopieren' : 'Meine Diagnose kopieren'
          }}
        </button>
      </div>
    </div>
  </Dialog>
</template>
<style scoped>
/* Only layout and the verdict colours; everything else comes from the shared tokens. */
.diag-verdict {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 14px 16px;
  border-radius: var(--radius);
  font-size: 14px;
  line-height: 1.5;
  color: var(--danger-text);
  background: var(--danger-soft);
  border: 1px solid rgba(255, 107, 138, 0.35);
}
.diag-verdict > svg {
  flex-shrink: 0;
}
.diag-verdict strong {
  color: var(--text);
  font-weight: 600;
}
.diag-verdict[data-level='ok'] {
  color: var(--success);
  background: var(--success-soft);
  border-color: rgba(74, 222, 128, 0.3);
}
.diag-verdict[data-level='info'] {
  color: var(--accent-text);
  background: var(--accent-soft);
  border-color: rgba(124, 140, 255, 0.35);
}
.diag-list {
  margin: 12px 0;
}
.diag-list dd {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
  min-width: 0;
}
.diag-list dd small {
  font-weight: 400;
  color: var(--text-muted);
  font-size: 12px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.diag-details {
  margin: 12px 0;
  font-size: 13px;
}
.diag-details summary {
  cursor: pointer;
  color: var(--accent-text);
  font-weight: 600;
  padding: 4px 0;
}
.diag-mono,
.diag-report {
  font-family: var(--font-mono);
  font-size: 11.5px;
  line-height: 1.55;
  color: var(--text-muted);
  overflow-wrap: anywhere;
}
.diag-report {
  margin: 8px 0 0;
  padding: 12px;
  max-height: 260px;
  overflow: auto;
  white-space: pre-wrap;
  background: var(--field);
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  user-select: text;
}
.diag-peers {
  list-style: none;
  padding: 0;
  margin: 0 0 8px;
}
.diag-peer {
  width: 100%;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 3px;
  padding: 11px 12px;
  margin: 0 0 6px;
  text-align: left;
  color: var(--text);
  background: var(--glass);
  border: 1px solid var(--glass-border);
  border-radius: var(--radius-sm);
  font: inherit;
  font-size: 14px;
  font-weight: 600;
  cursor: pointer;
}
.diag-peer:hover {
  background: var(--glass-hover);
}
.diag-peer small {
  font-weight: 400;
  font-size: 12.5px;
  line-height: 1.45;
  color: var(--danger-text);
}
.diag-peer small[data-level='ok'] {
  color: var(--success);
}
.diag-peer small[data-level='info'] {
  color: var(--accent-text);
}
.diag-actions {
  margin-top: 16px;
}
@media (max-width: 520px) {
  .diag-actions > * {
    width: 100%;
  }
  .diag-list > div {
    flex-direction: column;
    gap: 4px;
  }
  .diag-list dd {
    align-items: flex-start;
    text-align: left;
  }
}
</style>
