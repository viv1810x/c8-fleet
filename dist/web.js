// Fleet in a browser: stands in for the app's native bridge. Commands travel over one WebSocket to fleet-web.
(() => {
  window.FLEET_WEB = true;
  const coarse = !(window.matchMedia && matchMedia('(pointer:fine)').matches);
  const q = new URLSearchParams(location.search);
  window.FLEET_WEB_PHONE = q.has('desktop') ? false : q.has('phone') ? true : innerWidth < 820 || coarse;
  if (navigator.standalone || (window.matchMedia && matchMedia('(display-mode: standalone)').matches)) document.documentElement.classList.add('standalone');
  document.addEventListener('DOMContentLoaded', () => document.body.classList.add('web'));

  let ws = null, nextId = 1, nextCh = 1, fails = 0, ready = null;
  const pend = new Map(), listeners = new Map(), chans = new Map();
  const bar = document.createElement('div');
  bar.id = 'webbar'; bar.hidden = true; bar.textContent = 'Reconnecting…';
  document.addEventListener('DOMContentLoaded', () => document.body.appendChild(bar));

  function connect() {
    if (ready) return ready;
    ready = new Promise((resolve) => {
      const s = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws');
      s.binaryType = 'arraybuffer';
      let opened = false;
      s.onopen = () => { opened = true; fails = 0; ws = s; bar.hidden = true; resolve(); };
      s.onmessage = (m) => {
        if (typeof m.data !== 'string') {
          const b = m.data, ch = chans.get(new DataView(b).getUint32(0));
          if (ch && ch.onmessage) ch.onmessage(b.slice(4));
          return;
        }
        const v = JSON.parse(m.data);
        if (v.ev) { for (const cb of listeners.get(v.ev) || []) cb({ payload: v.p }); return; }
        const p = pend.get(v.i); if (!p) return; pend.delete(v.i);
        if ('err' in v) p.reject(v.err); else p.resolve(v.ok);
      };
      s.onclose = () => {
        ws = null; ready = null;
        for (const [, p] of pend) p.reject('The connection to Fleet Web was lost');
        pend.clear();
        if (!opened && ++fails >= 3) { location.reload(); return; } // probably signed out: show the login page
        bar.hidden = false;
        setTimeout(connect, 1500);
        resolve();
      };
    });
    return ready;
  }

  const local = {
    is_desktop: () => !window.FLEET_WEB_PHONE,
    open_url: ({ url }) => { window.open(url, '_blank', 'noopener'); },
  };

  async function invoke(cmd, args) {
    if (local[cmd]) return local[cmd](args || {});
    if (!ws) { await connect(); if (!ws) throw 'The connection to Fleet Web was lost'; }
    return new Promise((resolve, reject) => {
      const i = nextId++;
      pend.set(i, { resolve, reject });
      ws.send(JSON.stringify({ i, c: cmd, a: args || {} }));
    });
  }

  class Channel {
    constructor() { this.id = nextCh++; this.onmessage = null; chans.set(this.id, this); }
    toJSON() { return { __ch: this.id }; }
  }

  window.__TAURI__ = {
    core: { invoke, Channel },
    event: {
      listen: async (name, cb) => {
        if (!listeners.has(name)) listeners.set(name, new Set());
        listeners.get(name).add(cb);
        return () => listeners.get(name).delete(cb);
      },
    },
  };
  connect();
})();
