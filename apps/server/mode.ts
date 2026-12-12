// ORGANIZER_AUTH decides who checks room creation: `off` (default) leaves it to the
// reverse proxy as before, `app` enables the organiser management in the app. A typo
// must not silently leave room creation open, so other values stop the start.
export type OrganizerAuthMode = 'off' | 'app';
export function organizerAuthMode(value: string | undefined): OrganizerAuthMode {
  const mode = (value ?? '').trim();
  if (mode === '' || mode === 'off') return 'off';
  if (mode === 'app') return 'app';
  throw new Error("ORGANIZER_AUTH muss 'off' (Voreinstellung) oder 'app' sein.");
}
