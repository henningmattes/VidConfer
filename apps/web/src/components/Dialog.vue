<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';
import Icon from './Icon.vue';
defineProps<{ title: string; wide?: boolean }>();
const emit = defineEmits<{ close: [] }>();
const element = ref<HTMLDialogElement>();
const previousFocus = document.activeElement;
onMounted(() => element.value?.showModal());
onBeforeUnmount(() => {
  element.value?.close();
  if (previousFocus instanceof HTMLElement) previousFocus.focus();
});
</script>
<template>
  <dialog
    ref="element"
    class="dialog"
    :class="{ wide }"
    aria-modal="true"
    aria-labelledby="dialog-title"
    @cancel.prevent="emit('close')"
    @click="
      (event) => {
        if (event.target === element) emit('close');
      }
    "
  >
    <div class="dialog-content">
      <header>
        <h2 id="dialog-title">{{ title }}</h2>
        <button class="icon-button" aria-label="Schließen" @click="emit('close')">
          <Icon name="close" />
        </button>
      </header>
      <slot />
    </div>
  </dialog>
</template>
