// What a person can change about Fleet, and how it looks. Loaded first, so the look is right from the first
// picture on. Everything is kept on this device only (the app's own storage); nothing here is sent anywhere.

const store = {
  get: (k) => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { if (v === null || v === undefined) localStorage.removeItem(k); else localStorage.setItem(k, v); } catch {} },
  keys: () => { try { return Object.keys(localStorage); } catch { return []; } },
};

// ---------- options ----------
// Each option has the values it may take; the first one is what Fleet does when nothing was chosen.
const OPTIONS = {
  startTab: ['last', 'pc', 'server', 'printer'],     // which list Fleet opens with
  sort: ['added', 'name', 'online'],                 // the order of the machines in a list
  showAddr: ['1', '0'],                              // addresses in the list
  refresh: ['15', '5', '30', '60'],                  // seconds between two looks at what is online
  confirmPower: ['1', '0'],                          // ask before sleep, restart and shut down
  quality: ['auto', 'fast', 'balanced', 'sharp', 'full'], // picture of a remote screen
  pointer: ['normal', 'slow', 'fast'],               // how far the pointer moves for a finger on the pad
  scroll: ['natural', 'reversed'],                   // two fingers on the pad
  haptics: ['1', '0'],                               // small vibrations
  awake: ['1', '0'],                                 // keep this device's display on while a remote screen is shown
  termSize: ['13', '11', '15', '17'],                // terminal letters
  tempUnit: ['c', 'f'],
  text: ['default', 'small', 'large'],
  motion: ['auto', 'off'],
  lockAfter: ['0', '60', '300'],                     // seconds in the background before the lock comes back
};
const OPT = {
  get(k) { const v = store.get('opt:' + k), all = OPTIONS[k] || []; return all.includes(v) ? v : all[0]; },
  set(k, v) { store.set('opt:' + k, v === (OPTIONS[k] || [])[0] ? null : v); },
  on(k) { return OPT.get(k) === '1'; },
  reset() { for (const k of Object.keys(OPTIONS)) store.set('opt:' + k, null); },
};

// the pictures of a remote screen: width in pixels, pictures a second, JPEG quality
const QUALITY = { fast: [960, 15, 40, 'Fast'], balanced: [1280, 20, 55, 'Balanced'], sharp: [1920, 20, 72, 'Sharp'], full: [3840, 12, 75, 'Full size'] };
const POINTER = { slow: 0.6, normal: 1, fast: 1.65 };

const buzz = (ms) => { if (OPT.on('haptics') && navigator.vibrate) { try { navigator.vibrate(ms); } catch {} } };
// temperatures arrive in °C
const fmtTemp = (c, unit) => (OPT.get('tempUnit') === 'f' ? Math.round(c * 9 / 5 + 32) + '°' + (unit ? 'F' : '') : Math.round(c) + '°' + (unit ? 'C' : ''));

