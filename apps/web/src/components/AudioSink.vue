<script setup lang="ts">
import { ref, watch } from 'vue';
const props = defineProps<{ stream: MediaStream }>();
const emit = defineEmits<{ blocked: [] }>();
const element = ref<HTMLAudioElement>();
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
<template><audio ref="element" autoplay /></template>
