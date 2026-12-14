// Results of the connection test (/test) and what they mean for a conference. Pure: the
// browser-side probes live in probes.ts, the copied text report in report.ts. Every string
// built here may end up in that report, so none of them contains an address, a device
// label or anything else that identifies the participant.
import {
  countCandidates,
  summarizeCandidates,
  type CandidateCount,
  type CandidateInfo,
  type CandidateSummary,
  type TurnTransport,
  type TurnUrl,
} from './candidates.ts';

export type Status = 'pending' | 'running' | 'ok' | 'warn' | 'fail' | 'skip';
export const STATUS_LABEL: Record<Status, string> = {
  pending: 'Wartet',
  running: 'Läuft …',
  ok: 'In Ordnung',
  warn: 'Hinweis',
  fail: 'Fehlgeschlagen',
  skip: 'Nicht geprüft',
};

export interface SupportResult {
  peerConnection: boolean;
  getUserMedia: boolean;
  webCrypto: boolean;
  // Encoded-frame access, needed for the end-to-end encryption of the server mode.
  encodedTransform: 'script' | 'streams' | 'none';
  secureContext: boolean;
  // Whether the browser reports ICE errors at all (needed for the relay check).
  iceErrorEvent: boolean;
}
export interface ServerResult {
  reachable: boolean;
  version?: string;
  stunServers: number;
  turn: TurnUrl[];
  serverMode: boolean;
}
export type DeviceOutcome = 'ok' | 'denied' | 'missing' | 'busy' | 'error';
export interface MediaResult {
  cameras: number;
  microphones: number;
  speakers: number;
  camera: DeviceOutcome;
  microphone: DeviceOutcome;
  // Whether the level meter has seen sound from the microphone.
  signal: boolean;
}
export interface StunResult {
  candidates: CandidateInfo[];
  timedOut: boolean;
}
export type TurnOutcome = 'reachable' | 'unreachable' | 'untestable';
export interface TurnProbeResult {
  transport: TurnTransport;
  port: number;
  outcome: TurnOutcome;
  // ICE error codes the browser reported: STUN error responses (300–699) or its own
  // network errors (700–799).
  codes: number[];
  timedOut: boolean;
}
export interface LoopbackResult {
  ok: boolean;
  ms: number;
}

// undefined: not run yet; 'running': in progress.
export interface Results {
  support?: SupportResult;
  server?: ServerResult | 'running';
  media?: MediaResult | 'running';
  stun?: StunResult | 'running';
  turn?: TurnProbeResult[] | 'running';
  loopback?: LoopbackResult | 'running';
}

export interface Assessment {
  status: Status;
  // What the result means for a conference, in one or two sentences.
  text: string;
  // Facts for the details list and the report; anonymous by construction.
  details: string[];
}

export const TRANSPORT_LABEL: Record<TurnTransport, string> = {
  udp: 'UDP',
  tcp: 'TCP',
  tls: 'TLS',
};
const yes = (value: boolean) => (value ? 'ja' : 'nein');
const running = (text = 'Die Prüfung läuft …'): Assessment => ({
  status: 'running',
  text,
  details: [],
});
const pending = (text = 'Wartet auf die vorherigen Prüfungen.'): Assessment => ({
  status: 'pending',
  text,
  details: [],
});