// ---------- looks: theme, accent, shape, density, machine colours ----------
const ACCENTS = { Swirl: ['#4a86ff', '#ffc83d'], Blue: ['#5b8cff', '#8db0ff'], Violet: ['#8b6cff', '#a995ff'], Teal: ['#14b8a6', '#3fd9c8'], Green: ['#22a06b', '#3ecf8e'], Orange: ['#f08a24', '#fb9f4a'], Pink: ['#e0559a', '#f27fb8'], Red: ['#e5484d', '#f2716b'] };
const LOOK = { hues: store.get('lookHues') || '', theme: store.get('lookTheme') || 'dark', accent: store.get('lookAccent') || 'Blue', shape: store.get('lookShape') || 'soft', density: store.get('lookDensity') || 'comfortable', glass: store.get('lookGlass') || 'off' };
const darkQ = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
function applyLook() {
  const r = document.documentElement, t = LOOK.theme === 'auto' ? (darkQ && !darkQ.matches ? 'light' : 'dark') : LOOK.theme;
  r.dataset.theme = t; r.dataset.shape = LOOK.shape; r.dataset.density = LOOK.density; r.dataset.glass = LOOK.glass;
  r.dataset.text = OPT.get('text'); r.dataset.motion = OPT.get('motion');
  const a = ACCENTS[LOOK.accent] || ACCENTS.Blue;
  r.style.setProperty('--acc', a[0]); r.style.setProperty('--acc2', t === 'light' ? a[0] : a[1]);
  const hz = (LOOK.hues || '').split(',');
  if (hz.length === 2) { r.style.setProperty('--g1', hz[0]); r.style.setProperty('--g2', hz[1]); } else { r.style.removeProperty('--g1'); r.style.removeProperty('--g2'); }
  const m = document.querySelector('meta[name=theme-color]'); if (m) m.content = t === 'light' ? '#f4f5f8' : t === 'black' ? '#000000' : '#0b0c0f';
}
if (darkQ && darkQ.addEventListener) darkQ.addEventListener('change', () => { if (LOOK.theme === 'auto') applyLook(); });
applyLook();
const PALETTES = [
  { n: 'Midnight', theme: 'dark', accent: 'Blue', glass: 'off', hues: '', sw: ['#0b0c0f', '#5b8cff'] },
  { n: 'Violet', theme: 'dark', accent: 'Violet', glass: 'on', hues: '#b24bff,#00d4ff', sw: ['#2b1760', '#a18cff'] },
  { n: 'Swirl', theme: 'dark', accent: 'Swirl', glass: 'on', hues: '#ffb02e,#2f6bff', sw: ['#1a3a8f', '#ffc83d'] },
  { n: 'Ocean', theme: 'dark', accent: 'Teal', glass: 'on', hues: '#00d4ff,#0a58ff', sw: ['#073a5e', '#2dd4bf'] },
  { n: 'Forest', theme: 'dark', accent: 'Green', glass: 'on', hues: '#22c55e,#0ea5a5', sw: ['#0c3b2a', '#34d399'] },
  { n: 'Sunset', theme: 'dark', accent: 'Orange', glass: 'on', hues: '#ff5e7e,#ffb02e', sw: ['#5a1d3a', '#fb9f4a'] },
  { n: 'Black', theme: 'black', accent: 'Violet', glass: 'off', hues: '', sw: ['#000', '#8b6cff'] },
  { n: 'Paper', theme: 'light', accent: 'Blue', glass: 'off', hues: '', sw: ['#f4f5f8', '#5b8cff'] },
];
function usePalette(p) {
  LOOK.theme = p.theme; LOOK.accent = p.accent; LOOK.glass = p.glass; LOOK.hues = p.hues;
  store.set('lookTheme', p.theme); store.set('lookAccent', p.accent); store.set('lookGlass', p.glass); store.set('lookHues', p.hues); store.set('lookPalette', p.n);
  applyLook();
}
const TINTS = { None: '', Blue: '#5b8cff', Violet: '#8b6cff', Teal: '#14b8a6', Green: '#22a06b', Orange: '#f08a24', Pink: '#e0559a', Red: '#e5484d' };
const tintOf = (d) => store.get('tint:' + d.id) || '';
const pinned = (d) => store.get('pin:' + d.id) === '1';

// ---------- SHA-256, for the lock's PIN (kept as a salted hash, never as the PIN itself) ----------
function sha256hex(text) {
  const K = sha256hex.K || (sha256hex.K = (() => { const k = []; let n = 2; const prime = (x) => { for (let i = 2; i * i <= x; i++) if (x % i === 0) return false; return true; }; while (k.length < 64) { if (prime(n)) k.push((Math.cbrt(n) % 1) * 4294967296 >>> 0); n++; } return k; })());
  const bytes = new TextEncoder().encode(text), len = bytes.length, total = ((len + 9 + 63) >> 6) << 6;
  const m = new Uint8Array(total); m.set(bytes); m[len] = 0x80;
  const dv = new DataView(m.buffer); dv.setUint32(total - 8, Math.floor(len / 536870912)); dv.setUint32(total - 4, (len << 3) >>> 0);
  const h = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], w = new Uint32Array(64);
  const rr = (x, n) => (x >>> n) | (x << (32 - n));
  for (let o = 0; o < total; o += 64) {
    for (let i = 0; i < 16; i++) w[i] = dv.getUint32(o + i * 4);
    for (let i = 16; i < 64; i++) { const a = w[i - 15], b = w[i - 2]; w[i] = (w[i - 16] + (rr(a, 7) ^ rr(a, 18) ^ (a >>> 3)) + w[i - 7] + (rr(b, 17) ^ rr(b, 19) ^ (b >>> 10))) >>> 0; }
    let [a, b, c, d, e, f, g, hh] = h;
    for (let i = 0; i < 64; i++) {
      const t1 = (hh + (rr(e, 6) ^ rr(e, 11) ^ rr(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) >>> 0;
      const t2 = ((rr(a, 2) ^ rr(a, 13) ^ rr(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) >>> 0;
      hh = g; g = f; f = e; e = (d + t1) >>> 0; d = c; c = b; b = a; a = (t1 + t2) >>> 0;
    }
    h[0] = (h[0] + a) >>> 0; h[1] = (h[1] + b) >>> 0; h[2] = (h[2] + c) >>> 0; h[3] = (h[3] + d) >>> 0; h[4] = (h[4] + e) >>> 0; h[5] = (h[5] + f) >>> 0; h[6] = (h[6] + g) >>> 0; h[7] = (h[7] + hh) >>> 0;
  }
  return h.map((x) => x.toString(16).padStart(8, '0')).join('');
}
function pinHash(salt, pin) { let v = salt + ':' + pin; for (let i = 0; i < 3000; i++) v = sha256hex(salt + v); return v; }
