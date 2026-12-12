<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import Icon from './Icon.vue';
import MuteMenu from './MuteMenu.vue';
const props = withDefaults(
  defineProps<{
    stream?: MediaStream;
    name: string;
    self?: boolean;
    cameraOn?: boolean;
    microphoneOn?: boolean;
    status?: string;
    kind?: string;
    compact?: boolean;
    // Another participant's tile offers the mute menu; the host may also mute for all.
    muteMenu?: boolean;
    canMute?: boolean;
    localMuted?: boolean;
  }>(),
  { status: 'connected', kind: 'camera', cameraOn: true },
);
defineEmits<{ expand: []; stop: []; mute: []; 'toggle-local': [] }>();
const video = ref<HTMLVideoElement>();
const initials = computed(() =>
  props.name
    .split(/\s+/)
    .slice(0, 2)
    .map((s) => s[0])
    .join('')
    .toUpperCase(),
);
watch(
  [video, () => props.stream],
  async ([element, stream]) => {
    if (element && element.srcObject !== (stream || null)) {
      element.srcObject = stream || null;
      if (stream)
        try {
          await element.play();
        } catch {
          /* Muted video can be resumed by the next interaction. */
        }
    }
  },
  { flush: 'post' },
);
</script>
<template>
  <article
    class="video-tile"
    :class="{
      'is-self': self,
      'is-speaking': microphoneOn,
      'is-screen': kind === 'screen',
      compact,
    }"
    :data-kind="kind"
    :data-camera-on="cameraOn"
    :data-microphone-on="microphoneOn"
    :data-local-muted="localMuted || undefined"
    :data-status="status"
  >
    <video
      v-if="stream"
      v-show="cameraOn || kind === 'screen'"
      ref="video"
      autoplay
      playsinline
      muted
      :class="{ mirrored: self && kind === 'camera' }"
      :aria-label="`${kind === 'screen' ? 'Freigabe' : 'Kamera'} von ${name}`"
    />
    <div v-if="!cameraOn || !stream" class="avatar-space">
      <span class="avatar">{{ initials }}</span
      ><span v-if="status !== 'connected'" class="tile-connection">{{
        status === 'failed'
          ? 'Nicht erreichbar'
          : status === 'disconnected'
            ? 'Verbindung unterbrochen'
            : status === 'authenticating'
              ? 'Wird geprüft …'
              : 'Verbindet …'
      }}</span>
    </div>
    <div class="tile-top">
      <span v-if="self && kind === 'camera'" class="tile-self">Du</span
      ><span
        v-if="status === 'connected' && !self"
        class="tile-secure"
        title="Gegenstelle authentifiziert und direkt verschlüsselt verbunden"
        ><Icon name="shield" :size="13" /></span
      ><button class="tile-expand" :aria-label="`${name} vergrößern`" @click="$emit('expand')">
        <Icon name="expand" :size="16" />
      </button>
    </div>
    <div class="tile-bottom">
      <span class="tile-name">{{ name }}<span v-if="self && kind === 'camera'"> (Du)</span></span
      ><button v-if="self && kind === 'screen'" class="tile-stop" @click="$emit('stop')">
        Beenden</button
      ><MuteMenu
        v-else-if="muteMenu && !self && kind === 'camera'"
        :name="name"
        :microphone-on="microphoneOn"
        :can-mute="canMute"
        :local-muted="localMuted"
        @mute="$emit('mute')"
        @toggle-local="$emit('toggle-local')"
      /><span v-else class="tile-mic" :class="{ muted: !microphoneOn }"
        ><Icon :name="microphoneOn ? 'mic' : 'mic-off'" :size="15"
      /></span>
    </div>
  </article>
</template>
