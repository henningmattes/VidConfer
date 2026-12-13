<script setup lang="ts">
// Room creation: P2P or the server mode, only offered when the operator enables the
// server mode (MEDIA_MODES). Without it nothing is shown and rooms stay P2P as before.
import { onMounted, ref } from 'vue';
import type { MediaMode } from '../../../../packages/protocol/index.ts';
const mode = defineModel<MediaMode>({ required: true });
const offered = ref<MediaMode[]>(['p2p']);
onMounted(async () => {
  try {
    const config = await (await fetch('/api/config')).json();
    if (Array.isArray(config.mediaModes) && config.mediaModes.length)
      offered.value = config.mediaModes.filter((m: unknown) => m === 'p2p' || m === 'sfu');
  } catch {
    /* Without an answer only P2P is offered. */
  }
  if (!offered.value.includes(mode.value)) mode.value = offered.value[0] ?? 'p2p';
});
</script>
<template>
  <fieldset v-if="offered.includes('sfu')" class="media-mode-choice" data-testid="media-mode">
    <legend>Übertragung</legend>
    <label v-if="offered.includes('p2p')" class="checkbox-field" for="media-p2p"
      ><input id="media-p2p" v-model="mode" type="radio" value="p2p" name="media-mode" /><span
        >Direkt zwischen den Geräten</span
      ></label
    >
    <label class="checkbox-field" for="media-sfu"
      ><input id="media-sfu" v-model="mode" type="radio" value="sfu" name="media-mode" /><span
        >Über den Server, Ende-zu-Ende-verschlüsselt</span
      ></label
    >
    <p class="form-hint">
      {{
        mode === 'sfu'
          ? 'Teilnehmer sehen die IP-Adressen der anderen nicht und laden ihr Video nur einmal hoch. Der Server leitet nur verschlüsselte Medien weiter.'
          : 'Jedes Gerät verbindet sich direkt mit allen anderen; dabei können Teilnehmer die IP-Adressen der anderen sehen.'
      }}
    </p>
  </fieldset>
</template>
<style scoped>
/* Only layout; colours and type come from the shared tokens in styles/base.css. */
.media-mode-choice {
  margin: 14px 0 0;
  padding: 0;
  border: 0;
  display: grid;
  gap: 10px;
}
.media-mode-choice .checkbox-field {
  margin: 0;
}
.media-mode-choice legend {
  padding: 0;
  margin-bottom: 7px;
  font-size: 12px;
  color: var(--text-muted);
}
.media-mode-choice .form-hint {
  margin: 0;
}
</style>
