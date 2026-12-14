import { createApp, type Component } from 'vue';
import App from './App.vue';
import './style.css';

// The organiser pages exist only with ORGANIZER_AUTH=app. Without it /anmelden belongs to
// the reverse proxy's login and shows the start page, as before.
const page = location.pathname.replace(/\/+$/, '');
let accounts = page === '/verwaltung' || page === '/einrichten';
if (page === '/anmelden')
  try {
    accounts = (await (await fetch('/api/config')).json()).organizerAuth === true;
  } catch {
    accounts = false;
  }
// /test: the connection test, open to everybody (see TestApp.vue).
const root: Component =
  page === '/test'
    ? (await import('./TestApp.vue')).default
    : accounts
      ? (await import('./AccountApp.vue')).default
      : App;
createApp(root).mount('#app');