export function assessSupport(s: SupportResult | undefined): Assessment {
  if (!s) return pending();
  const details = [
    `RTCPeerConnection: ${yes(s.peerConnection)}`,
    `getUserMedia: ${yes(s.getUserMedia)}`,
    `WebCrypto: ${yes(s.webCrypto)}`,
    `Verschlüsselung für den Servermodus: ${
      s.encodedTransform === 'script'
        ? 'ja (RTCRtpScriptTransform)'
        : s.encodedTransform === 'streams'
          ? 'ja (createEncodedStreams)'
          : 'nein'
    }`,
    `Sichere Verbindung (HTTPS): ${yes(s.secureContext)}`,
    `Meldet Verbindungsfehler: ${yes(s.iceErrorEvent)}`,
  ];
  if (!s.secureContext)
    return {
      status: 'fail',
      text: 'Die Seite ist nicht über HTTPS geöffnet. Dann sperrt der Browser Kamera, Mikrofon und die Verschlüsselung.',
      details,
    };
  if (!s.peerConnection || !s.webCrypto)
    return {
      status: 'fail',
      text: 'Dieser Browser kann keine Konferenz aufbauen. Nimm einen aktuellen Chrome, Edge, Firefox oder Safari.',
      details,
    };
  if (!s.getUserMedia)
    return {
      status: 'warn',
      text: 'Du kannst zusehen und zuhören, aber weder Kamera noch Mikrofon senden.',
      details,
    };
  if (s.encodedTransform === 'none')
    return {
      status: 'warn',
      text: 'Direkte Konferenzen (P2P) gehen. Räume im Servermodus kann dieser Browser nicht betreten, weil er Bilder dort nicht Ende-zu-Ende verschlüsseln kann.',
      details,
    };
  return {
    status: 'ok',
    text: 'Dein Browser bringt alles mit, was VidConfer braucht – auch für den Servermodus.',
    details,
  };
}

export function assessServer(s: Results['server']): Assessment {
  if (!s) return pending();
  if (s === 'running') return running('Der VidConfer-Server wird gefragt …');
  if (!s.reachable)
    return {
      status: 'fail',
      text: 'Der VidConfer-Server antwortet nicht. Ohne ihn kommt keine Konferenz zustande.',
      details: ['Server erreichbar: nein'],
    };
  const relay = s.turn.length
    ? `Relay: ${[...new Set(s.turn.map((t) => TRANSPORT_LABEL[t.transport]))].join(', ')}`
    : 'Relay: keins';
  return {
    status: 'ok',
    text: s.turn.length
      ? 'Der Server antwortet. Er nennt STUN-Server und ein Relay für schwierige Netze.'
      : 'Der Server antwortet. Er bietet kein Relay an; Verbindungen laufen nur direkt.',
    details: [
      'Server erreichbar: ja',
      `STUN-Server: ${s.stunServers}`,
      relay,
      `Servermodus angeboten: ${yes(s.serverMode)}`,
    ],
  };
}

const DEVICE_TEXT: Record<Exclude<DeviceOutcome, 'ok'>, string> = {
  denied: 'Zugriff verweigert',
  missing: 'kein Gerät gefunden',
  busy: 'von einem anderen Programm belegt',
  error: 'Fehler beim Start',
};
export function assessMedia(m: Results['media']): Assessment {
  if (!m)
    return {
      status: 'skip',
      text: 'Startet erst auf Knopfdruck. Dein Browser fragt dann, ob VidConfer Kamera und Mikrofon nutzen darf.',
      details: [],
    };
  if (m === 'running') return running('Kamera und Mikrofon werden gestartet …');
  const details = [
    `Kameras: ${m.cameras}`,
    `Mikrofone: ${m.microphones}`,
    `Lautsprecher: ${m.speakers}`,
    `Kamera: ${m.camera === 'ok' ? 'läuft' : DEVICE_TEXT[m.camera]}`,
    `Mikrofon: ${
      m.microphone === 'ok'
        ? m.signal
          ? 'läuft, Ton erkannt'
          : 'läuft'
        : DEVICE_TEXT[m.microphone]
    }`,
  ];
  if (m.camera === 'denied' || m.microphone === 'denied')
    return {
      status: 'fail',
      text: 'Der Zugriff wurde verweigert. Erlaube Kamera und Mikrofon in den Website-Einstellungen (Schloss-Symbol neben der Adresse) und prüfe erneut.',
      details,
    };
  if (m.camera === 'busy' || m.microphone === 'busy')
    return {
      status: 'fail',
      text: 'Ein Gerät wird von einem anderen Programm benutzt. Schließe andere Videoprogramme und prüfe erneut.',
      details,
    };
  if (m.camera !== 'ok' && m.microphone !== 'ok')
    return {
      status: 'fail',
      text: 'Weder Kamera noch Mikrofon lassen sich starten. Du kannst nur zusehen und zuhören.',
      details,
    };
  if (m.camera !== 'ok')
    return {
      status: 'warn',
      text: 'Das Mikrofon geht, die Kamera nicht. Du kannst ohne Bild teilnehmen.',
      details,
    };
  if (m.microphone !== 'ok')
    return {
      status: 'warn',
      text: 'Die Kamera geht, das Mikrofon nicht. Du kannst ohne Ton teilnehmen und den Chat nutzen.',
      details,
    };
  if (!m.signal)
    return {
      status: 'warn',
      text: 'Kamera und Mikrofon laufen, aber noch kommt kein Ton an. Sag etwas – ist das Mikrofon am Gerät stummgeschaltet?',
      details,
    };
  return { status: 'ok', text: 'Kamera und Mikrofon funktionieren.', details };
}

