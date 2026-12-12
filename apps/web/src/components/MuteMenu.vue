<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, useId } from 'vue';
import Icon from './Icon.vue';
// The microphone symbol of another participant. It opens a small menu: the host can ask
// that participant's device to switch its microphone off for everyone, and anyone can
// stop playing that participant's audio on this device only.
const props = defineProps<{
  name: string;
  microphoneOn: boolean;
  // Host only: offers "Für alle stummschalten".
  canMute?: boolean;
  localMuted?: boolean;
  size?: number;
}>();
const emit = defineEmits<{ mute: []; 'toggle-local': [] }>();
const open = ref(false);
const root = ref<HTMLElement>();
const trigger = ref<HTMLButtonElement>();
const menu = ref<HTMLElement>();
const position = ref<Record<string, string>>({});
const menuId = `mute-menu-${useId()}`;
const hostAction = computed(() => !!props.canMute && props.microphoneOn);
const localText = computed(() =>
  props.localMuted ? 'Für mich wieder hörbar machen' : 'Nur für mich stummschalten',
);
const label = computed(
  () =>
    `Ton von ${props.name}: Mikrofon ${props.microphoneOn ? 'an' : 'aus'}${
      props.localMuted ? ', für dich stummgeschaltet' : ''
    }`,
);
const title = computed(() =>
  hostAction.value
    ? 'Stummschalten: für alle (Gastgeber) oder nur für mich'
    : props.localMuted
      ? 'Für mich wieder hörbar machen'
      : 'Nur für mich stummschalten',
);
function items(): HTMLElement[] {
  return [...(menu.value?.querySelectorAll<HTMLElement>('[role="menuitem"]') || [])];
}
// The menu is fixed to the viewport so that small gallery tiles do not clip it.
function place() {
  const rect = trigger.value?.getBoundingClientRect();
  if (!rect) return;
  const below = rect.top < 160;
  position.value = {
    right: `${Math.max(8, window.innerWidth - rect.right)}px`,
    ...(below
      ? { top: `${rect.bottom + 6}px` }
      : { bottom: `${Math.max(8, window.innerHeight - rect.top + 6)}px` }),
  };
}
async function show(index = 0) {
  place();
  open.value = true;
  window.addEventListener('resize', close);
  window.addEventListener('scroll', close, true);
  await nextTick();
  const list = items();
  list[(index + list.length) % list.length]?.focus();
}
function close(returnFocus: boolean | Event = false) {
  if (!open.value) return;
  open.value = false;
  window.removeEventListener('resize', close);
  window.removeEventListener('scroll', close, true);
  if (returnFocus === true) trigger.value?.focus();
}
function toggle() {
  if (open.value) close(true);
  else void show();
}
function move(event: KeyboardEvent) {
  const list = items();
  const current = list.indexOf(document.activeElement as HTMLElement);
  const next =
    event.key === 'ArrowDown'
      ? current + 1
      : event.key === 'ArrowUp'
        ? current - 1
        : event.key === 'Home'
          ? 0
          : event.key === 'End'
            ? list.length - 1
            : undefined;
  if (next === undefined) {
    if (event.key === 'Tab') close();
    return;
  }
  event.preventDefault();
  list[(next + list.length) % list.length]?.focus();
}
function focusOut(event: FocusEvent) {
  if (!root.value?.contains(event.relatedTarget as Node | null)) close();
}
function choose(action: 'mute' | 'toggle-local') {
  close(true);
  if (action === 'mute') emit('mute');
  else emit('toggle-local');
}
onBeforeUnmount(() => close());
</script>
<template>
  <span
    ref="root"
    class="mute-menu"
    :class="{ open }"
    @keydown.esc.stop.prevent="close(true)"
    @focusout="focusOut"
  >
    <button
      ref="trigger"
      type="button"
      class="tile-mic mute-trigger"
      :class="{ muted: !microphoneOn, 'local-muted': localMuted }"
      aria-haspopup="menu"
      :aria-expanded="open"
      :aria-controls="open ? menuId : undefined"
      :aria-label="label"
      :title="title"
      data-testid="mute-trigger"
      @click="toggle"
      @keydown.down.prevent="show(0)"
      @keydown.up.prevent="show(-1)"
    >
      <Icon :name="microphoneOn ? 'mic' : 'mic-off'" :size="size || 15" /><Icon
        v-if="localMuted"
        name="speaker-off"
        :size="size || 15"
      />
    </button>
    <span
      v-if="open"
      :id="menuId"
      ref="menu"
      class="mute-menu-list"
      role="menu"
      :aria-label="`Ton von ${name}`"
      :style="position"
      @keydown="move"
    >
      <button
        v-if="hostAction"
        type="button"
        role="menuitem"
        class="mute-item mute-item-host"
        title="Für alle stummschalten (Gastgeber)"
        aria-label="Für alle stummschalten (Gastgeber)"
        data-testid="mute-for-all"
        @click="choose('mute')"
      >
        <Icon name="mic-off" :size="16" /><span
          >Für alle stummschalten<small
            >Gastgeber · {{ name }} kann es wieder einschalten</small
          ></span
        >
      </button>
      <button
        type="button"
        role="menuitem"
        class="mute-item"
        :title="localText"
        :aria-label="localText"
        data-testid="mute-local"
        @click="choose('toggle-local')"
      >
        <Icon :name="localMuted ? 'speaker' : 'speaker-off'" :size="16" /><span
          >{{ localText
          }}<small>{{
            localMuted
              ? `Du hörst ${name} wieder.`
              : 'Nur auf diesem Gerät, die anderen hören weiter.'
          }}</small></span
        >
      </button>
    </span>
  </span>
</template>
