<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue';
import Icon from './Icon.vue';
import type { Conference } from '../conference.ts';
import type { BoardChange, Stroke } from '../whiteboard.ts';
import type { WhiteboardMode } from '../../../../packages/protocol/index.ts';
import {
  WHITEBOARD_ASPECT,
  WHITEBOARD_COLORS,
  WHITEBOARD_SCALE,
  WHITEBOARD_WIDTHS,
} from '../../../../packages/protocol/whiteboard.ts';

const props = defineProps<{ conference: Conference }>();
const emit = defineEmits<{ close: []; clear: [] }>();
const state = props.conference.state;
const board = props.conference.board;
const tool = ref<'pen' | 'eraser'>('pen');
const color = ref(0);
const width = ref(0);
const surface = ref<HTMLElement>();
const canvas = ref<HTMLCanvasElement>();
const penButton = ref<HTMLButtonElement>();
const exportButton = ref<HTMLButtonElement>();
const modes: { value: WhiteboardMode; label: string }[] = [
  { value: 'all', label: 'Alle' },
  { value: 'host', label: 'Nur Gastgeber' },
  { value: 'off', label: 'Aus' },
];
const canDraw = computed(
  () =>
    state.authenticated &&
    (state.whiteboardMode === 'all' || (state.whiteboardMode === 'host' && state.host)),
);
const hint = computed(() =>
  state.whiteboardMode === 'off'
    ? state.host
      ? 'Das Whiteboard ist ausgeschaltet. Niemand kann zeichnen; Gäste können es nicht öffnen.'
      : 'Der Gastgeber hat das Whiteboard ausgeschaltet.'
    : state.whiteboardMode === 'host' && !state.host
      ? 'Nur der Gastgeber kann gerade zeichnen. Du siehst zu.'
      : state.whiteboardFull
        ? 'Das Whiteboard ist voll. Entferne eigene Striche, oder der Gastgeber löscht alles.'
        : state.whiteboardLoading
          ? 'Das aktuelle Whiteboard wird von den anderen geladen …'
          : tool.value === 'eraser'
            ? 'Radierer: Tippe oder fahre über einen deiner Striche, um ihn zu entfernen.'
            : 'Zeichne mit Maus, Stift oder Finger. Alle Verbundenen sehen es direkt.',
);
const description = computed(() => {
  const count = state.whiteboardStrokes;
  const own = state.whiteboardOwn;
  return `Gemeinsames Whiteboard, ${count ? `${count} ${count === 1 ? 'Strich' : 'Striche'}` : 'leer'}${
    own ? `, davon ${own} von dir` : ''
  }`;
});

// Painting. The board is a white 16:9 surface; coordinates scale with the canvas.
function paint(ctx: CanvasRenderingContext2D, stroke: Stroke, w: number, h: number, from = 0) {
  const p = stroke.points;
  // At least two device pixels: a thinner line is spread over two pixel rows by
  // antialiasing and shows only as a pale tint of its colour.
  const line = Math.max(2, (WHITEBOARD_WIDTHS[stroke.width].value / WHITEBOARD_SCALE) * w);
  const x = (i: number) => (p[i] / WHITEBOARD_SCALE) * w;
  const y = (i: number) => (p[i + 1] / WHITEBOARD_SCALE) * h;
  ctx.strokeStyle = ctx.fillStyle = WHITEBOARD_COLORS[stroke.color].value;
  ctx.lineWidth = line;
  if (p.length === 2) {
    ctx.beginPath();
    ctx.arc(x(0), y(0), line / 2, 0, Math.PI * 2);
    ctx.fill();
    return;
  }
  const start = Math.max(0, from - 2);
  ctx.beginPath();
  ctx.moveTo(x(start), y(start));
  for (let i = start + 2; i < p.length; i += 2) ctx.lineTo(x(i), y(i));
  ctx.stroke();
}
function paintAll(ctx: CanvasRenderingContext2D, w: number, h: number) {
  ctx.fillStyle = '#ffffff';
  ctx.fillRect(0, 0, w, h);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  for (const stroke of board.strokes.values()) paint(ctx, stroke, w, h);
}
let redrawAll = true;
const pending: { stroke: Stroke; from: number }[] = [];
let frame = 0;
let fallback: ReturnType<typeof setTimeout> | undefined;
function schedule() {
  if (frame || fallback) return;
  frame = requestAnimationFrame(render);
  // Animation frames pause in background tabs; the board still catches up.
  fallback = setTimeout(render, 150);
}
function render() {
  cancelAnimationFrame(frame);
  clearTimeout(fallback);
  frame = 0;
  fallback = undefined;
  const c = canvas.value;
  const ctx = c?.getContext('2d');
  if (!c || !ctx) return;
  if (redrawAll) {
    redrawAll = false;
    pending.length = 0;
    paintAll(ctx, c.width, c.height);
    return;
  }
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  for (const { stroke, from } of pending.splice(0))
    if (board.strokes.get(stroke.key) === stroke) paint(ctx, stroke, c.width, c.height, from);
}
function changed(change: BoardChange) {
  if (change.kind === 'reset') redrawAll = true;
  else if (!redrawAll)
    pending.push({ stroke: change.stroke, from: change.kind === 'append' ? change.from : 0 });
  schedule();
}
function resize() {
  const s = surface.value;
  const c = canvas.value;
  if (!s || !c) return;
  const w = Math.max(1, Math.floor(Math.min(s.clientWidth, s.clientHeight * WHITEBOARD_ASPECT)));
  const h = Math.max(1, Math.floor(w / WHITEBOARD_ASPECT));
  c.style.width = `${w}px`;
  c.style.height = `${h}px`;
  const ratio = Math.min(2, window.devicePixelRatio || 1);
  const pw = Math.round(w * ratio);
  const ph = Math.round(h * ratio);
  if (c.width !== pw || c.height !== ph) {
    c.width = pw;
    c.height = ph;
    redrawAll = true;
    schedule();
  }
}

