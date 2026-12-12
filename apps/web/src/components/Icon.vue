<script setup lang="ts">
withDefaults(defineProps<{ name: string; size?: number }>(), { size: 20 });
const paths: Record<string, string> = {
  video: 'M15 10l5-3v10l-5-3M4 6h8a3 3 0 013 3v6a3 3 0 01-3 3H4a2 2 0 01-2-2V8a2 2 0 012-2z',
  'video-off':
    'M2 2l20 20M15 10l5-3v10l-5-3M4 6H3a1 1 0 00-1 1v10a1 1 0 001 1h11M8 6h4a3 3 0 013 3v2',
  mic: 'M12 3a3 3 0 00-3 3v6a3 3 0 006 0V6a3 3 0 00-3-3zM5 10v2a7 7 0 0014 0v-2M12 19v3M8 22h8',
  'mic-off':
    'M2 2l20 20M9 9v3a3 3 0 005.2 2M15 9V6a3 3 0 00-5.5-1.7M5 10v2a7 7 0 0011.8 5.1M19 10v2a7 7 0 01-.3 2M12 19v3M8 22h8',
  shield: 'M12 2l8 3v6c0 5-4 8-8 11-4-3-8-6-8-11V5l8-3zM8 12l3 3 5-6',
  lock: 'M6 10h12a2 2 0 012 2v7a2 2 0 01-2 2H6a2 2 0 01-2-2v-7a2 2 0 012-2zM8 10V6a4 4 0 018 0v4M12 14v3',
  link: 'M10 13a5 5 0 007 .3l3-3a5 5 0 00-7-7l-2 2M14 11a5 5 0 00-7-.3l-3 3a5 5 0 007 7l2-2',
  plus: 'M12 5v14M5 12h14',
  arrow: 'M5 12h14M13 6l6 6-6 6',
  close: 'M6 6l12 12M18 6L6 18',
  users:
    'M16 21v-2a4 4 0 00-4-4H5a4 4 0 00-4 4v2M17 4a4 4 0 010 8M23 21v-2a4 4 0 00-3-3.9M8.5 3a4 4 0 110 8 4 4 0 010-8z',
  screen: 'M3 3h18v13H3zM8 21h8M12 16v5M8 9l4-4 4 4M12 5v7',
  settings:
    'M18.7 10.2l2.4.4v2.8l-2.4.4-.7 1.6 1.4 2-2 2-1.9-1.4-1.7.7-.4 2.4h-2.8l-.4-2.4-1.6-.7-2 1.4-2-2 1.4-2-.7-1.6-2.4-.4v-2.8l2.4-.4.7-1.7-1.4-1.9 2-2 1.9 1.4 1.7-.7.4-2.4h2.8l.4 2.4 1.7.7 1.9-1.4 2 2-1.4 1.9zM12 9a3 3 0 110 6 3 3 0 010-6z',
  leave: 'M4 14c4-4 12-4 16 0v4l-5-1v-3H9v3l-5 1v-4z',
  copy: 'M8 8h13v13H8zM16 5V2H2v14h3',
  check: 'M5 12l4 4L20 5',
  chevron: 'M8 5l7 7-7 7',
  clock: 'M12 3a9 9 0 110 18 9 9 0 010-18zM12 7v5l4 2',
  expand: 'M8 3H3v5M16 3h5v5M3 16v5h5M21 16v5h-5',
  image: 'M3 3h18v18H3zM3 16l6-6 6 6 3-3 3 3M16 6h.01',
  info: 'M12 3a9 9 0 110 18 9 9 0 010-18zM12 11v6M12 7h.01',
  refresh: 'M20 7v5h-5M4 17v-5h5M6 5a8 8 0 0113 4M18 19A8 8 0 015 15',
  download: 'M12 3v12M7 10l5 5 5-5M3 15v6h18v-6',
  signal: 'M4 20v-3M9 20v-7M14 20V9M19 20V4',
  eye: 'M2 12c5-9 15-9 20 0-5 9-15 9-20 0zM12 9a3 3 0 110 6 3 3 0 010-6z',
  globe: 'M12 2a10 10 0 110 20 10 10 0 010-20zM2 12h20M12 2c-5 5-5 15 0 20 5-5 5-15 0-20',
  more: 'M5 12h.01M12 12h.01M19 12h.01',
  chat: 'M21 12a8 8 0 01-11.6 7.1L3 21l1.9-6.4A8 8 0 1121 12zM8 12h.01M12 12h.01M16 12h.01',
  send: 'M22 2L11 13M22 2l-7 20-4-9-9-4 20-7z',
  trash: 'M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3',
  whiteboard: 'M3 4h18v12H3zM12 16v3M8 21l4-2 4 2M7 12l3-3 2 2 4-4',
  pen: 'M4 20l1-4L16 5l3 3L8 19l-4 1zM14 7l3 3',
  eraser: 'M8 20h12M4 15l9-10 7 7-8 8H8l-4-5zM9 9l7 7',
  undo: 'M9 14L4 9l5-5M4 9h10a6 6 0 010 12h-3',
  speaker: 'M4 9h4l5-4v14l-5-4H4zM16.5 8.5a5 5 0 010 7M19 6a8.5 8.5 0 010 12',
  'speaker-off': 'M4 9h4l5-4v14l-5-4H4zM17 9l5 6M22 9l-5 6',
};
</script>
<template>
  <svg
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.7"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path :d="paths[name] || paths.info" />
  </svg>
</template>