export function candidateLines(counts: readonly CandidateCount[]): string[] {
  const type = { host: 'Lokal', srflx: 'Öffentlich (STUN)', prflx: 'Gegenstelle', relay: 'Relay' };
  const family = { ipv4: 'IPv4', ipv6: 'IPv6', mdns: 'mDNS (verborgen)', unknown: 'unbekannt' };
  return counts.map(
    (c) =>
      `${c.type === 'unknown' ? 'Unbekannt' : type[c.type]}, ${family[c.family]}, ${
        c.protocol === 'unknown' ? 'Protokoll unbekannt' : c.protocol.toUpperCase()
      }${c.relayProtocol ? ` über ${TRANSPORT_LABEL[c.relayProtocol]}` : ''}: ${c.count}`,
  );
}

export function stunSummary(s: Results['stun']): CandidateSummary | undefined {
  return s && s !== 'running' ? summarizeCandidates(s.candidates) : undefined;
}

const NO_SERVER: Assessment = {
  status: 'skip',
  text: 'Ohne Antwort des Servers fehlen die Adressen für diese Prüfung.',
  details: [],
};

export function assessStun(s: Results['stun'], server: Results['server']): Assessment {
  if (server && server !== 'running' && !server.reachable) return NO_SERVER;
  if (server && server !== 'running' && server.reachable && !server.stunServers)
    return {
      status: 'skip',
      text: 'Dieser Server nennt keinen STUN-Server. Direktverbindungen klappen dann meist nur im selben Netz.',
      details: [],
    };
  if (!s) return pending();
  if (s === 'running') return running('Dein Gerät fragt den STUN-Server nach seiner Adresse …');
  const sum = summarizeCandidates(s.candidates);
  const details = [
    `Lokal: ${sum.host} (davon mDNS: ${sum.mdns})`,
    `Öffentlich IPv4: ${sum.srflxIpv4}`,
    `Öffentlich IPv6: ${sum.srflxIpv6}`,
    `UDP: ${sum.udp}, TCP: ${sum.tcp}`,
    ...(s.timedOut ? ['Sammeln nach Zeitlimit beendet'] : []),
    ...candidateLines(countCandidates(s.candidates)).map((l) => `Kandidaten ${l}`),
  ];
  if (!s.candidates.length)
    return {
      status: 'fail',
      text: 'Der Browser hat gar keine Verbindungswege gefunden. WebRTC ist wohl eingeschränkt, etwa durch eine Erweiterung oder eine Datenschutz-Einstellung.',
      details,
    };
  if (!sum.srflxIpv4 && !sum.srflxIpv6)
    return {
      status: 'fail',
      text: 'Keine öffentliche Adresse ermittelt: Dein Netz lässt UDP zum STUN-Server vermutlich nicht durch (häufig in Firmen-, Schul- oder Gastnetzen und bei VPNs). Direkte Verbindungen über das Internet klappen dann meist nicht.',
      details,
    };
  return {
    status: 'ok',
    text: 'UDP zum STUN-Server kommt durch, dein Gerät kennt seine öffentliche Adresse. Direkte Verbindungen sind damit meist möglich.',
    details,
  };
}