// Drawing with mouse, pen or finger; one pointer at a time.
let pointer: number | undefined;
function point(event: PointerEvent) {
  const rect = canvas.value!.getBoundingClientRect();
  return [
    ((event.clientX - rect.left) / rect.width) * WHITEBOARD_SCALE,
    ((event.clientY - rect.top) / rect.height) * WHITEBOARD_SCALE,
  ] as const;
}
function down(event: PointerEvent) {
  if (pointer !== undefined || !canDraw.value) return;
  if (event.pointerType === 'mouse' && event.button !== 0) return;
  event.preventDefault();
  const [x, y] = point(event);
  if (tool.value === 'pen') {
    if (!props.conference.beginStroke(color.value, width.value, x, y)) return;
  } else props.conference.eraseAt(x, y);
  pointer = event.pointerId;
  try {
    canvas.value?.setPointerCapture(event.pointerId);
  } catch {
    /* Capture is a convenience; drawing works without it. */
  }
}
function move(event: PointerEvent) {
  if (event.pointerId !== pointer) return;
  if (tool.value === 'eraser') {
    const [x, y] = point(event);
    props.conference.eraseAt(x, y);
    return;
  }
  const events = event.getCoalescedEvents?.() ?? [];
  for (const e of events.length ? events : [event]) {
    const [x, y] = point(e);
    props.conference.extendStroke(x, y);
  }
}
function up(event: PointerEvent) {
  if (event.pointerId !== pointer) return;
  pointer = undefined;
  props.conference.endStroke();
}
function keydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.stopPropagation();
    emit('close');
  } else if (
    (event.ctrlKey || event.metaKey) &&
    !event.shiftKey &&
    !event.altKey &&
    event.key.toLowerCase() === 'z'
  ) {
    event.preventDefault();
    props.conference.undoStroke();
  }
}
function selectColor(index: number) {
  color.value = index;
  tool.value = 'pen';
}
function selectWidth(index: number) {
  width.value = index;
  tool.value = 'pen';
}

