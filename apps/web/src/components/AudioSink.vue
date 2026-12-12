<script setup lang="ts">
import { ref, watch } from 'vue';
// `muted` silences this participant on this device only ("Nur für mich stummschalten").
const props = defineProps<{ stream: MediaStream; peer?: string; muted?: boolean }>();
const emit = defineEmits<{ blocked: [] }>();
const element = ref<HTMLAudioElement>();
watch(
  [element, () => props.muted],
  ([audio, muted]) => {
    if (audio) audio.muted = !!muted;
  },
  { flush: 'post' },
);
watch(
  [element, () => props.stream],
  async ([audio, stream]) => {
    if (audio && audio.srcObject !== stream) {
      audio.srcObject = stream;
      try {
        await audio.play();
      } catch {
        emit('blocked');
      }
    }
  },
  { flush: 'post' },
);
</script>
<template><audio ref="element" autoplay :data-peer-id="peer" /></template>