export function turnLine(t: TurnProbeResult): string {
  const name = `${TRANSPORT_LABEL[t.transport]} (Port ${t.port})`;
  const codes = t.codes.length ? `Codes ${t.codes.join(', ')}` : 'keine Codes';
  if (t.outcome === 'untestable') return `${name}: nicht prüfbar in diesem Browser`;
  if (t.outcome === 'reachable') return `${name}: erreichbar (${codes})`;
  return `${name}: nicht erreichbar (${codes}${t.timedOut ? ', Zeitüberschreitung' : ''})`;
}

export function assessTurn(t: Results['turn'], server: Results['server']): Assessment {
  if (server && server !== 'running' && !server.reachable) return NO_SERVER;
  if (server && server !== 'running' && server.reachable && !server.turn.length)
    return {
      status: 'skip',
      text: 'Dieser Server bietet kein Relay an. Wo keine Direktverbindung klappt, gibt es keine Ausweichroute.',
      details: [],
    };
  if (!t) return pending();
  if (t === 'running') return running('Das Relay wird über jeden angebotenen Weg angefragt …');
  const details = t.map(turnLine);
  if (t.length && t.every((p) => p.outcome === 'untestable'))
    return {
      status: 'skip',
      text: 'Dieser Browser meldet keine Verbindungsfehler; ob das Relay erreichbar ist, ist hier nicht prüfbar.',
      details,
    };
  const reachable = t.filter((p) => p.outcome === 'reachable');
  if (reachable.some((p) => p.transport === 'udp'))
    return {
      status: 'ok',
      text: 'Das Relay antwortet über UDP. Klappt keine Direktverbindung, läuft die Konferenz verschlüsselt darüber.',
      details,
    };
  if (reachable.length)
    return {
      status: 'warn',
      text: `Das Relay antwortet nur über ${reachable
        .map((p) => TRANSPORT_LABEL[p.transport])
        .join(' und ')}. Das reicht für eine Konferenz, kann aber etwas mehr Verzögerung bringen.`,
      details,
    };
  return {
    status: 'fail',
    text: 'Das Relay ist auf keinem Weg erreichbar. Dein Netz sperrt die nötigen Ports.',
    details,
  };
}

export function assessLoopback(l: Results['loopback']): Assessment {
  if (!l) return pending();
  if (l === 'running') return running('Zwei Verbindungen auf deinem Gerät tauschen Daten aus …');
  return l.ok
    ? {
        status: 'ok',
        text: 'WebRTC funktioniert in diesem Browser: Zwei Verbindungen auf deinem Gerät haben Daten ausgetauscht.',
        details: [`Dauer: ${l.ms} ms`],
      }
    : {
        status: 'fail',
        text: 'WebRTC ist in diesem Browser blockiert oder gestört, oft durch eine Erweiterung oder eine Datenschutz-Einstellung. Versuch es in einem anderen Browser.',
        details: [`Abbruch nach ${l.ms} ms`],
      };
}

export interface Verdict {
  status: Status;
  title: string;
  advice: string[];
}
const OTHER_SIDE =
  'Dieser Test prüft nur deine Seite. Klappt eine Verbindung trotzdem nicht, sollte auch die andere Person ihn machen.';