// The export contains only the board, on white, in full HD.
async function exportPng() {
  const c = document.createElement('canvas');
  c.width = 1920;
  c.height = 1080;
  const ctx = c.getContext('2d');
  if (!ctx) return;
  paintAll(ctx, c.width, c.height);
  const blob = await new Promise<Blob | null>((resolve) => c.toBlob(resolve, 'image/png'));
  if (!blob) {
    props.conference.notify('Das Bild konnte nicht erstellt werden.');
    return;
  }
  const d = new Date();
  const two = (n: number) => String(n).padStart(2, '0');
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = `whiteboard-${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}-${two(d.getHours())}${two(d.getMinutes())}.png`;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

let observer: ResizeObserver | undefined;
let unsubscribe: (() => void) | undefined;
onMounted(async () => {
  unsubscribe = props.conference.board.subscribe(changed);
  observer = new ResizeObserver(resize);
  if (surface.value) observer.observe(surface.value);
  resize();
  redrawAll = true;
  schedule();
  await nextTick();
  (canDraw.value ? penButton.value : exportButton.value)?.focus();
});
onBeforeUnmount(() => {
  props.conference.endStroke();
  unsubscribe?.();
  observer?.disconnect();
  cancelAnimationFrame(frame);
  clearTimeout(fallback);
});
</script>

<template>
  <section
    id="whiteboard"
    class="whiteboard"
    aria-labelledby="whiteboard-title"
    data-testid="whiteboard"
    @keydown="keydown"
  >
    <header class="whiteboard-head">
      <h2 id="whiteboard-title"><Icon name="whiteboard" :size="15" />Whiteboard</h2>
      <p class="whiteboard-hint" data-testid="whiteboard-hint">{{ hint }}</p>
      <button
        class="icon-button whiteboard-close"
        type="button"
        aria-label="Whiteboard schließen"
        title="Schließen (Escape)"
        @click="emit('close')"
      >
        <Icon name="close" :size="16" />
      </button>
    </header>
    <div class="whiteboard-tools">
      <div class="whiteboard-group" role="group" aria-label="Werkzeug">
        <button
          ref="penButton"
          type="button"
          class="whiteboard-tool"
          :aria-pressed="tool === 'pen'"
          :disabled="!canDraw"
          @click="tool = 'pen'"
        >
          <Icon name="pen" :size="15" /><span>Stift</span></button
        ><button
          type="button"
          class="whiteboard-tool"
          :aria-pressed="tool === 'eraser'"
          :disabled="!canDraw"
          title="Entfernt eigene Striche"
          @click="tool = 'eraser'"
        >
          <Icon name="eraser" :size="15" /><span>Radierer</span>
        </button>
      </div>
      <fieldset class="whiteboard-colors" :disabled="!canDraw">
        <legend class="sr-only">Farbe</legend>
        <label v-for="(option, index) in WHITEBOARD_COLORS" :key="option.value" :title="option.name"
          ><input
            type="radio"
            name="whiteboard-color"
            :value="index"
            :checked="color === index"
            @change="selectColor(index)"
          /><span class="whiteboard-swatch" :style="{ background: option.value }" /><span
            class="sr-only"
            >{{ option.name }}</span
          ></label
        >
      </fieldset>
      <fieldset class="whiteboard-widths" :disabled="!canDraw">
        <legend class="sr-only">Strichstärke</legend>
        <label v-for="(option, index) in WHITEBOARD_WIDTHS" :key="option.value"
          ><input
            type="radio"
            name="whiteboard-width"
            :value="index"
            :checked="width === index"
            @change="selectWidth(index)"
          /><span>{{ option.name }}</span></label
        >
      </fieldset>
      <div class="whiteboard-group" role="group" aria-label="Aktionen">
        <button
          type="button"
          class="whiteboard-tool"
          :disabled="!canDraw || !state.whiteboardOwn"
          title="Deinen letzten Strich entfernen (Strg+Z)"
          @click="conference.undoStroke()"
        >
          <Icon name="undo" :size="15" /><span>Rückgängig</span></button
        ><button ref="exportButton" type="button" class="whiteboard-tool" @click="exportPng">
          <Icon name="download" :size="15" /><span>Als PNG exportieren</span></button
        ><button
          v-if="state.host"
          type="button"
          class="whiteboard-tool whiteboard-clear"
          @click="emit('clear')"
        >
          <Icon name="trash" :size="15" /><span>Alles löschen</span>
        </button>
      </div>
      <fieldset v-if="state.host" class="whiteboard-mode">
        <legend>Wer darf zeichnen?</legend>
        <div class="chat-mode-options">
          <label v-for="option in modes" :key="option.value"
            ><input
              type="radio"
              name="whiteboard-mode"
              :value="option.value"
              :checked="state.whiteboardMode === option.value"
              @change="conference.setWhiteboardMode(option.value)"
            /><span>{{ option.label }}</span></label
          >
        </div>
      </fieldset>
    </div>
    <div ref="surface" class="whiteboard-surface">
      <canvas
        ref="canvas"
        role="img"
        :aria-label="description"
        aria-describedby="whiteboard-help"
        data-testid="whiteboard-canvas"
        :data-strokes="state.whiteboardStrokes"
        :data-own-strokes="state.whiteboardOwn"
        :class="{ drawable: canDraw, erasing: canDraw && tool === 'eraser' }"
        @pointerdown="down"
        @pointermove="move"
        @pointerup="up"
        @pointercancel="up"
        @lostpointercapture="up"
      />
    </div>
    <p id="whiteboard-help" class="sr-only">
      Die Zeichenfläche lässt sich mit Maus, Stift oder Finger bedienen; ihr Inhalt ist nur als Bild
      verfügbar. Striche gehen verschlüsselt direkt an die verbundenen Teilnehmer und werden nicht
      gespeichert. Strg+Z entfernt deinen letzten Strich, Escape schließt das Whiteboard.
    </p>
  </section>
</template>
