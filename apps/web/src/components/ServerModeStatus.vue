<script setup lang="ts">
// Connection dialog: how media travel in this room and, in the server mode, the state of
// the connection to the SFU and of the end-to-end keys. The host may switch the mode when
// the server offers both.
import { computed } from 'vue';
import type { Conference } from '../conference.ts';
const props = defineProps<{ conference: Conference }>();
const state = props.conference.state;
const SFU_TEXT: Record<string, string> = {
  connecting: 'Verbindung zum Server wird aufgebaut …',
  connected: 'Über den Server verbunden',
  reconnecting: 'Verbindung zum Server wird erneuert …',
  unavailable: 'Der Server ist gerade nicht erreichbar.',
  full: 'Der Servermodus ist gerade ausgelastet. Ein neuer Versuch folgt.',
  stopped: 'Nicht mit dem Server verbunden',
};
const sfuText = computed(() => (state.sfu ? SFU_TEXT[state.sfu.state] : SFU_TEXT.connecting));
const keyText = computed(() =>
  state.sfu?.epoch
    ? `Schlüssel vom Gastgeber für ${state.sfu.members} Teilnehmer`
    : state.hostOnline
      ? 'Warte auf den Schlüssel vom Gastgeber …'
      : 'Ohne Gastgeber gibt es keinen neuen Schlüssel.',
);
const canSwitch = computed(() => state.host && props.conference.sfuOffered);
</script>
<template>
  <section class="media-route" data-testid="media-route" :data-mode="state.mediaMode">
    <dl class="network-list">
      <div>
        <dt>Übertragung</dt>
        <dd data-testid="media-route-mode">
          {{
            state.mediaMode === 'sfu'
              ? 'Über Server, Ende-zu-Ende-verschlüsselt (SFrame)'
              : 'Direkt zwischen den Geräten'
          }}
        </dd>
      </div>
      <template v-if="state.mediaMode === 'sfu'">
        <div>
          <dt>Server</dt>
          <dd data-testid="media-route-sfu" :data-state="state.sfu?.state">{{ sfuText }}</dd>
        </div>
        <div>
          <dt>Medienschlüssel</dt>
          <dd data-testid="media-route-keys">{{ keyText }}</dd>
        </div>
      </template>
    </dl>
    <p v-if="state.mediaMode === 'sfu'" class="form-hint">
      Der Server leitet nur verschlüsselte Medien weiter und sieht keine Inhalte, wohl aber, wer
      wann wie viel sendet. Teilnehmer sehen die IP-Adressen der anderen nicht.
    </p>
    <button
      v-if="canSwitch"
      class="button button-quiet button-full"
      data-testid="media-route-switch"
      @click="conference.setMediaMode(state.mediaMode === 'sfu' ? 'p2p' : 'sfu')"
    >
      {{
        state.mediaMode === 'sfu'
          ? 'Auf direkte Verbindungen umstellen'
          : 'Über den Server übertragen (Ende-zu-Ende-verschlüsselt)'
      }}
    </button>
  </section>
</template>
<style scoped>
/* Only layout; colours and type come from the shared tokens in styles/base.css. */
.media-route {
  margin-bottom: 14px;
  padding-bottom: 14px;
  border-bottom: 1px solid var(--line);
}
.media-route .button {
  margin-top: 8px;
}
</style>