// The plain-language summary at the top of the page.
export function verdict(r: Results): Verdict {
  const support = assessSupport(r.support);
  if (support.status === 'fail')
    return { status: 'fail', title: 'Mit diesem Browser geht es nicht', advice: [support.text] };
  const server = r.server;
  if (server && server !== 'running' && !server.reachable)
    return {
      status: 'fail',
      title: 'Der VidConfer-Server ist nicht erreichbar',
      advice: [
        'Prüfe deine Internetverbindung. In Firmen- oder Schulnetzen kann ein Filter die Seite sperren; ein anderes Netz hilft dann.',
      ],
    };
  const loop = r.loopback;
  if (loop && loop !== 'running' && !loop.ok)
    return {
      status: 'fail',
      title: 'WebRTC ist in diesem Browser gestört',
      advice: [assessLoopback(loop).text],
    };
  const stun = r.stun;
  const turn = r.turn;
  if (
    !server ||
    server === 'running' ||
    stun === 'running' ||
    turn === 'running' ||
    !loop ||
    loop === 'running'
  )
    return { status: 'running', title: 'Test läuft …', advice: [] };
  const extra: string[] = [];
  if (support.status === 'warn') extra.push(support.text);
  const media = assessMedia(r.media);
  if (media.status === 'fail' || media.status === 'warn') extra.push(media.text);
  extra.push(OTHER_SIDE);

  const direct =
    !!stun &&
    (summarizeCandidates(stun.candidates).srflxIpv4 > 0 ||
      summarizeCandidates(stun.candidates).srflxIpv6 > 0);
  const probes = Array.isArray(turn) ? turn : [];
  const reach = (transport?: TurnTransport) =>
    probes.some((p) => p.outcome === 'reachable' && (!transport || p.transport === transport));
  const untestable = probes.length > 0 && probes.every((p) => p.outcome === 'untestable');
  const withWarnings = (status: Status): Status =>
    status === 'ok' && support.status === 'warn' ? 'warn' : status;

  if (direct)
    return {
      status: withWarnings('ok'),
      title: 'Direktverbindungen sind wahrscheinlich möglich',
      advice: [
        reach()
          ? 'Dein Gerät findet seine öffentliche Adresse. Falls eine Direktverbindung doch scheitert, springt das verschlüsselte Relay ein.'
          : server.turn.length && !untestable
            ? 'Dein Gerät findet seine öffentliche Adresse. Das Relay als Ausweichroute ist von hier aus allerdings nicht erreichbar.'
            : 'Dein Gerät findet seine öffentliche Adresse.',
        ...extra,
      ],
    };
  if (!server.stunServers && !server.turn.length)
    return {
      status: withWarnings('warn'),
      title: 'Nur Verbindungen im selben Netz sind sicher möglich',
      advice: [
        'Dieser Server bietet weder STUN noch Relay an. Über das Internet klappen Verbindungen nur, wenn die Netze beider Seiten es zulassen.',
        ...extra,
      ],
    };
  if (reach('udp'))
    return {
      status: 'warn',
      title: 'Wahrscheinlich nur über das Relay (UDP) möglich',
      advice: [
        'Direkte Wege sind von hier aus wohl gesperrt. Die Konferenz läuft dann verschlüsselt über das Relay des Servers.',
        ...extra,
      ],
    };
  if (reach())
    return {
      status: 'warn',
      title: `Nur über das Relay (${probes
        .filter((p) => p.outcome === 'reachable')
        .map((p) => TRANSPORT_LABEL[p.transport])
        .filter((v, i, a) => a.indexOf(v) === i)
        .join(', ')}) möglich`,
      advice: [
        'Dein Netz sperrt UDP. Die Konferenz läuft dann verschlüsselt über das Relay, mit etwas mehr Verzögerung. In einem anderen Netz (z. B. Mobilfunk-Hotspot) klappt es oft direkt.',
        ...extra,
      ],
    };
  if (untestable)
    return {
      status: 'warn',
      title: 'Direktverbindungen sind unwahrscheinlich',
      advice: [
        'Dein Netz lässt UDP zum STUN-Server nicht durch. Ob das Relay hilft, kann dieser Browser nicht prüfen. Teste im Zweifel mit Chrome, Edge oder Firefox.',
        ...extra,
      ],
    };
  if (server.turn.length)
    return {
      status: 'fail',
      title: 'Keine Verbindung zum Relay – bitte ein anderes Netz versuchen',
      advice: [
        'Dein Netz sperrt sowohl direkte Wege als auch das Relay. Versuch es über einen Mobilfunk-Hotspot oder ein anderes WLAN, oder schalte ein VPN aus.',
        ...extra,
      ],
    };
  return {
    status: 'fail',
    title: 'Direktverbindungen sind unwahrscheinlich – bitte ein anderes Netz versuchen',
    advice: [
      'Dein Netz lässt UDP zum STUN-Server nicht durch, und dieser Server bietet kein Relay an. Versuch es über einen Mobilfunk-Hotspot oder ein anderes WLAN, oder schalte ein VPN aus.',
      ...extra,
    ],
  };
}
