const T = window.__TAURI__;
const invoke = (c, a) => T.core.invoke(c, a);
const $ = (id) => document.getElementById(id);
const show = (id) => { for (const s of document.querySelectorAll('.screen')) s.hidden = s.id !== id; };
let devices = [], status = {}, editing = null, remoteState = {};
const store = { get: (k) => { try { return localStorage.getItem(k); } catch { return null; } }, set: (k, v) => { try { localStorage.setItem(k, v); } catch {} } };
const groupOf = (d) => d.group || (d.kind === 'Server' ? 'server' : 'pc');
let tab = ['pc', 'server', 'printer'].includes(store.get('fleetTab')) ? store.get('fleetTab') : 'pc';
const WEB = !!window.FLEET_WEB;
const isMobile = () => !!T.barcodeScanner || !!window.FLEET_WEB_PHONE;
const FLEET_DOWNLOAD = ((window.FLEET_CONFIG || {}).downloadUrl || '').trim();
async function openDownload() { try { await invoke('open_url', { url: FLEET_DOWNLOAD }); } catch (e) { toast('Could not open the page. Visit ' + FLEET_DOWNLOAD, 8000); } }
// one design everywhere: the phone layout, centred on wide screens. These two only tune mouse and speed.
const DESK = !isMobile();
if (DESK) document.body.classList.add('mouse');
if (DESK && !WEB) document.body.classList.add('perf');
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

// ---------- icons ----------
const P = {
  plus: '<path d="M12 5v14M5 12h14"/>',
  help: '<circle cx="12" cy="12" r="9"/><path d="M9.6 9.4a2.5 2.5 0 1 1 3.5 2.3c-.7.4-1.1.9-1.1 1.7M12 17h.01"/>',
  link: '<rect x="2.5" y="5" width="13" height="9" rx="1.6"/><path d="M6 18.5h6M9 14v4.5"/><rect x="17" y="9" width="4.5" height="9" rx="1.3"/>',
  monitor: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  server: '<rect x="3" y="3.5" width="18" height="7" rx="2"/><rect x="3" y="13.5" width="18" height="7" rx="2"/><path d="M7 7h.01M7 17h.01"/>',
  terminal: '<path d="M4 6l6 6-6 6M12 18h8"/>',
  power: '<path d="M12 3v8M6.3 6.8a8 8 0 1 0 11.4 0"/>',
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.2 3 14.8 0 18M12 3c-3 3.2-3 14.8 0 18"/>',
  more: '<circle cx="5" cy="12" r="1.5" fill="currentColor"/><circle cx="12" cy="12" r="1.5" fill="currentColor"/><circle cx="19" cy="12" r="1.5" fill="currentColor"/>',
  scan: '<path d="M4 8V6a2 2 0 0 1 2-2h2M16 4h2a2 2 0 0 1 2 2v2M20 16v2a2 2 0 0 1-2 2h-2M8 20H6a2 2 0 0 1-2-2v-2M8 12h8"/>',
  edit: '<path d="M4 20h4L19 9l-4-4L4 16v4zM13.5 6.5l4 4"/>',
  paste: '<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>',
  alert: '<circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16.5h.01"/>',
  phone: '<rect x="7" y="2.5" width="10" height="19" rx="2.5"/><path d="M11 18.5h2"/>',
  layers: '<path d="M12 3l9 5-9 5-9-5 9-5zM3 13l9 5 9-5"/>',
  trash: '<path d="M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V4h6v3"/>',
  lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  download: '<path d="M12 4v11M7 11l5 5 5-5M5 20h14"/>',
  moon: '<path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"/>',
  restart: '<path d="M20 12a8 8 0 1 1-2.6-5.9M20 4v5h-5"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/>',
  file: '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM14 3v5h5"/>',
  back: '<path d="M15 6l-6 6 6 6"/>',
  check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
  vol: '<path d="M4 9v6h4l5 4V5L8 9H4zM16.5 9a4 4 0 0 1 0 6"/>',
  play: '<path d="M8 5l11 7-11 7V5z"/>',
  prev: '<path d="M7 5v14"/><path d="M19 6v12l-9-6z"/>',
  next: '<path d="M17 5v14"/><path d="M5 6v12l9-6z"/>',
  camera: '<path d="M4 8h3l2-3h6l2 3h3v11H4V8zM12 17a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z"/>',
  printer: '<rect x="4" y="3.5" width="16" height="17" rx="2"/><path d="M4 8.5h16M10 8.5v3h4v-3M12 11.5v1.5M9 17.5h6"/>',
  upload: '<path d="M12 16V5M7 9l5-5 5 5M5 20h14"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M18.7 5.3l-2.1 2.1M7.4 16.6l-2.1 2.1"/>',
};
const ico = (n) => '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + (P[n] || '') + '</svg>';
$('help').innerHTML = ico('help'); $('linkbtn').innerHTML = ico('link'); $('add').insertAdjacentHTML('afterbegin', ico('plus'));

// ---------- messages ----------
function toast(msg, ms = 3500, kind) {
  const t = $('toast'); t.textContent = msg;
  t.className = kind || (/fail|error|could not|couldn.t|refused|denied|wrong|not available|cannot|can.t/i.test(msg) ? 'err' : '');
  t.hidden = false; clearTimeout(toast.t); toast.t = setTimeout(() => (t.hidden = true), ms);
}
window.addEventListener('error', (e) => { console.error(e.error || e.message); toast('Something went wrong: ' + (e.message || 'unknown error'), 6000, 'err'); });
window.addEventListener('unhandledrejection', (e) => { console.error(e.reason); toast(nice(e.reason), 6000, 'err'); });
function nice(e) {
  const s = String((e && e.message) || e || '');
  if (/cancel/i.test(s)) return 'Cancelled';
  if (/not paired/i.test(s)) return 'Not paired with the computer yet';
  if (/timed? ?out|timeout/i.test(s)) return 'That took too long. Check that both devices are on the same network.';
  if (/refused|unreachable|no route|failed to connect|error sending request/i.test(s)) return 'Could not connect. Check the address and that the other device is on.';
  return s.length > 140 ? s.slice(0, 140) + '…' : s || 'Something went wrong';
}

// ---------- list ----------
async function load() { devices = await invoke('list_devices'); render(); refreshStatus(); if (!isDesktop && window.FleetNative && devSig() !== (store.get('syncSig') || '')) queueSync(); }
function render() {
  const mine = devices.filter((d) => groupOf(d) === tab);
  for (const b of document.querySelectorAll('#tabs button')) {
    b.classList.toggle('on', b.dataset.g === tab); b.setAttribute('aria-selected', b.dataset.g === tab);
    b.querySelector('.n').textContent = devices.filter((d) => groupOf(d) === b.dataset.g).length;
  }
  const box = $('cards'); box.textContent = '';
  $('cards').hidden = mine.length === 0; $('empty').hidden = mine.length > 0;
  if (!mine.length) {
    const pc = tab === 'pc', pr = tab === 'printer';
    $('eico').innerHTML = ico(pr ? 'printer' : pc ? 'monitor' : 'server');
    $('etitle').textContent = pr ? 'No printers yet' : pc ? 'No computers yet' : 'No servers yet';
    $('etext').textContent = pr ? 'Fleet finds the 3D printers on your network and shows the print, its layers and the camera. Turn the printer on first.' : 'On the machine, run fleet-qr --link in a terminal. Then add it here.';
    $('ecta').textContent = pr ? 'Find my printer' : pc ? 'Add a computer' : 'Add a server';
    $('ecta').onclick = addFlow;
    $('add').hidden = true;
    return;
  }
  $('add').hidden = false;
  for (const d of mine) {
    if (isPrinter(d)) { box.appendChild(printerCard(d)); continue; }
    const c = document.createElement('div'); c.className = 'card'; c.setAttribute('role', 'button');
    const st = status[d.id];
    const sys = d.kind === 'Server' ? 'Linux' : d.kind || 'Linux';
    c.innerHTML = '<div class="ico">' + ico(groupOf(d) === 'server' ? 'server' : 'monitor') + '</div>' +
      '<div class="t"><div class="n"></div><div class="s"></div></div>' +
      (st === false && d.mac ? '<button class="wake">Wake</button>' : '<div class="st ' + (st === true ? 'on' : st === false ? 'off' : '') + '"><i></i>' + (st === true ? 'Online' : st === false ? 'Offline' : '…') + '</div>') +
      '<button class="more" aria-label="More">' + ico('more') + '</button>';
    if (DESK) c.oncontextmenu = (e) => { e.preventDefault(); manage(d); };
    if (tintOf(d)) { c.classList.add('tinted'); c.style.setProperty('--tint', tintOf(d)); }
    c.querySelector('.n').textContent = d.name || d.host;
    c.querySelector('.s').textContent = d.host + ' · ' + sys;
    const w = c.querySelector('.wake');
    if (w) w.onclick = (e) => { e.stopPropagation(); wake(d); };
    c.querySelector('.more').onclick = (e) => { e.stopPropagation(); manage(d); };
    c.onclick = () => tap(d);
    box.appendChild(c);
  }
  if (tab === 'printer' && mine.some((d) => d.printer === 'octoprint')) box.appendChild(pMarks(true));
}
async function wake(d) {
  try { await invoke('wake', { mac: d.mac }); toast('Wake signal sent to ' + (d.name || d.host) + '. Give it a minute.', 4000, ''); } catch (e) { toast(nice(e)); }
}
async function refreshStatus() {
  // printers are asked on the side: one that is switched off takes seconds to give up, and the computers should not wait for it
  for (const d of devices.filter(isPrinter)) refreshPrinter(d).catch(() => { status[d.id] = false; }).then(() => { if (!$('list').hidden && $('sheet').hidden && tab === 'printer') render(); });
  await Promise.all(devices.filter((d) => !isPrinter(d)).map(async (d) => {
    const port = d.statusPort || (d.agentKey ? d.agentPort || 47801 : d.ssh ? d.sshPort || 22 : 80);
    try { status[d.id] = await invoke('check_port', { host: d.host, port }); } catch { status[d.id] = false; }
    if (!status[d.id] && d.agentKey) {
      const r = remoteState[d.id];
      if (r && Date.now() - r.t < 120000) status[d.id] = r.ok;
      else { let ok = false; try { ok = await invoke('agent_ping', { id: d.id }); } catch {} remoteState[d.id] = { ok, t: Date.now() }; status[d.id] = ok; }
    }
  }));
  if (!$('list').hidden) render();
}
function sheet(title, items, sub) {
  const p = $('panel'); p.textContent = '';
  const h = document.createElement('h3'); h.textContent = title; p.appendChild(h);
  if (sub) { const s = document.createElement('div'); s.className = 'sub'; s.textContent = sub; p.appendChild(s); }
  for (const [label, fn, cls, icon] of items) {
    const b = document.createElement('button'); if (cls) b.className = cls;
    b.innerHTML = (icon ? ico(icon) : '') + '<span></span>'; b.querySelector('span').textContent = label;
    b.onclick = () => { $('sheet').hidden = true; if (fn) fn(); };
    p.appendChild(b);
  }
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel';
  x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  $('sheet').hidden = false;
}
$('sheet').addEventListener('click', (e) => { if (e.target === $('sheet')) $('sheet').hidden = true; });
function tap(d) { if (isPrinter(d)) openPrinter(d); else openMachine(d); }
function manage(d) {
  if (isPrinter(d)) return managePrinter(d);
  const items = [['Open', () => openMachine(d), '', 'monitor']];
  if (d.ssh) items.push(['Open terminal', () => startTerm(d), '', 'terminal']);
  if (d.mac) items.push(['Wake up', () => wake(d), '', 'power']);
  items.push(['Colour', () => chooseTint(d), '', 'edit']);
  items.push(['Edit details', () => edit(d), '', 'edit']);
  sheet(d.name || d.host, items, d.host);
}
async function openCtrl(d) {
  try { await invoke('open_url', { url: d.ctrlUrl.trim() }); }
  catch (e) { toast('Could not open it. For vnc:// or rdp:// links you need a VNC or RDP app installed.', 6000); }
}
for (const b of document.querySelectorAll('#tabs button')) b.onclick = () => { tab = b.dataset.g; store.set('fleetTab', tab); render(); };
// One way to add a machine, the same on a phone, in the browser and on a computer.
function addFlow() {
  if (tab === 'printer') return addPrinterFlow();
  const pc = tab === 'pc';
  ask(pc ? 'Add a computer' : 'Add a server', [['Paste the link here']], 'Add', ([v]) => (v ? handleScan(v) : toast('Paste the link first, or scan the code.', 3000, '')), { sub: 'On the machine, run  fleet-qr --link  and paste what it shows.' });
  const p = $('panel'), cancel = p.querySelector('.cancel');
  if (T.barcodeScanner) { const b = document.createElement('button'); b.innerHTML = ico('scan') + '<span>Scan a QR code instead</span>'; b.onclick = () => { $('sheet').hidden = true; scanAny(); }; p.insertBefore(b, cancel); }
  const m = document.createElement('button'); m.innerHTML = ico('edit') + '<span>Enter the details by hand</span>'; m.onclick = () => { $('sheet').hidden = true; edit(null); }; p.insertBefore(m, cancel);
}
$('add').onclick = addFlow;
$('help').onclick = () => intro(false);

// ---------- edit ----------
const f = () => $('form').elements;
function edit(d) {
  if (isPrinter(d)) return editPrinter(d);
  editing = d; const e = f();
  $('adv').hidden = true; $('e-more').hidden = false; $('e-more').onclick = () => { $('adv').hidden = false; $('e-more').hidden = true; };
  const v = d || { kind: 'Linux', ssh: true, sshPort: 22, group: tab };
  e.name.value = v.name || ''; e.host.value = v.host || ''; e.kind.value = v.kind === 'Server' ? 'Linux' : (v.kind || 'Linux'); e.group.value = groupOf(v);
  e.ssh.checked = !!v.ssh; e.sshPort.value = v.sshPort || 22; e.user.value = v.user || '';
  e.pass.value = v.pass || ''; e.key.value = v.key || ''; e.ctrlUrl.value = v.ctrlUrl || '';
  e.mac.value = v.mac || ''; e.statusPort.value = v.statusPort || '';
  e.agentPort.value = v.agentPort || ''; e.agentKey.value = v.agentKey || ''; e.tsHost.value = v.tsHost || '';
  $('e-title').textContent = d ? 'Edit machine' : 'New machine';
  $('e-delete').hidden = !d; sshVis(); show('edit'); $('form').scrollTop = 0;
}
function sshVis() { $('ssh-fields').hidden = !f().ssh.checked; }
$('form').elements.ssh.onchange = sshVis;
$('e-cancel').onclick = () => show('list');
$('e-save').onclick = async () => {
  const e = f();
  if (!e.host.value.trim()) return toast('Enter the machine’s address first');
  const dev = {
    id: editing ? editing.id : '', name: e.name.value.trim(), host: e.host.value.trim(), kind: e.kind.value, group: e.group.value,
    ssh: e.ssh.checked, sshPort: parseInt(e.sshPort.value) || 22, user: e.user.value.trim(), pass: e.pass.value,
    key: e.key.value, hostKey: '', ctrlUrl: e.ctrlUrl.value.trim(), mac: e.mac.value.trim(),
    statusPort: parseInt(e.statusPort.value) || 0, agentPort: parseInt(e.agentPort.value) || 0, agentKey: e.agentKey.value.trim(), tsHost: e.tsHost.value.trim(),
  };
  try { await invoke('save_device', { device: dev }); } catch (x) { return toast(nice(x)); }
  tab = dev.group; store.set('fleetTab', tab);
  show('list'); load();
};
$('e-delete').onclick = () => sheet('Delete ' + (editing.name || editing.host) + '?', [['Delete', async () => {
  await invoke('delete_device', { id: editing.id }); show('list'); load();
}, 'danger', 'trash']], 'This only removes it from Fleet.');

// ---------- terminal ----------
let term, fit, sid = null, unlisten = null, ctrlOn = false, session = null;
const KEYS = { esc: '\x1b', tab: '\t', up: '\x1b[A', down: '\x1b[B', right: '\x1b[C', left: '\x1b[D',
  pgup: '\x1b[5~', pgdn: '\x1b[6~', home: '\x1b[H', end: '\x1b[F' };
function sendInput(s) { if (sid) invoke('ssh_input', { sid, data: s }); }
function typed(d) {
  if (ctrlOn && d.length === 1) {
    const c = d.toLowerCase().charCodeAt(0);
    if (c >= 97 && c <= 122) d = String.fromCharCode(c - 96);
    else if (c >= 64 && c <= 95) d = String.fromCharCode(c - 64);
    setCtrl(false);
  }
  sendInput(d);
}
function setCtrl(on) { ctrlOn = on; $('ctrl').classList.toggle('on', on); }
function fitTerm() { try { fit.fit(); if (sid) invoke('ssh_resize', { sid, cols: term.cols, rows: term.rows }); } catch {} }

// asks for a password only when the machine has none saved
function startTerm(d, why) {
  if (!d.ssh) return toast('SSH is turned off for this machine. Turn it on under Edit.');
  if (!d.user) { toast('Add a username for this machine first.'); return edit(d); }
  if (d.pass || (d.key && d.key.trim())) return openTerm(d);
  ask('Password for ' + d.user + '@' + (d.name || d.host), [['Password', '', 'text', 'password']], 'Connect', ([pw], remember) => {
    if (!pw) return toast('Enter the password to connect');
    openTerm(d, pw, remember);
  }, { remember: 'Remember on this phone', sub: why || 'Fleet does not store it unless you ask.' });
}
function problem(d, code) {
  const n = d.name || d.host, port = d.sshPort || 22;
  if (code === 'TIMEOUT') return { t: 'Can’t reach ' + n, x: 'It did not answer. Check that it is turned on and that you are on the same network. Away from home, turn Tailscale on.', a: d.mac ? [['Wake it up', () => wake(d)]] : [] };
  if (code === 'AUTH') return { t: 'Wrong username or password', x: 'Check the username and password for ' + n + '.', a: [['Try again', () => { closeTerm(); startTerm(d, 'The last password was not accepted.'); }], ['Edit details', () => { closeTerm(); edit(d); }]] };
  if (code === 'HOSTKEY') return { t: 'This machine looks different', x: 'Its SSH identity changed since the last visit. That is normal if you reinstalled it. If not, someone might be intercepting the connection.', a: [['Trust the new identity', async () => { await invoke('forget_host_key', { id: d.id }); closeTerm(); startTerm(d); }]] };
  if (code.startsWith('CONNECT:')) {
    const raw = code.slice(8);
    if (/refused/i.test(raw)) return { t: 'SSH isn’t running on ' + n, x: 'The machine is reachable but nothing is listening on port ' + port + '. Install and start an SSH server on it (Linux: sudo systemctl enable --now sshd).', a: [] };
    if (/unreachable|no route|resolve|lookup|name or service/i.test(raw)) return { t: 'Can’t find ' + n, x: 'Check the address (' + d.host + '). The machine may be off or on another network.', a: [['Edit details', () => { closeTerm(); edit(d); }]] };
    return { t: 'Couldn’t connect', x: raw, a: [] };
  }
  return { t: 'Something went wrong', x: code, a: [] };
}
function showProblem(d, code) {
  const p = problem(d, code), m = $('t-msg');
  m.innerHTML = '<div class="eico">' + ico('alert') + '</div><h3></h3><p></p>';
  m.querySelector('h3').textContent = p.t; m.querySelector('p').textContent = p.x;
  for (const [label, fn] of p.a) { const b = document.createElement('button'); b.className = 'btn pri'; b.textContent = label; b.onclick = fn; m.appendChild(b); }
  const r = document.createElement('button'); r.className = 'btn'; r.textContent = 'Try again'; r.onclick = () => { m.hidden = true; if (term) term.clear(); openTerm(d, session && session.pw, session && session.remember); };
  if (code !== 'AUTH' && code !== 'HOSTKEY') m.appendChild(r);
  const b = document.createElement('button'); b.className = 'btn ghost'; b.textContent = 'Back to list'; b.onclick = closeTerm; m.appendChild(b);
  m.hidden = false;
}
async function openTerm(d, pw, remember) {
  show('term'); $('t-title').textContent = d.name || d.host; $('t-state').textContent = 'Connecting…'; $('t-msg').hidden = true;
  $('xt').textContent = ''; setCtrl(false); session = { d, pw, remember };
  term = new Terminal({ fontSize: 13, cursorBlink: true, fontFamily: 'monospace', scrollback: 5000, theme: { background: '#000000' } });
  fit = new FitAddon.FitAddon(); term.loadAddon(fit); term.open($('xt')); fit.fit();
  term.onData(typed);
  const b64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
  let first = true;
  try {
    sid = await invoke('ssh_open', { id: d.id, cols: term.cols, rows: term.rows, pass: pw || null });
  } catch (e) { $('t-state').textContent = 'Failed'; return showProblem(d, String(e)); }
  unlisten = await T.event.listen('ssh-' + sid, async (ev) => {
    const { kind, data } = ev.payload;
    if (kind === 'data') {
      $('t-state').textContent = 'Connected'; term.write(b64(data));
      if (first) { first = false; if (remember && pw) { try { await invoke('save_device', { device: { ...d, pass: pw } }); load(); } catch {} } }
    }
    else if (kind === 'info') term.write('\x1b[90m' + data + '\x1b[0m\r\n');
    else if (kind === 'error') { $('t-state').textContent = 'Failed'; sid = null; showProblem(d, data); }
    else if (kind === 'close') { $('t-state').textContent = 'Closed'; term.write('\r\n\x1b[90m[connection closed]\x1b[0m\r\n'); sid = null; }
  });
  term.focus();
}
async function closeTerm() {
  if (sid) invoke('ssh_close', { sid }); sid = null;
  if (unlisten) { unlisten(); unlisten = null; }
  if (term) { term.dispose(); term = null; }
  $('t-msg').hidden = true;
  if (returnTo) { const r = returnTo; returnTo = null; r(); } else { show('list'); refreshStatus(); }
}
$('t-back').onclick = closeTerm;
for (const b of document.querySelectorAll('#keys button')) {
  b.addEventListener('mousedown', (e) => e.preventDefault()); // keep the keyboard open
  b.onclick = () => {
    if (b.dataset.k) sendInput(KEYS[b.dataset.k]);
    else if (b.dataset.s) sendInput(b.dataset.s);
    else if (b.dataset.c) sendInput(String.fromCharCode(b.dataset.c.charCodeAt(0) - 96));
    else if (b.id === 'ctrl') setCtrl(!ctrlOn);
    else if (b.id === 'kbd') term && term.focus();
    if (term && b.id !== 'ctrl') term.focus();
  };
}
function vv() { // follow the on-screen keyboard
  const h = (window.visualViewport ? window.visualViewport.height : window.innerHeight);
  document.body.style.height = h + 'px';
  if (!$('term').hidden) setTimeout(fitTerm, 50);
}
if (window.visualViewport) window.visualViewport.addEventListener('resize', vv);
window.addEventListener('resize', vv);
document.addEventListener('visibilitychange', () => { if (!document.hidden && !$('list').hidden) refreshStatus(); });
setInterval(() => { if (!$('list').hidden && !document.hidden) refreshStatus(); }, 15000);
// a print moves on faster than that: while the Printers tab is up, ask the printers more often
let printersBusy = false;
setInterval(async () => {
  if ($('list').hidden || document.hidden || tab !== 'printer' || printersBusy) return;
  printersBusy = true;
  try { await Promise.all(devices.filter(isPrinter).map((d) => refreshPrinter(d).catch(() => {}))); } catch {}
  printersBusy = false;
  if (!$('list').hidden && tab === 'printer' && $('sheet').hidden) render();
}, 4000);

// ---------- small dialogs ----------
// fields: [placeholder, value, inputMode, type]; go(values, rememberChecked)
function ask(title, fields, ok, go, opts = {}) {
  const p = $('panel'); p.textContent = '';
  const h = document.createElement('h3'); h.textContent = title; p.appendChild(h);
  if (opts.sub) { const s = document.createElement('div'); s.className = 'sub'; s.textContent = opts.sub; p.appendChild(s); }
  const els = fields.map(([ph, val, mode, type]) => {
    const i = document.createElement('input'); i.placeholder = ph; i.value = val || ''; if (mode) i.inputMode = mode; if (type) i.type = type;
    i.autocapitalize = 'none'; i.autocomplete = 'off'; p.appendChild(i); return i;
  });
  let chk = null;
  if (opts.remember) { const l = document.createElement('label'); l.className = 'chk'; chk = document.createElement('input'); chk.type = 'checkbox'; l.appendChild(chk); l.append(opts.remember); p.appendChild(l); }
  const run = () => { $('sheet').hidden = true; go(els.map((e) => e.value.trim()), chk ? chk.checked : false); };
  const b = document.createElement('button'); b.className = 'go'; b.textContent = ok; b.onclick = run; p.appendChild(b);
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel'; x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  els.forEach((e) => e.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') run(); }));
  $('sheet').hidden = false; if (els[0]) setTimeout(() => els[0].focus(), 80);
}

// ---------- scanning ----------
let scanning = false;
async function scanAny() {
  const bs = T.barcodeScanner;
  if (!bs && WEB) return ask('Paste the link', [['fleet://add?…']], 'Add', ([v]) => handleScan(v));
  if (!bs) return toast('QR scanning is only available in the phone app.');
  try {
    let p = await bs.checkPermissions(); if (p !== 'granted') p = await bs.requestPermissions();
    if (p !== 'granted') return toast('Allow camera access in Android settings to scan QR codes.', 6000);
    scanning = true; document.body.classList.add('scanning'); document.documentElement.classList.add('scanning'); $('scanbar').hidden = false; $('scanframe').hidden = false; $('scanhint').hidden = false;
    const r = await bs.scan({ windowed: true, formats: ['QR_CODE'] });
    stopScan();
    await handleScan(r.content);
  } catch (e) { stopScan(); if (!/cancel/i.test(String(e))) toast('The camera could not scan: ' + nice(e), 6000); }
}
function stopScan() { scanning = false; document.body.classList.remove('scanning'); document.documentElement.classList.remove('scanning'); $('scanbar').hidden = true; $('scanframe').hidden = true; $('scanhint').hidden = true; }
$('scancancel').onclick = async () => { try { await T.barcodeScanner.cancel(); } catch {} stopScan(); };
const deviceName = () => (window.FleetNative && window.FleetNative.deviceName && window.FleetNative.deviceName()) || 'Phone';
async function handleScan(text) {
  text = (text || '').trim();
  try {
    if (text.startsWith('fleet://pair')) {
      const u = new URL(text.replace('fleet://', 'http://'));
      return doPair((u.searchParams.get('h') || '').split(',').filter(Boolean), u.searchParams.get('c') || '');
    }
    if (text.startsWith('fleet://add')) {
      const q = new URL(text.replace('fleet://', 'http://')).searchParams;
      const kind = q.get('k') || 'Linux';
      const nd = {
        name: q.get('n') || '', host: q.get('h') || '', kind, group: q.get('g') === 'server' ? 'server' : 'pc',
        ssh: q.get('s') !== '0', sshPort: parseInt(q.get('p')) || 22, user: q.get('u') || '',
        ctrlUrl: q.get('c') || '', mac: q.get('m') || '', agentPort: parseInt(q.get('ap')) || 0, agentKey: q.get('ak') || '', tsHost: q.get('ts') || '',
      };
      if (!nd.host) return toast('That QR code has no address in it.');
      if (q.get('pc')) { // the computer app's code: pair this phone with it too
        try { await invoke('pair_with', { hosts: (q.get('pr') || '').split(',').filter(Boolean), port: parseInt(q.get('pp')) || null, code: q.get('pc'), name: deviceName() }); startInbox(); startLink(); toast('Paired with ' + (nd.name || 'the computer'), 2500, ''); }
        catch (e) { toast('Added, but could not pair with the computer app: ' + nice(e), 5000); }
      }
      const old = devices.find((x) => x.host === nd.host && (x.sshPort || 22) === nd.sshPort);
      if (old) {
        tab = groupOf(old); store.set('fleetTab', tab);
        if (nd.agentKey && (old.agentKey !== nd.agentKey || (old.agentPort || 0) !== nd.agentPort || (old.tsHost || '') !== nd.tsHost)) {
          const upd = { ...old, agentKey: nd.agentKey, agentPort: nd.agentPort, tsHost: nd.tsHost || old.tsHost || '' };
          await invoke('save_device', { device: upd }); await load();
          toast('Fleet Agent paired with ' + (old.name || old.host), 3500, '');
          return openMachine(devices.find((x) => x.id === old.id) || upd);
        }
        toast((old.name || old.host) + ' is already in Fleet.'); render(); return;
      }
      return confirmAdd(nd, true);
    }
    toast('That is not a Fleet QR code.');
  } catch (e) { toast('Could not read that code: ' + nice(e)); }
}

// ---------- link: phone <-> computer ----------
let isDesktop = false, linkTimer = null, inboxTimer = null;
document.addEventListener('visibilitychange', () => { if (!document.hidden && !$('link').hidden && !isDesktop) renderLink(); });
function box(html) { const d = document.createElement('div'); d.className = 'box'; d.innerHTML = html; $('l-body').appendChild(d); return d; }
function btn(parent, label, fn, cls) { const b = document.createElement('button'); b.textContent = label; if (cls) b.className = cls; b.onclick = fn; parent.appendChild(b); return b; }
async function openLink() {
  show('link'); await renderLink();
  clearInterval(linkTimer);
  if (isDesktop) linkTimer = setInterval(() => { if (!$('link').hidden && $('sheet').hidden) renderLink(); }, 4000);
}
async function renderLink() { try { if (isDesktop) await renderDesktopLink(); else await renderPhoneLink(); } catch (e) { toast(nice(e)); } }
async function renderDesktopLink() {
  $('l-title').textContent = 'Phone';
  const info = await invoke('pairing_info');
  const tc = await invoke('this_computer').catch(() => null);
  $('l-body').textContent = '';
  const b = box('<b>' + (tc && tc.agent ? 'Add this computer to your phone' : 'Pair a phone') + '</b><p>' + (tc && tc.agent ? 'On the phone open Fleet, tap Add, then Scan a QR code, and scan this. It adds this computer and pairs your phone with this app in one step.' : 'On the phone open Fleet, tap the link icon and scan this code. You only do this once.') + ' Keep the code private.</p>' +
    '<div class="qr">' + (tc ? tc.qr : info.qr) + '</div><p style="text-align:center">or enter this code on the phone</p><p>Address: <b>' + esc(info.ips.join('  or  ')) + '</b></p><div class="code">' + esc(info.code) + '</div>');
  btn(b, 'New code', async () => { await invoke('new_code'); renderLink(); });
  if (!info.phones.length) box('<p>No phones paired yet.</p>');
  else box('<b>Paired phones (' + info.phones.length + ')</b><p>Pair as many as you like. Open a phone’s controls to play its music, change its volume or make it ring.</p>');
  for (const ph of info.phones) {
    const c = box('<b>' + esc(ph.name) + '</b><p>' + esc(ph.ip || 'address unknown') + '</p>');
    btn(c, 'Open phone controls', openPhone, 'pri');
    btn(c, 'Send text to the phone', () => ask('Send to ' + ph.name, [['Text']], 'Send', async ([t]) => { if (t) { await invoke('send_to_phone', { token: ph.token, text: t }); toast('Queued. The phone gets it while Fleet is open.', 3500, ''); } }));
    btn(c, 'Unpair', async () => { await invoke('forget_phone', { token: ph.token }); renderLink(); toast(ph.name + ' unpaired on both ends.', 3500, ''); });
  }
}
async function renderPhoneLink() {
  $('l-title').textContent = 'Computer';
  const dl = await invoke('desktop_link');
  $('l-body').textContent = '';
  if (dl) {
    const b = box('<b>Paired with ' + esc(dl.name) + '</b><p>' + esc(dl.host) + ':' + dl.port + '</p><p>Computers you add here can be sent to it, and it can send text to this phone while Fleet is open.</p>');
    btn(b, 'Copy the computer’s machines here', async () => {
      try {
        const list = await invoke('desktop_devices'); let n = 0;
        for (const d of list) {
          if (devices.some((x) => x.host === d.host && x.name === d.name)) continue;
          delete d.self; d.id = ''; await invoke('save_device', { device: d }); n++;
        }
        await load(); toast(n + ' added. Passwords are not copied, Fleet asks for them when you connect.', 6000, '');
      } catch (e) { toast(nice(e), 6000); }
    }, 'pri');
    btn(b, 'Unpair', () => sheet('Unpair from ' + dl.name + '?', [['Unpair', async () => { stopLink(); await invoke('unpair_desktop'); startInbox(); renderLink(); toast('Unpaired. ' + dl.name + ' forgot this phone too.', 4000, ''); }, 'danger']], 'Both sides forget each other. You can pair again any time by scanning the code.'));
  } else {
    const b = box('<b>Pair with a computer</b><p>Open Fleet on the computer, click the link icon, and scan the code it shows. You only pair once.</p>');
    btn(b, 'Scan QR code', scanAny, 'pri');
    b.insertAdjacentHTML('beforeend', '<p style="margin-top:14px">Or enter it by hand:</p>');
    const h = document.createElement('input'); h.placeholder = 'Computer address, e.g. 192.168.1.20'; h.autocapitalize = 'none'; b.appendChild(h);
    const c = document.createElement('input'); c.placeholder = '6-digit code'; c.inputMode = 'numeric'; b.appendChild(c);
    btn(b, 'Pair', () => doPair(h.value.split(',').map((x) => x.trim()).filter(Boolean), c.value.trim()));
  }
  if (dl) { linkBox(dl); notifBox(); }
}
// the computer we just paired with is a machine too: add it (with its remote-control key) if it is not there yet
async function importSelf() {
  try {
    const me = (await invoke('desktop_devices')).find((d) => d.self); if (!me) return false;
    delete me.self;
    const old = devices.find((x) => x.host === me.host && (x.sshPort || 22) === (me.sshPort || 22));
    if (old) { await invoke('save_device', { device: { ...old, agentKey: me.agentKey, agentPort: me.agentPort, tsHost: me.tsHost || old.tsHost || '' } }); await load(); return false; }
    me.id = ''; await invoke('save_device', { device: me }); await load(); return true;
  } catch { return false; }
}
async function doPair(hosts, code) {
  try { const name = await invoke('pair_with', { hosts, port: null, code, name: deviceName() }); startInbox(); startLink(); const added = await importSelf(); toast('Paired with ' + name + (added ? ' and added it to your machines' : ''), 4000, ''); openLink(); }
  catch (e) { toast('Pairing failed: ' + nice(e), 6000); }
}
// ---- stay connected to the computer: music, volume, find my phone; and send the computers added here up to it ----
const linkOff = () => store.get('fleetLinkOff') === '1';
async function startLink() {
  const N = window.FleetNative; if (!N || !N.linkStart || isDesktop || linkOff()) return;
  const dl = await invoke('desktop_link').catch(() => null); if (!dl) return;
  N.linkStart();
  invoke('phone_link_run', { dir: N.filesPath ? N.filesPath() : null }).catch(() => {});
  queueSync();
}
function stopLink() {
  const N = window.FleetNative; if (!N) return;
  invoke('phone_link_stop').catch(() => {}); if (N.linkStop) N.linkStop();
}
let syncT = null;
const devSig = () => devices.map((d) => d.host + '|' + (d.agentKey || '')).sort().join(',');
function queueSync() { clearTimeout(syncT); syncT = setTimeout(() => syncUp(false), 2500); }
async function syncUp(manual) {
  if (isDesktop || !window.FleetNative) return;
  const dl = await invoke('desktop_link').catch(() => null); if (!dl) return;
  const list = (await invoke('list_devices').catch(() => [])).map((d) => ({ ...d, pass: '', key: '', hostKey: '', printerKey: '' }));
  if (!list.length) return manual && toast('Add a computer first, then send it.', 3500, '');
  try {
    await invoke('phone_sync_devices', { devices: list });
    store.set('syncSig', devSig());
    if (manual) toast('Sent to ' + dl.name + '. It now lists these computers too.', 4500, '');
  } catch (e) {
    if (manual) toast(nice(e), 6000);
    else { clearTimeout(syncT); syncT = setTimeout(() => syncUp(false), 15000); }
  }
}
function linkBox(dl) {
  const N = window.FleetNative; if (!N || !N.linkStart) return;
  const off = linkOff();
  const b = box('<b>Stay connected to ' + esc(dl.name) + '</b><p>' + (off ? 'Off. The computer cannot reach this phone.' : 'On. From the computer you can play, pause and skip music, change the volume and make this phone ring. A small notification shows while it is on.') + '</p><p class="small" id="lk-st"></p>');
  btn(b, off ? 'Turn on' : 'Turn off', () => { if (off) { store.set('fleetLinkOff', ''); startLink(); } else { store.set('fleetLinkOff', '1'); stopLink(); } setTimeout(renderLink, 300); }, off ? 'pri' : '');
  btn(b, 'Send my computers to ' + dl.name, () => syncUp(true));
  if (!off) invoke('phone_link_up').then((up) => { const el = $('lk-st'); if (el) el.textContent = up ? 'Connected right now.' : 'Looking for the computer. Keep Fleet on the same Wi-Fi.'; }).catch(() => {});
}
function notifBox() {
  const N = window.FleetNative; if (!N) return;
  const b = box('<b>Show phone notifications on the computer</b>');
  const on = N.notifAccess();
  b.insertAdjacentHTML('beforeend', '<p>' + (on ? 'Notification access is on.' : 'Needs notification access: tap below, then switch on Fleet.') + '</p>');
  if (!on) btn(b, 'Grant notification access', () => N.openNotifSettings(), 'pri');
  btn(b, N.mirrorOn() ? 'Sending notifications: on (tap to turn off)' : 'Sending notifications: off (tap to turn on)', () => { N.setMirror(!N.mirrorOn()); renderLink(); });
  b.insertAdjacentHTML('beforeend', '<p>They travel over the encrypted link to your computer, so “Stay connected” has to be on' + (linkOff() ? ' (it is off right now)' : '') + '. Ongoing and private notifications are skipped.</p>');
}
function startInbox() {
  clearInterval(inboxTimer);
  inboxTimer = setInterval(async () => {
    if (document.hidden || isDesktop) return;
    try {
      const msgs = await invoke('inbox_poll');
      for (const m of msgs) {
        if (m.startsWith('@@')) continue;
        sheet('From the computer', [[m.length > 80 ? m.slice(0, 80) + '…' : m, null], ['Copy', () => navigator.clipboard && navigator.clipboard.writeText(m)]]);
      }
    } catch (e) { if (String(e).includes('UNPAIRED')) wasUnpaired(); }
  }, 3000);
}
// the computer unpaired this phone: forget the computer here too
let unpairedAt = 0;
function wasUnpaired() {
  if (Date.now() - unpairedAt < 5000) return; unpairedAt = Date.now();
  stopLink(); toast('This phone was unpaired on the computer.', 5000, '');
  if (!$('link').hidden) renderLink();
}
if (T.event) T.event.listen('unpaired', wasUnpaired);
$('linkbtn').onclick = openLink;
$('l-back').onclick = () => { clearInterval(linkTimer); show('list'); };

// ---------- machine screen ----------
let cur = null, mTimer = null, returnTo = null;
const A = (method, params) => invoke('agent_call', { id: cur.id, method, params: params || null });
// Everything the app sends without waiting for an answer (pointer, keys, "that picture got here") goes
// through one queue, so it leaves strictly in the order it happened. What is sent from one event leaves
// in one message: a key's press and its release travel together, so a slow link cannot hold the release
// back (the machine would repeat the key until it came). While a message is on its way only the newest
// pointer position is kept.
const outbox = { q: [], busy: false };
function Asend(method, params, id) {
  id = id || (cur && cur.id); if (!id) return;
  const q = outbox.q, last = q[q.length - 1], same = last && last.id === id && last.m === method;
  if (same && method === 'in.move') last.p = params;
  else if (same && method === 'screen.ack') last.p.n++;
  else q.push({ id, m: method, p: method === 'screen.ack' ? { n: 1 } : (params || null) });
  if (!outbox.busy) pumpOut();
}
async function pumpOut() {
  outbox.busy = true;
  await null; // let everything from the same event join in first
  while (outbox.q.length) {
    const id = outbox.q[0].id; let n = 0; while (n < outbox.q.length && outbox.q[n].id === id) n++;
    const batch = outbox.q.splice(0, n).map((x) => [x.m, x.p]);
    try { await invoke('agent_send_all', { id, batch }); } catch {}
  }
  outbox.busy = false;
}
function agentErr(e, d) {
  const s = String((e && e.message) || e || ''), n = (d || cur || {}).name || (d || cur || {}).host || 'the machine';
  if (!s.startsWith('AGENT:')) return nice(s);
  const m = s.slice(6);
  if (/pairing key|early eof|decryption|bad key|handshake/i.test(m)) return 'The pairing key does not match ' + n + '. Run fleet-qr on it and scan the code again.';
  if (/refused/i.test(m)) return 'Fleet Agent is not running on ' + n + '. On it, run: fleet-agent install-service';
  if (/timed out|unreachable|no route/i.test(m)) return 'Cannot reach ' + n + '. Check that it is on and that you are on the same network. Away from home, turn Tailscale on.';
  if (/lost/i.test(m)) return 'The connection to ' + n + ' was lost.';
  return m;
}
const fmtB = (n) => (n >= 1e12 ? (n / 1e12).toFixed(1) + ' TB' : n >= 1e9 ? (n / 1e9).toFixed(1) + ' GB' : (n / 1e6).toFixed(0) + ' MB');
const fmtUp = (s) => { const d = Math.floor(s / 86400), h = Math.floor(s % 86400 / 3600), m = Math.floor(s % 3600 / 60); return d ? d + 'd ' + h + 'h' : h ? h + 'h ' + m + 'm' : m + 'm'; };
let secTarget = null;
function card(title, action) {
  const c = document.createElement('div'); c.className = 'mc';
  c.innerHTML = '<h3><span></span></h3><div class="cb"></div>'; c.querySelector('h3 span').textContent = title;
  if (action) { const b = document.createElement('button'); b.textContent = action[0]; b.onclick = action[1]; c.querySelector('h3').appendChild(b); }
  (secTarget || $('m-body')).appendChild(c); return { el: c, body: c.querySelector('.cb') };
}
const msgIn = (box, t) => { box.innerHTML = '<div class="empty-s"></div>'; box.firstChild.textContent = t; };

function openMachine(d) {
  cur = d; show('machine'); clearInterval(mTimer);
  $('m-title').textContent = d.name || d.host;
  const body = $('m-body'); body.textContent = ''; body.scrollTop = 0;
  const st = status[d.id];
  body.insertAdjacentHTML('beforeend', '<div class="mhead"><div class="ico">' + ico(groupOf(d) === 'server' ? 'server' : 'monitor') + '</div><div class="t"><div class="n"></div><div class="s"></div></div><div class="st ' + (st === true ? 'on' : st === false ? 'off' : '') + '"><i></i>' + (st === true ? 'Online' : st === false ? 'Offline' : '…') + '</div></div>');
  body.querySelector('.n').textContent = d.name || d.host; body.querySelector('.s').textContent = d.host;
  const tiles = document.createElement('div'); tiles.className = 'tiles'; body.appendChild(tiles);
  const tile = (icon, title, sub, fn, cls, off) => { const b = document.createElement('button'); b.className = 'tile ' + (cls || ''); b.innerHTML = ico(icon) + '<b></b><span></span>'; b.querySelector('b').textContent = title; b.querySelector('span').textContent = sub; if (off) b.disabled = true; b.onclick = fn; tiles.appendChild(b); };
  const hasAgent = !!d.agentKey;
  tile('monitor', 'Screen', hasAgent ? 'See and control' : 'Needs Fleet Agent', () => openViewer(d), 'pri', !hasAgent);
  tile('terminal', 'Terminal', d.ssh ? 'SSH' : 'SSH is off', () => { returnTo = () => openMachine(d); startTerm(d); }, '', !d.ssh);
  if (st === false && d.mac) tile('power', 'Wake up', 'Wake-on-LAN', () => wake(d));
  if (d.ctrlUrl) tile('globe', 'Remote link', d.ctrlUrl.split('://')[0], () => openCtrl(d));
  if (!hasAgent) {
    body.insertAdjacentHTML('beforeend', '<div class="banner"><b>Set up Fleet Agent on this machine</b><p>It adds the screen with mouse and keyboard, power, sound, files and more. On the machine, run:</p><code>fleet-agent install-service</code><code>fleet-qr</code><p>Then scan the code it shows.</p></div>');
    if (isMobile()) { const b = document.createElement('button'); b.className = 'btn pri'; b.textContent = 'Scan the QR code'; b.onclick = scanAny; body.querySelector('.banner').appendChild(b); }
    return;
  }
  buildControls(d);
  mTimer = setInterval(() => { if (!$('machine').hidden && !document.hidden) { loadStats(); loadMedia(); } }, 5000);
}
let statsBox = null, mediaBox = null;
function buildControls() {
  // the page is split into tabs, so it is never one long wall of boxes (phone, computer and browser alike)
  const bar = document.createElement('div'); bar.className = 'tabs2'; $('m-body').appendChild(bar);
  const secs = {};
  const sect = (id, label) => {
    const d = document.createElement('div'); d.className = 'tsec'; d.hidden = id !== 'ov'; $('m-body').appendChild(d); secs[id] = d;
    const b = document.createElement('button'); b.textContent = label; b.className = id === 'ov' ? 'on' : '';
    b.onclick = () => { for (const k in secs) secs[k].hidden = k !== id; for (const x of bar.querySelectorAll('button')) x.classList.toggle('on', x === b); store.set('fleetMTab', id); };
    bar.appendChild(b); return b;
  };
  sect('ov', 'Overview'); sect('ctl', 'Controls'); sect('files', 'Files'); sect('procs', 'Programs');
  secTarget = secs.ov; const sc = card('This machine'); sc.el.classList.add('wide'); statsBox = sc.body; loadStats(); powerCard();
  secTarget = secs.ctl; soundCard(); mediaCard(); brightnessCard(); awakeCard();
  secTarget = secs.files; filesCard(); secs.files.lastElementChild.classList.add('wide');
  secTarget = secs.procs; procsCard(); secs.procs.lastElementChild.classList.add('wide');
  secTarget = null;
}
async function loadStats() {
  const box = statsBox; if (!box) return;
  try {
    const s = await A('stats'), memU = s.memTotal - s.memFree, disk = (s.disks || [])[0];
    const stat = (v, l, p) => '<div class="stat"><b>' + v + '</b><span>' + l + '</span>' + (p != null ? '<div class="bar-s"><i style="width:' + Math.min(100, Math.max(2, p)) + '%"></i></div>' : '') + '</div>';
    box.innerHTML = '<div class="stats">' + stat(Math.round(s.cpu) + '%', 'Processor · ' + s.cores + ' cores' + (s.threads && s.threads !== s.cores ? ', ' + s.threads + ' threads' : ''), s.cpu) + stat(fmtB(memU), 'Memory of ' + fmtB(s.memTotal), memU / s.memTotal * 100) +
      (disk ? stat(fmtB(disk.free), 'Free of ' + fmtB(disk.total), 100 - disk.free / disk.total * 100) : '') + (s.temp != null ? stat(Math.round(s.temp) + '°C', 'Temperature', s.temp) : stat(fmtUp(s.uptime), 'Uptime')) + '</div>' +
      '<div class="sub2"></div>';
    invoke('agent_route', { id: cur.id }).then((r) => { const el = document.querySelector('#m-body .mhead .s'); if (el && cur) el.textContent = cur.host + (r === 'tailscale' ? ' · via Tailscale' : ''); }).catch(() => {});
    box.querySelector('.sub2').textContent = s.os + ' · up ' + fmtUp(s.uptime) + ((s.load || []).length ? ' · load ' + s.load.map((x) => x.toFixed(1)).join(' ') : '') + (s.battery && s.battery.percent != null ? ' · battery ' + s.battery.percent + '% ' + (s.battery.status || '') : '');
  } catch (e) { if (!box.querySelector('.stats')) msgIn(box, agentErr(e)); }
}
function powerCard() {
  const c = card('Power'); const g = document.createElement('div'); g.className = 'row4'; c.body.appendChild(g);
  const act = (label, icon, action, warn, ask) => {
    const b = document.createElement('button'); b.className = 'pb' + (warn ? ' warn' : ''); b.innerHTML = ico(icon) + '<span></span>'; b.querySelector('span').textContent = label; g.appendChild(b);
    const go = async () => { try { await A('power', { action }); toast(label + ' sent', 3000, ''); } catch (e) { toast(agentErr(e), 6000); } };
    b.onclick = () => (ask ? sheet(ask + ' ' + (cur.name || cur.host) + '?', [[label, go, 'danger', icon]], warn ? 'Are you sure?' : '') : go());
  };
  act('Lock', 'lock', 'lock'); act('Sleep', 'moon', 'sleep', false, 'Put to sleep');
  act('Restart', 'restart', 'restart', true, 'Restart'); act('Shut down', 'power', 'shutdown', true, 'Shut down');
}
async function soundCard() {
  const c = card('Sound');
  try {
    const v = await A('audio.get');
    c.body.innerHTML = '<div class="slr"><button id="vm">−</button><input id="vr" type="range" min="0" max="100"><button id="vp">+</button><span class="v" id="vv"></span></div><div class="swr" style="margin-top:14px"><span>Mute</span><label class="f sw" style="border:0;padding:0;min-height:0"><input type="checkbox" id="vmute"></label></div>';
    const r = c.body.querySelector('#vr'), lab = c.body.querySelector('#vv'), mu = c.body.querySelector('#vmute');
    const show_ = (x) => { if (x.volume != null) { r.value = x.volume; lab.textContent = x.volume + '%'; } mu.checked = !!x.muted; };
    show_(v); let t = null;
    r.oninput = () => { lab.textContent = r.value + '%'; clearTimeout(t); t = setTimeout(async () => { try { show_(await A('audio.set', { volume: +r.value })); } catch (e) { toast(agentErr(e)); } }, 120); };
    c.body.querySelector('#vm').onclick = async () => { try { show_(await A('audio.set', { delta: -5 })); } catch (e) { toast(agentErr(e)); } };
    c.body.querySelector('#vp').onclick = async () => { try { show_(await A('audio.set', { delta: 5 })); } catch (e) { toast(agentErr(e)); } };
    mu.onchange = async () => { try { show_(await A('audio.set', { mute: mu.checked })); } catch (e) { toast(agentErr(e)); } };
  } catch (e) { msgIn(c.body, /No sound/.test(String(e)) ? 'No sound system found on this machine.' : agentErr(e)); }
}
function mediaCard() { const c = card('Now playing'); mediaBox = c.body; loadMedia(); }
async function loadMedia() {
  const box = mediaBox; if (!box || !cur) return;
  try {
    const list = await A('media.get'); const p = list.find((x) => x.status === 'Playing') || list[0];
    if (!p) return msgIn(box, 'Nothing is playing. Open a media player on the machine.');
    box.innerHTML = '<div class="media"><div class="t"><div class="n"></div><div class="s"></div></div><button data-c="previous">⏮</button><button data-c="playpause">' + (p.status === 'Playing' ? '⏸' : '▶') + '</button><button data-c="next">⏭</button></div>';
    box.querySelector('.n').textContent = p.title || p.app; box.querySelector('.s').textContent = (p.artist ? p.artist + ' · ' : '') + p.app + ' · ' + p.status;
    for (const b of box.querySelectorAll('button')) b.onclick = async () => { try { await A('media.cmd', { cmd: b.dataset.c, player: p.name }); loadMedia(); } catch (e) { toast(agentErr(e)); } };
  } catch (e) { msgIn(box, agentErr(e)); }
}
async function brightnessCard() {
  let v; try { v = await A('brightness.get'); } catch { return; }
  const c = card('Screen brightness');
  c.body.innerHTML = '<div class="slr"><button id="bm">−</button><input id="br" type="range" min="1" max="100"><button id="bp">+</button><span class="v" id="bv"></span></div>';
  const r = c.body.querySelector('#br'), lab = c.body.querySelector('#bv'); r.value = v.percent; lab.textContent = v.percent + '%'; let t = null;
  const set = async (p) => { try { const x = await A('brightness.set', p); r.value = x.percent; lab.textContent = x.percent + '%'; } catch (e) { toast(agentErr(e)); } };
  r.oninput = () => { lab.textContent = r.value + '%'; clearTimeout(t); t = setTimeout(() => set({ percent: +r.value }), 150); };
  c.body.querySelector('#bm').onclick = () => set({ delta: -10 }); c.body.querySelector('#bp').onclick = () => set({ delta: 10 });
}
async function awakeCard() {
  const c = card('Keep awake'); let on = false;
  try { on = (await A('awake.get')).on; } catch (e) { return msgIn(c.body, agentErr(e)); }
  c.body.innerHTML = '<div class="swr"><span>Keep this machine awake<small>Stops sleep and screen blanking until you turn it off.</small></span><label class="f sw" style="border:0;padding:0;min-height:0"><input type="checkbox"></label></div>';
  const sw = c.body.querySelector('input'); sw.checked = on;
  sw.onchange = async () => { try { sw.checked = (await A('awake.set', { on: sw.checked })).on; } catch (e) { sw.checked = !sw.checked; toast(agentErr(e), 6000); } };
}
function procsCard() {
  const c = card('Running programs', ['Refresh', () => load()]); const box = c.body;
  const load = async () => {
    msgIn(box, 'Loading…');
    try {
      const list = (await A('procs')).slice(0, 12); box.innerHTML = '<div class="plist"></div>'; const pl = box.firstChild;
      for (const p of list) {
        const r = document.createElement('div'); r.className = 'pr'; r.innerHTML = '<span class="pn"></span><span class="pm"></span>';
        r.querySelector('.pn').textContent = p.name; r.querySelector('.pm').textContent = Math.round(p.cpu) + '% · ' + fmtB(p.rss); pl.appendChild(r);
        r.onclick = () => sheet(p.name, p.mine ? [['Close it', () => kill(p, false), '', 'power'], ['Force quit', () => kill(p, true), 'danger', 'trash']] : [['Owned by ' + p.user + ', cannot stop it from here', null]], 'Process ' + p.pid);
      }
    } catch (e) { msgIn(box, agentErr(e)); }
  };
  const kill = async (p, force) => { try { await A('proc.kill', { pid: p.pid, force }); toast(p.name + ' stopped', 3000, ''); setTimeout(load, 600); } catch (e) { toast(agentErr(e)); } };
  load();
}
function filesCard() {
  let path = '~';
  const c = card('Files', ['New folder', () => ask('New folder', [['Name']], 'Create', async ([n]) => { if (n) { try { await A('fs.mkdir', { path: path.replace(/\/$/, '') + '/' + n }); go(path); } catch (e) { toast(agentErr(e)); } } })]); const box = c.body;
  const go = async (p) => {
    try {
      const r = await A('fs.list', { path: p }); path = r.path;
      box.innerHTML = '<div class="crumb"></div><div class="flist"></div>'; box.querySelector('.crumb').textContent = r.path; const fl = box.querySelector('.flist');
      const row = (icon, name, meta, fn, file) => { const x = document.createElement('div'); x.className = 'fr' + (file ? ' file' : ''); x.innerHTML = ico(icon) + '<span class="fn"></span><span class="fm"></span>'; x.querySelector('.fn').textContent = name; x.querySelector('.fm').textContent = meta; x.onclick = fn; fl.appendChild(x); };
      if (r.parent) row('back', 'Up', '', () => go(r.parent));
      for (const it of r.items.slice(0, 300)) {
        const full = r.path.replace(/\/$/, '') + '/' + it.n;
        if (it.d) row('folder', it.n, '', () => go(full));
        else row('file', it.n, fmtB(it.s), () => sheet(it.n, [['Download', () => download(full, it.n, it.s), '', 'download'], ['Delete', () => sheet('Delete ' + it.n + '?', [['Delete for good', async () => { try { await A('fs.rm', { path: full }); go(path); } catch (e) { toast(agentErr(e)); } }, 'danger', 'trash']], 'This cannot be undone.'), 'danger', 'trash']], fmtB(it.s)), true);
      }
      if (!r.items.length) fl.innerHTML = '<div class="empty-s">Empty folder</div>';
    } catch (e) { msgIn(box, agentErr(e) || String(e)); }
  };
  go('~');
}
async function download(path, name, size) {
  const N = window.FleetNative, native = !!(N && N.saveBegin);
  if (native && !N.saveBegin(name)) return toast('Could not create the file in Downloads.');
  let off = 0, first = true, ok = false, where = ''; const webParts = [];
  try {
    for (;;) {
      toast('Downloading ' + name + (size ? ' · ' + Math.min(100, Math.round(off / size * 100)) + '%' : ''), 60000, '');
      const r = await A('fs.read', { path, offset: off, len: 524288 });
      const n = Math.floor(r.data.length / 4 * 3) - (r.data.endsWith('==') ? 2 : r.data.endsWith('=') ? 1 : 0);
      if (native) { if (!N.saveChunk(r.data)) throw new Error('Could not write the file'); } else if (WEB) { webParts.push(Uint8Array.from(atob(r.data), (c) => c.charCodeAt(0))); } else where = await invoke('save_chunk', { name, data: r.data, first });
      first = false; off += n; if (r.eof || n === 0) break;
    }
    ok = true;
  } catch (e) { toast('Download failed: ' + agentErr(e), 6000); }
  if (native) where = N.saveEnd(ok);
  if (WEB && ok) { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(webParts)); a.download = name; document.body.appendChild(a); a.click(); setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 4000); where = 'your Downloads'; }
  if (ok) toast('Saved to ' + (where || 'Downloads'), 5000, '');
}
$('m-back').onclick = () => { clearInterval(mTimer); show('list'); load(); };
$('m-edit').onclick = () => { clearInterval(mTimer); edit(cur); };

// ---------- remote desktop viewer ----------
const vw = { mons: [], view: 0, shots: {}, pending: {}, canvas: null, ctx: null, bmp: null, rect: null, mods: {}, drag: false, ptrs: new Map(), params: { maxw: 1280, fps: 20, quality: 55 }, busy: false, latest: null, shown: false, d: null };
const SYM = { esc: 0xff1b, tab: 0xff09, enter: 0xff0d, bksp: 0xff08, del: 0xffff, left: 0xff51, up: 0xff52, right: 0xff53, down: 0xff54, home: 0xff50, end: 0xff57, pgup: 0xff55, pgdn: 0xff56, f5: 0xffc2, f11: 0xffc8 };
const MODSYM = { ctrl: 0xffe3, alt: 0xffe9, shift: 0xffe1, super: 0xffeb };
const KEYMAP = { Backspace: 'bksp', Enter: 'enter', Tab: 'tab', Escape: 'esc', ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down', Home: 'home', End: 'end', PageUp: 'pgup', PageDown: 'pgdn', Delete: 'del', F5: 'f5', F11: 'f11' };
function vmsg(html, spinner) { const m = $('v-msg'); m.innerHTML = (spinner ? '<div class="spin"></div>' : '') + html; m.hidden = false; return m; }
function vfit() {
  // phone upright: the screen sits at the top at its true shape, the pad below; sideways: screen fills the left, pad on the right
  const st = $('v-stage'), land = window.innerWidth > window.innerHeight;
  if (!isDesktop && !land && !inOverview()) {
    const ar = vw.bmp ? vw.bmp.height / vw.bmp.width : 9 / 16;
    st.style.flex = 'none'; st.style.height = Math.round(Math.min(st.parentElement.clientWidth * ar, window.innerHeight * 0.52)) + 'px';
  } else { st.style.flex = ''; st.style.height = ''; }
}
function vdraw() {
  vfit();
  const st = $('v-stage'), cv = vw.canvas, dpr = window.devicePixelRatio || 1, w = st.clientWidth, h = st.clientHeight;
  if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) { cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr); }
  const ctx = vw.ctx; ctx.setTransform(dpr, 0, 0, dpr, 0, 0); ctx.fillStyle = '#000'; ctx.fillRect(0, 0, w, h);
  if (inOverview()) { drawOverview(ctx, w, h); return; }
  if (!vw.bmp) return;
  const s = Math.min(w / vw.bmp.width, h / vw.bmp.height), dw = vw.bmp.width * s, dh = vw.bmp.height * s, dx = (w - dw) / 2, dy = (h - dh) / 2;
  vw.rect = { x: dx, y: dy, w: dw, h: dh }; ctx.drawImage(vw.bmp, dx, dy, dw, dh);
  if (!isDesktop && vw.cx != null) { // where the pad's pointer is
    const px = dx + vw.cx * dw, py = dy + vw.cy * dh;
    ctx.beginPath(); ctx.arc(px, py, 9, 0, 7); ctx.fillStyle = 'rgba(255,255,255,.28)'; ctx.fill(); ctx.lineWidth = 2; ctx.strokeStyle = '#fff'; ctx.stroke();
    ctx.beginPath(); ctx.arc(px, py, 2.5, 0, 7); ctx.fillStyle = '#fff'; ctx.fill();
  }
}
const inOverview = () => vw.mons.length > 1 && vw.view == null;
function onFrame(buf) {
  // tell the agent this picture got here: it then sends only as many as the link carries, so they never queue up and arrive late
  if (vw.acks && vw.d) Asend('screen.ack', null, vw.d.id);
  const u8 = buf instanceof ArrayBuffer ? new Uint8Array(buf) : Array.isArray(buf) ? Uint8Array.from(buf) : new Uint8Array(buf.buffer || buf);
  vw.pending[u8[0]] = u8; if (!vw.busy) pump(); // newest picture of each monitor; older ones are skipped
}
async function pump() {
  vw.busy = true;
  for (;;) {
    const k = Object.keys(vw.pending)[0]; if (k === undefined) break;
    const u8 = vw.pending[k]; delete vw.pending[k]; const mon = u8[0];
    if (!inOverview() && mon !== (vw.view || 0)) continue; // a picture of a screen we are no longer showing
    try {
      const bmp = await createImageBitmap(new Blob([u8.subarray(5)], { type: 'image/jpeg' }));
      const old = vw.shots[mon]; vw.shots[mon] = bmp; if (!inOverview()) vw.bmp = bmp;
      if (old && old !== bmp) { try { old.close(); } catch {} }
      vdraw(); if (!vw.shown) { vw.shown = true; $('v-msg').hidden = true; }
    } catch {}
  }
  vw.busy = false;
}
// every monitor drawn small, laid out like they are on the desk
function drawOverview(ctx, w, h) {
  let x0 = 1e9, y0 = 1e9, x1 = -1e9, y1 = -1e9;
  for (const m of vw.mons) { x0 = Math.min(x0, m.x); y0 = Math.min(y0, m.y); x1 = Math.max(x1, m.x + m.w); y1 = Math.max(y1, m.y + m.h); }
  const pad = 14, s = Math.min((w - 2 * pad) / (x1 - x0), (h - 2 * pad) / (y1 - y0));
  const ox = (w - (x1 - x0) * s) / 2 - x0 * s, oy = (h - (y1 - y0) * s) / 2 - y0 * s;
  vw.ov = [];
  vw.mons.forEach((m, i) => {
    const r = { x: ox + m.x * s + 2, y: oy + m.y * s + 2, w: m.w * s - 4, h: m.h * s - 4 }; vw.ov.push(r);
    ctx.fillStyle = '#15171c'; ctx.fillRect(r.x, r.y, r.w, r.h);
    const b = vw.shots[i]; if (b) ctx.drawImage(b, r.x, r.y, r.w, r.h);
    ctx.lineWidth = 2; ctx.strokeStyle = 'rgba(255,255,255,.55)'; ctx.strokeRect(r.x, r.y, r.w, r.h);
    ctx.beginPath(); ctx.arc(r.x + 16, r.y + 16, 11, 0, 7); ctx.fillStyle = 'rgba(0,0,0,.7)'; ctx.fill();
    ctx.fillStyle = '#fff'; ctx.font = '600 13px system-ui, sans-serif'; ctx.textAlign = 'center'; ctx.textBaseline = 'middle'; ctx.fillText(String(i + 1), r.x + 16, r.y + 16.5);
  });
}
function setOv() {
  const ov = inOverview(); $('viewer').classList.toggle('ov', ov);
  $('v-mons').hidden = !(vw.mons.length > 1 && !ov);
  $('v-title').textContent = (vw.d.name || vw.d.host) + (vw.mons.length > 1 && !ov ? ' · ' + ((vw.view || 0) + 1) : '');
}
async function selectMon(i) {
  try { await A('screen.view', Object.assign({ mon: i }, vw.params)); } catch (e) { return toast(agentErr(e, vw.d) || 'Could not open that screen', 5000); }
  vw.view = i; vw.bmp = vw.shots[i] || null; vw.cx = 0.5; vw.cy = 0.5; setOv(); vdraw();
}
async function openViewer(d) {
  clearInterval(mTimer); cur = d; vw.d = d; vw.shown = false; vw.bmp = null; vw.mods = {}; vw.drag = false; vw.cx = 0.5; vw.cy = 0.5;
  for (const b of Object.values(vw.shots)) { try { b.close(); } catch {} }
  vw.shots = {}; vw.pending = {}; vw.mons = []; vw.view = 0; $('viewer').classList.remove('ov'); $('v-mons').hidden = true;
  for (const b of $('v-keys').querySelectorAll('button')) b.classList.remove('on');
  show('viewer'); $('v-title').textContent = d.name || d.host;
  vw.canvas = $('v-canvas'); vw.ctx = vw.canvas.getContext('2d'); vdraw();
  vmsg('<h3>Connecting to ' + esc(d.name || d.host) + '…</h3><p>If the machine asks to share its screen, allow it there. That is only needed the first time.</p>', true);
  const hint = setTimeout(() => { if (!vw.shown) { const m = $('v-msg') || document.querySelector('#viewer .vmsg'); const p = m && m.querySelector('p'); if (p) p.textContent = 'Taking a while. Check the computer: it may be showing a “share your screen” box that needs Allow. Also make sure both are on the same Wi-Fi and Fleet Agent is running on it.'; } }, 8000);
  try {
    const ch = new T.core.Channel(); ch.onmessage = onFrame; vw.ch = ch;
    await invoke('agent_sink', { id: d.id, onFrame: ch });
    const route = await invoke('agent_route', { id: d.id });
    if (route !== 'lan' && !vw.custom) vw.params = { maxw: 960, fps: 10, quality: 40 };
    vw.acks = false;
    const st = await A('screen.start', Object.assign({ ack: true }, vw.params));
    vw.acks = !!(st && st.acks); // agents before 1.1.1 do not know about this and send as before
    vw.mons = (st && st.mons) || []; vw.view = vw.mons.length > 1 ? (st.view == null ? null : st.view) : 0; setOv(); vdraw();
    if (inOverview()) toast('Tap a screen to open it', 3000, '');
    if (!isMobile()) setTimeout(() => $('v-text').focus(), 100);
  } catch (e) {
    const m = vmsg('<h3>Can’t show the screen</h3><p></p><button class="btn pri" id="v-retry">Try again</button><button class="btn ghost" id="v-x">Back</button>');
    m.querySelector('p').textContent = agentErr(e, d); m.querySelector('#v-retry').onclick = () => openViewer(d); m.querySelector('#v-x').onclick = closeViewer;
  }
}
async function closeViewer() {
  try { await A('screen.stop'); } catch {}
  vw.ch = null; vw.bmp = null; vw.acks = false; $('v-text').blur();
  openMachine(vw.d);
}
function sendMove(n) { vw.pm = n; vw.cx = n.x; vw.cy = n.y; if (!vw.raf) vw.raf = requestAnimationFrame(() => { vw.raf = 0; Asend('in.move', { x: vw.pm.x, y: vw.pm.y }); if (vw.bmp) vdraw(); }); }
// a button must never overtake the pointer move before it: send a move that is still waiting first
function Abtn(b, down) { if (vw.raf) { cancelAnimationFrame(vw.raf); vw.raf = 0; Asend('in.move', { x: vw.pm.x, y: vw.pm.y }); if (vw.bmp) vdraw(); } Asend('in.btn', { b, down }); }
function norm(e) {
  const r = vw.canvas.getBoundingClientRect(), p = vw.rect || { x: 0, y: 0, w: r.width, h: r.height };
  return { x: Math.min(1, Math.max(0, (e.clientX - r.left - p.x) / p.w)), y: Math.min(1, Math.max(0, (e.clientY - r.top - p.y) / p.h)) };
}
function setMod(m, on) { vw.mods[m] = on; for (const b of $('viewer').querySelectorAll('[data-m="' + m + '"]')) b.classList.toggle('on', on); if (m === 'shift' && vw.refreshKeys) vw.refreshKeys(); }
function pressKey(sym) {
  const mods = Object.keys(vw.mods).filter((k) => vw.mods[k]);
  for (const m of mods) Asend('in.key', { sym: MODSYM[m], down: true });
  Asend('in.key', { sym, down: true }); Asend('in.key', { sym, down: false });
  for (const m of mods.reverse()) { Asend('in.key', { sym: MODSYM[m], down: false }); setMod(m, false); }
}
function typeText(t) {
  if (Object.values(vw.mods).some(Boolean)) { for (const ch of t) pressKey(ch.codePointAt(0) < 0x7f ? ch.codePointAt(0) : 0x01000000 + ch.codePointAt(0)); }
  else Asend('in.text', { text: t });
}
(function viewerInit() {
  const c = $('v-canvas');
  c.oncontextmenu = (e) => e.preventDefault();
  c.onpointerdown = (e) => {
    if (inOverview()) {
      const rc = c.getBoundingClientRect(), px = e.clientX - rc.left, py = e.clientY - rc.top;
      const i = (vw.ov || []).findIndex((r) => px >= r.x && px <= r.x + r.w && py >= r.y && py <= r.y + r.h);
      if (i >= 0) selectMon(i);
      return;
    }
    c.setPointerCapture(e.pointerId); const n = norm(e);
    if (e.pointerType === 'mouse') {
      // keep the keyboard going to the remote screen: a click must not take the focus away from the hidden text field
      e.preventDefault(); if (document.activeElement !== $('v-text')) $('v-text').focus({ preventScroll: true });
      sendMove(n); Abtn(e.button === 2 ? 273 : e.button === 1 ? 274 : 272, true); return;
    }
    vw.ptrs.set(e.pointerId, { x: e.clientX, y: e.clientY, sx: e.clientX, sy: e.clientY, t0: Date.now(), moved: false, long: false });
    if (vw.ptrs.size === 1) {
      sendMove(n); if (vw.drag) { Abtn(272, true); vw.dragging = true; }
      clearTimeout(vw.lp);
      vw.lp = setTimeout(() => { const p = [...vw.ptrs.values()][0]; if (p && !p.moved && vw.ptrs.size === 1 && !vw.drag) { p.long = true; Abtn(273, true); Abtn(273, false); if (navigator.vibrate) navigator.vibrate(15); } }, 550);
    } else { clearTimeout(vw.lp); for (const p of vw.ptrs.values()) p.moved = true; }
  };
  c.onpointermove = (e) => {
    if (inOverview()) return;
    if (e.pointerType === 'mouse') { sendMove(norm(e)); return; }
    const p = vw.ptrs.get(e.pointerId); if (!p) return;
    const dx = e.clientX - p.x, dy = e.clientY - p.y; p.x = e.clientX; p.y = e.clientY;
    if (Math.hypot(e.clientX - p.sx, e.clientY - p.sy) > 10) p.moved = true;
    if (vw.ptrs.size === 1) { if (p.moved || vw.drag) sendMove(norm(e)); }
    else if (vw.ptrs.size === 2) Asend('in.scroll', { dx: -dx * 0.4, dy: -dy * 0.4 });
  };
  const up = (e) => {
    if (inOverview()) return;
    if (e.pointerType === 'mouse') { Abtn(e.button === 2 ? 273 : e.button === 1 ? 274 : 272, false); return; }
    const p = vw.ptrs.get(e.pointerId); clearTimeout(vw.lp);
    if (p && vw.ptrs.size === 1) {
      if (vw.dragging) { Abtn(272, false); vw.dragging = false; }
      else if (!p.moved && !p.long && Date.now() - p.t0 < 400 && e.type === 'pointerup') { Abtn(272, true); Abtn(272, false); }
    }
    vw.ptrs.delete(e.pointerId);
  };
  c.onpointerup = up; c.onpointercancel = up;
  c.onwheel = (e) => { e.preventDefault(); Asend('in.scroll', { dx: e.deltaX * 0.5, dy: e.deltaY * 0.5 }); };
  window.addEventListener('resize', () => { if (!$('viewer').hidden) vdraw(); });
  const t = $('v-text');
  let composing = []; // the word a phone keyboard is putting together, as far as it has been typed on the machine
  t.addEventListener('beforeinput', (ev) => {
    const it = ev.inputType;
    if (it === 'insertCompositionText' || it === 'insertFromComposition') {
      // The keyboard hands over the whole word so far each time (and this cannot be refused): type only what
      // changed since last time, taking back what it replaced. Typing the whole word again each time is how
      // one key press turns into several characters.
      const now = [...(ev.data || '')]; let same = 0;
      while (same < composing.length && same < now.length && composing[same] === now[same]) same++;
      for (let k = composing.length; k > same; k--) pressKey(SYM.bksp);
      if (now.length > same) typeText(now.slice(same).join(''));
      composing = it === 'insertFromComposition' ? [] : now;
      return;
    }
    ev.preventDefault();
    if (/^insert(Text|ReplacementText)$/.test(it)) { if (ev.data) typeText(ev.data); }
    else if (it === 'insertLineBreak' || it === 'insertParagraph') pressKey(SYM.enter);
    else if (it === 'deleteContentBackward') pressKey(SYM.bksp);
    else if (it === 'deleteContentForward') pressKey(SYM.del);
  });
  // a finished word leaves the hidden box again, so the next one starts from nothing
  t.addEventListener('compositionend', () => { composing = []; setTimeout(() => { if (!composing.length) t.value = ''; }, 0); });
  t.addEventListener('keydown', (ev) => {
    const named = KEYMAP[ev.key];
    if (named) { ev.preventDefault(); for (const [k, m] of [['ctrlKey', 'ctrl'], ['altKey', 'alt'], ['shiftKey', 'shift'], ['metaKey', 'super']]) if (ev[k]) vw.mods[m] = true; pressKey(SYM[named]); return; }
    if (ev.key.length === 1 && (ev.ctrlKey || ev.altKey || ev.metaKey)) {
      ev.preventDefault(); for (const [k, m] of [['ctrlKey', 'ctrl'], ['altKey', 'alt'], ['metaKey', 'super']]) if (ev[k]) vw.mods[m] = true; pressKey(ev.key.codePointAt(0));
    }
  });
  for (const b of $('v-keys').querySelectorAll('button')) {
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.onclick = () => {
      if (b.dataset.k) pressKey(SYM[b.dataset.k]);
      else if (b.dataset.m) setMod(b.dataset.m, !vw.mods[b.dataset.m]);
      else if (b.id === 'vk-kbd') { if (document.activeElement === t) t.blur(); else t.focus(); }
      else if (b.id === 'vk-drag') { vw.drag = !vw.drag; b.classList.toggle('on', vw.drag); toast(vw.drag ? 'Drag mode: moving your finger now drags' : 'Drag mode off', 2200, ''); }
    };
  }
  $('v-close').onclick = closeViewer;
  $('v-mons').onclick = async () => {
    try { await A('screen.view', { mon: null }); } catch (e) { return toast(agentErr(e, vw.d), 5000); }
    vw.view = null; vw.bmp = null; setOv(); vdraw(); toast('Tap a screen to open it', 2500, '');
  };
  $('v-quality').onclick = () => {
    const set = (maxw, fps, quality, label) => async () => {
      vw.params = { maxw, fps, quality }; vw.custom = true;
      try { await A('screen.view', Object.assign({ mon: vw.view }, vw.params)); } catch { try { await A('screen.stop'); } catch {} openViewer(vw.d); }
      toast(label, 2000, '');
    };
    const again = async () => { try { await A('screen.stop'); await A('screen.forget'); } catch {} openViewer(vw.d); toast('Choose your screens on that computer', 6000, ''); };
    sheet('Picture quality', [['Fast (best on slow Wi-Fi)', set(960, 15, 40, 'Fast')], ['Balanced', set(1280, 20, 55, 'Balanced')], ['Sharp', set(1920, 20, 72, 'Sharp')], ['Full size (the screen’s own resolution)', set(3840, 12, 75, 'Full size')], ['Choose which screens to share again', again]], 'Applies right away.');
  };
})();

// ---------- intro ----------
function intro(first) {
  const mobile = isMobile();
  const slides = [
    ['layers', 'All your machines, one app', '<p>See what is online, open a terminal, wake a sleeping PC, and see and control its screen, from your phone or your computer.</p>'],
    ['monitor', 'Control it from here', '<p>Fleet Agent runs on each machine and gives you the screen with mouse and keyboard, power (lock, sleep, restart, shut down), volume and media, brightness, keep-awake, running programs and files.</p><p>It is built into Fleet, so you need no other remote-desktop app. Everything is encrypted with a key from the QR code.</p>'],
    ['scan', 'Add a machine with a QR code', '<div class="step"><em>1</em><span>On the machine, open a terminal and run:</span></div><code>fleet-qr</code><div class="step"><em>2</em><span>' + (mobile ? 'Here, tap Add, then Scan a QR code, and point the camera at the terminal.' : 'On your phone, open Fleet and tap Add, then scan the code.') + '</span></div><div class="step"><em>3</em><span>Check the details and tap Save. Fleet asks for the password when you first connect.</span></div>'],
    ['monitor', 'Computers and servers', '<p><b>Computers</b> are your desktops and laptops. <b>Servers</b> are the machines that stay on all the time.</p><p>fleet-qr puts each one in the right tab, and you can move it any time under Edit.</p>'],
    ['phone', 'Connect phone and computer', '<p>Open Fleet on your computer and scan the code it shows (Add, then Scan a QR code). One scan adds that computer to your phone and pairs the two apps.</p><p>After that your phone’s notifications show on the computer, you can send text to the phone, and the computer can play, pause and skip its music, change its volume and make it ring. Computers you add on the phone are sent to the computer app too. You can pair as many phones as you like.</p>'],
    ['globe', 'Away from home', '<p>At home Fleet talks straight to your machines over your own network. Nothing goes through anyone else’s server.</p><p>To reach them from anywhere, install <b>Tailscale</b> on the machine and on this device, then run fleet-qr again and scan the new code. Fleet uses the Tailscale address by itself when you are out.</p>'],
    ['download', 'Install on your computer', (mobile && FLEET_DOWNLOAD ? '<p>Get the computer version here:</p><code>' + esc(FLEET_DOWNLOAD) + '</code>' : '') + '<p>On Linux, from a terminal:</p><code>curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash</code><p>On a server (no desktop needed):</p><code>curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --server</code><p>To control a Mac, run the first command in Terminal on the Mac. To control a Windows PC, run this in PowerShell on it:</p><code>irm https://github.com/viv1810x/c8-fleet/releases/latest/download/install.ps1 | iex</code><p class="small">Tap a command to select it.</p>'],
  ];
  let i = 0;
  const draw = () => {
    const [ic, h, body] = slides[i], last = i === slides.length - 1;
    $('slides').innerHTML = '<div class="art">' + ico(ic) + '</div><h2>' + h + '</h2>' + body;
    $('dots').innerHTML = slides.map((_, k) => '<i class="' + (k === i ? 'on' : '') + '"></i>').join('');
    $('i-next').textContent = last ? (first ? 'Get started' : 'Done') : 'Continue';
    $('i-skip').hidden = last;
  };
  const done = () => { store.set('fleetIntro', '2'); show('list'); };
  $('i-next').onclick = () => { if (i < slides.length - 1) { i++; draw(); } else done(); };
  $('i-skip').onclick = done;
  draw(); show('intro');
}

(async () => {
  try { isDesktop = await invoke('is_desktop'); if (WEB) {} else if (!isDesktop) { startInbox(); startLink(); } else setInterval(refreshPhones, 5000); } catch {}
  show('list'); await load(); refreshPhones();
  if (store.get('fleetIntro') !== '2') intro(true);
})();

// ---------- looks: theme, accent, shape, density, machine colours ----------
const ACCENTS = { Swirl: ['#4a86ff', '#ffc83d'], Blue: ['#5b8cff', '#7aa2ff'], Violet: ['#8b6cff', '#a18cff'], Teal: ['#14b8a6', '#2dd4bf'], Green: ['#22a06b', '#34d399'], Orange: ['#f08a24', '#fb9f4a'], Pink: ['#e0559a', '#f272b2'], Red: ['#e5484d', '#f2686c'] };
const LOOK = { hues: store.get('lookHues') || '', theme: store.get('lookTheme') || 'dark', accent: store.get('lookAccent') || 'Blue', shape: store.get('lookShape') || 'soft', density: store.get('lookDensity') || 'comfortable', glass: store.get('lookGlass') || 'off' };
const dark = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
function applyLook() {
  const r = document.documentElement, t = LOOK.theme === 'auto' ? (dark && !dark.matches ? 'light' : 'dark') : LOOK.theme;
  r.dataset.theme = t; r.dataset.shape = LOOK.shape; r.dataset.density = LOOK.density; r.dataset.glass = LOOK.glass;
  const a = ACCENTS[LOOK.accent] || ACCENTS.Blue;
  r.style.setProperty('--acc', a[0]); r.style.setProperty('--acc2', t === 'light' ? a[0] : a[1]);
  const hz = (LOOK.hues || '').split(',');
  if (hz.length === 2) { r.style.setProperty('--g1', hz[0]); r.style.setProperty('--g2', hz[1]); } else { r.style.removeProperty('--g1'); r.style.removeProperty('--g2'); }
}
if (dark && dark.addEventListener) dark.addEventListener('change', () => { if (LOOK.theme === 'auto') applyLook(); });
applyLook();
const PALETTES = [
  { n: 'Midnight', theme: 'dark', accent: 'Blue', glass: 'off', hues: '', sw: ['#0a0b0e', '#5b8cff'] },
  { n: 'Violet', theme: 'dark', accent: 'Violet', glass: 'on', hues: '#b24bff,#00d4ff', sw: ['#2b1760', '#a18cff'] },
  { n: 'Swirl', theme: 'dark', accent: 'Swirl', glass: 'on', hues: '#ffb02e,#2f6bff', sw: ['#1a3a8f', '#ffc83d'] },
  { n: 'Ocean', theme: 'dark', accent: 'Teal', glass: 'on', hues: '#00d4ff,#0a58ff', sw: ['#073a5e', '#2dd4bf'] },
  { n: 'Forest', theme: 'dark', accent: 'Green', glass: 'on', hues: '#22c55e,#0ea5a5', sw: ['#0c3b2a', '#34d399'] },
  { n: 'Sunset', theme: 'dark', accent: 'Orange', glass: 'on', hues: '#ff5e7e,#ffb02e', sw: ['#5a1d3a', '#fb9f4a'] },
  { n: 'Black', theme: 'black', accent: 'Violet', glass: 'off', hues: '', sw: ['#000', '#8b6cff'] },
  { n: 'Paper', theme: 'light', accent: 'Blue', glass: 'off', hues: '', sw: ['#f3f4f7', '#5b8cff'] },
];
function usePalette(p) {
  LOOK.theme = p.theme; LOOK.accent = p.accent; LOOK.glass = p.glass; LOOK.hues = p.hues;
  store.set('lookTheme', p.theme); store.set('lookAccent', p.accent); store.set('lookGlass', p.glass); store.set('lookHues', p.hues); store.set('lookPalette', p.n);
  applyLook();
}
const TINTS = { None: '', Blue: '#5b8cff', Violet: '#8b6cff', Teal: '#14b8a6', Green: '#22a06b', Orange: '#f08a24', Pink: '#e0559a', Red: '#e5484d' };
const tintOf = (d) => store.get('tint:' + d.id) || '';
function chooseTint(d) {
  sheet('Colour for ' + (d.name || d.host), Object.keys(TINTS).map((n) => [n, () => { store.set('tint:' + d.id, TINTS[n]); render(); }, '', null]), 'Shown on its icon so you can spot it quickly.');
}
function openSettings() {
  const b = $('set-body'); b.textContent = '';
  const sec = (t) => { const h = document.createElement('div'); h.className = 'set-h'; h.textContent = t; b.appendChild(h); const c = document.createElement('div'); c.className = 'set-c'; b.appendChild(c); return c; };
  const seg = (c, label, key, opts, storeKey) => {
    const r = document.createElement('div'); r.className = 'set-r'; r.innerHTML = '<label></label><div class="seg"></div>'; r.querySelector('label').textContent = label;
    for (const [v, n] of opts) { const x = document.createElement('button'); x.textContent = n; x.className = LOOK[key] === v ? 'on' : ''; x.onclick = () => { LOOK[key] = v; store.set(storeKey, v); store.set('lookPalette', ''); applyLook(); for (const y of r.querySelectorAll('button')) y.classList.toggle('on', y === x); render(); }; r.querySelector('.seg').appendChild(x); }
    c.appendChild(r);
  };
  const th = sec('Colour theme');
  const grid = document.createElement('div'); grid.className = 'pal-grid'; th.appendChild(grid);
  const curPal = store.get('lookPalette') || (isDesktop ? '' : 'Midnight');
  for (const p of PALETTES) {
    const x = document.createElement('button'); x.className = 'pal' + (curPal === p.n ? ' on' : '');
    x.innerHTML = '<i></i><span></span>'; x.querySelector('span').textContent = p.n; x.firstChild.style.background = 'linear-gradient(135deg,' + p.sw[0] + ' 0%,' + p.sw[0] + ' 45%,' + p.sw[1] + ' 100%)';
    x.onclick = () => { usePalette(p); for (const y of grid.querySelectorAll('.pal')) y.classList.toggle('on', y === x); render(); };
    grid.appendChild(x);
  }
  const ap = sec('Fine tuning'); const apH = ap.previousSibling;
  seg(ap, 'Theme', 'theme', [['auto', 'Auto'], ['dark', 'Dark'], ['black', 'Black'], ['light', 'Light']], 'lookTheme');
  const ar = document.createElement('div'); ar.className = 'set-r'; ar.innerHTML = '<label>Accent colour</label><div class="sw-row"></div>'; ap.appendChild(ar);
  for (const n of Object.keys(ACCENTS)) { const s = document.createElement('button'); s.className = 'swatch' + (LOOK.accent === n ? ' on' : ''); s.style.background = ACCENTS[n][0]; s.setAttribute('aria-label', n); s.onclick = () => { LOOK.accent = n; store.set('lookAccent', n); applyLook(); for (const y of ar.querySelectorAll('.swatch')) y.classList.toggle('on', y === s); }; ar.querySelector('.sw-row').appendChild(s); }
  seg(ap, 'Style', 'glass', [['off', 'Solid'], ['on', 'Liquid glass']], 'lookGlass');
  seg(ap, 'Corners', 'shape', [['sharp', 'Sharp'], ['soft', 'Soft'], ['round', 'Round']], 'lookShape');
  seg(ap, 'Spacing', 'density', [['comfortable', 'Comfortable'], ['compact', 'Compact']], 'lookDensity');
  b.insertAdjacentHTML('beforeend', '<div class="prev"><div class="ico">' + ico('monitor') + '</div><div><b>Preview</b><span>Changes apply right away</span></div></div>');
  const fold = document.createElement('button'); fold.className = 'set-link fold'; fold.innerHTML = '<span>Fine tuning</span><small>Accent, corners, spacing</small>'; apH.hidden = ap.hidden = true; for (const p of b.querySelectorAll('.prev')) p.hidden = true;
  fold.onclick = () => { apH.hidden = ap.hidden = false; for (const p of b.querySelectorAll('.prev')) p.hidden = false; fold.remove(); };
  b.insertBefore(fold, apH);
  const ab = sec('More');
  const link = (t, small, fn) => { const x = document.createElement('button'); x.className = 'set-link'; x.innerHTML = '<span></span><small></small>'; x.firstChild.textContent = t; x.lastChild.textContent = small || ''; x.onclick = fn; ab.appendChild(x); };
  if (isMobile() && FLEET_DOWNLOAD) link('Get Fleet for your computer', 'Open the download page', openDownload);
  link('Show the introduction again', '', () => intro(false));
  link('Reset looks to default', '', () => { LOOK.theme = 'dark'; LOOK.accent = 'Blue'; LOOK.shape = 'soft'; LOOK.density = 'comfortable'; LOOK.glass = 'off'; LOOK.hues = ''; for (const k of ['lookTheme', 'lookAccent', 'lookShape', 'lookDensity', 'lookGlass', 'lookHues', 'lookPalette']) store.set(k, ''); applyLook(); openSettings(); render(); });
  link('Machine colours', 'Tap ⋯ on a machine', () => toast('Open a machine’s ⋯ menu and choose Colour.', 4000, ''));
  show('settings');
}
$('setbtn').innerHTML = ico('gear');
$('setbtn').onclick = openSettings;
$('s-back').onclick = () => show('list');

// ---------- desktop extras ----------
if (DESK) {
  document.addEventListener('keydown', (e) => {
    const inField = /^(INPUT|TEXTAREA|SELECT)$/.test((document.activeElement || {}).tagName || '');
    if ((e.ctrlKey || e.metaKey) && e.key === 'n') { e.preventDefault(); edit(null); }
    else if ((e.ctrlKey || e.metaKey) && e.key === ',') { e.preventDefault(); openSettings(); }
    else if (e.key === 'Escape' && !inField) goBack();
  });
}

// ---------- confirm card after a scan ----------
function factsOf(nd) {
  const f = [[nd.group === 'server' ? 'Server' : 'Computer', '']];
  if (nd.agentKey) f.push(['Fleet Agent', 'ok']);
  if (nd.ssh) f.push(['Terminal (SSH)', '']);
  if (nd.mac) f.push(['Wake-on-LAN', '']);
  if (nd.agentKey && nd.tsHost) f.push(['Away from home with Tailscale', 'ok']);
  return f;
}
function confirmAdd(nd, again) {
  const p = $('panel'); p.textContent = '';
  const w = document.createElement('div'); w.className = 'found';
  w.innerHTML = '<div class="tick">' + ico('check') + '</div><h3></h3><div class="addr"></div><div class="facts"></div>';
  w.querySelector('h3').textContent = 'Found ' + (nd.name || nd.host);
  w.querySelector('.addr').textContent = nd.host;
  for (const [t, c] of factsOf(nd)) { const s = document.createElement('span'); s.textContent = t; if (c) s.className = c; w.querySelector('.facts').appendChild(s); }
  p.appendChild(w);
  const btn = (label, cls, fn) => { const b = document.createElement('button'); if (cls) b.className = cls; b.textContent = label; b.onclick = () => { $('sheet').hidden = true; fn(); }; p.appendChild(b); };
  btn('Add this machine', 'go', async () => {
    try {
      await invoke('save_device', { device: { id: '', name: nd.name, host: nd.host, kind: nd.kind === 'Server' ? 'Linux' : nd.kind, group: nd.group, ssh: nd.ssh, sshPort: nd.sshPort, user: nd.user, pass: '', key: '', hostKey: '', ctrlUrl: nd.ctrlUrl, mac: nd.mac, statusPort: 0, agentPort: nd.agentPort, agentKey: nd.agentKey, tsHost: nd.tsHost || '' } });
      tab = nd.group; store.set('fleetTab', tab); await load();
      toast((nd.name || nd.host) + ' added', 2500, '');
      const d = devices.find((x) => x.host === nd.host && (x.sshPort || 22) === nd.sshPort); if (d) openMachine(d);
    } catch (e) { toast(nice(e), 6000); }
  });
  btn('Edit details first', '', () => { tab = nd.group; store.set('fleetTab', tab); edit(null); fillFromScan(nd); });
  if (again && isMobile()) btn('Scan again', '', scanAny);
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel'; x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  if (navigator.vibrate) navigator.vibrate(20);
  $('sheet').hidden = false;
}
function fillFromScan(nd) {
  const e = f();
  e.name.value = nd.name; e.host.value = nd.host; e.kind.value = nd.kind === 'Server' ? 'Linux' : nd.kind; e.group.value = nd.group;
  e.ssh.checked = nd.ssh; e.sshPort.value = nd.sshPort; e.user.value = nd.user; e.ctrlUrl.value = nd.ctrlUrl; e.mac.value = nd.mac;
  e.agentPort.value = nd.agentPort || ''; e.agentKey.value = nd.agentKey; e.tsHost.value = nd.tsHost || ''; sshVis();
  $('e-title').textContent = 'New from QR';
}

// ---------- phones (computer): pair several phones, music and volume, find my phone ----------
let phones = [], live = {}, phoneTimer = null, phoneSig = '';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function refreshPhones() {
  if (WEB) return;
  if (!isDesktop) return;
  try { phones = (await invoke('pairing_info')).phones || []; } catch { phones = []; }
  try { live = {}; for (const x of await invoke('phone_sessions')) live[x.token] = x.info || {}; } catch {}
}
const sigPhones = () => JSON.stringify([phones.map((p) => p.token + p.name), live]);
async function openPhone() {
  clearInterval(phoneTimer);
  show('phone'); $('p-title').textContent = 'Phones';
  await paintPhones(true);
  phoneTimer = setInterval(async () => { if ($('phone').hidden) return clearInterval(phoneTimer); await paintPhones(false); }, 2500);
}
async function paintPhones(force) {
  await refreshPhones();
  const sig = sigPhones(); if (!force && sig === phoneSig) return; phoneSig = sig;
  const b = $('p-body'); b.textContent = '';
  const el = (html, cls) => { const d = document.createElement('div'); if (cls) d.className = cls; d.innerHTML = html; b.appendChild(d); return d; };
  const qrBox = async () => {
    const tc = await invoke('this_computer').catch(() => null);
    const bx = el('<b>' + (phones.length ? 'Pair another phone' : 'Connect your phone') + '</b><p>On the phone open Fleet, tap Add, then Scan a QR code, and scan this. It adds this computer to the phone and pairs the two. You can pair as many phones as you like; the code changes after each one.</p>', 'banner');
    if (tc) { const q = document.createElement('div'); q.className = 'qr'; q.innerHTML = tc.qr; bx.appendChild(q); }
  };
  if (!phones.length) await qrBox();
  else el('<b>What your phones can do here</b><p>Notifications from a phone show up on this computer on their own (turn it on in Fleet on the phone: Computer › Show phone notifications). While a phone is connected you can play, pause and skip its music, change its volume and make it ring. Computers you add on the phone are sent here too.</p>', 'banner');
  for (const ph of phones) {
    const st = live[ph.token], up = !!st;
    const card = el('<div class="pic">' + ico('phone') + '</div><div class="t"><div class="n"></div><div class="s"></div></div><div class="st"><i></i><span></span></div>', 'phero');
    card.querySelector('.n').textContent = ph.name || 'Phone';
    card.querySelector('.s').textContent = up ? (st.model || '') + (st.battery != null ? (st.model ? ' · ' : '') + 'battery ' + st.battery + '%' + (st.charging ? ', charging' : '') : '') : (ph.ip ? ph.ip : 'Paired');
    card.querySelector('.st').classList.add(up ? 'on' : 'off'); card.querySelector('.st span').textContent = up ? 'Connected' : 'Not connected';
    const send = (m, p) => invoke('phone_send', { token: ph.token, method: m, params: p || null }).catch((e) => toast(nice(e), 5000));
    if (up) {
      const md = st.media;
      const pl = el('<div class="t"><div class="n"></div><div class="s"></div></div><button data-c="previous" aria-label="Previous">' + ico('prev') + '</button><button data-c="toggle" aria-label="Play or pause">' + ico('play') + '</button><button data-c="next" aria-label="Next">' + ico('next') + '</button>', 'media pmedia');
      pl.querySelector('.n').textContent = md ? md.title || md.app : 'Nothing playing';
      pl.querySelector('.s').textContent = md ? (md.artist ? md.artist + ' · ' : '') + md.app + (md.playing ? '' : ' · paused') : 'Start music on the phone. To see titles, turn on Notification access in Fleet on the phone.';
      for (const x of pl.querySelectorAll('button')) x.onclick = () => send('media', { cmd: x.dataset.c });
      const vr = el('<span class="vl">Volume ' + (st.volume != null ? st.volume + '%' : '') + '</span><button data-d="down" aria-label="Quieter">−</button><button data-d="up" aria-label="Louder">+</button><button data-d="mute">Mute</button>', 'prow vrow');
      for (const x of vr.querySelectorAll('button')) x.onclick = () => send('vol', { dir: x.dataset.d });
    } else {
      el('<p class="small">Not connected. Open Fleet on the phone, on the same Wi-Fi as this computer. It connects by itself, and stays connected in the background after that.</p>', 'pnote');
    }
    const row = el('', 'prow');
    const mk = (label, fn, cls) => { const x = document.createElement('button'); x.className = 'btn ghost' + (cls ? ' ' + cls : ''); x.textContent = label; x.onclick = fn; row.appendChild(x); };
    if (up) mk(st.ringing ? 'Stop ringing' : 'Find my phone', () => send('find', { on: !st.ringing }));
    mk('Send text', () => ask('Send to ' + (ph.name || 'the phone'), [['Text']], 'Send', async ([t]) => { if (t) { await invoke('send_to_phone', { token: ph.token, text: t }); toast('Queued. The phone gets it while Fleet is open.', 3500, ''); } }));
    mk('Unpair', () => sheet('Unpair ' + (ph.name || 'this phone') + '?', [['Unpair', async () => { await invoke('forget_phone', { token: ph.token }); paintPhones(true); toast((ph.name || 'The phone') + ' unpaired on both ends.', 3500, ''); }, 'danger']], 'Both sides forget each other. The phone has to scan the code again to reconnect.'), 'danger');
  }
  if (phones.length) {
    const more = document.createElement('button'); more.className = 'btn ghost'; more.textContent = 'Pair another phone'; more.style.marginTop = '12px';
    more.onclick = async () => { more.remove(); await qrBox(); };
    b.appendChild(more);
  }
}
if (T.event) {
  T.event.listen('phone-session', () => { refreshPhones(); });
  T.event.listen('phone-event', () => { if (!$('phone').hidden) paintPhones(false); });
  T.event.listen('devices-changed', (e) => {
    const p = e.payload || {};
    load();
    if (p.added) toast((p.added === 1 ? '1 computer' : p.added + ' computers') + ' added from ' + (p.from || 'your phone'), 5000, '');
  });
}
$('p-back').onclick = () => { clearInterval(phoneTimer); show('list'); };
$('p-link').onclick = () => $('linkbtn').click();

// ---------- trackpad (phone): a pad for the mouse, click buttons and a keyboard button ----------
(function padInit() {
  const pad = $('v-pad'), P = new Map();
  const press = Abtn;
  const buzz = () => { if (navigator.vibrate) navigator.vibrate(8); };
  const moveBy = (dx, dy) => {
    const r = vw.rect || { w: vw.canvas.clientWidth, h: vw.canvas.clientHeight };
    const g = 1.4 + Math.min(Math.hypot(dx, dy) / 8, 2.2);
    vw.cx = Math.min(1, Math.max(0, (vw.cx == null ? 0.5 : vw.cx) + dx * g / r.w));
    vw.cy = Math.min(1, Math.max(0, (vw.cy == null ? 0.5 : vw.cy) + dy * g / r.h));
    sendMove({ x: vw.cx, y: vw.cy });
  };
  pad.oncontextmenu = (e) => e.preventDefault();
  pad.onpointerdown = (e) => {
    pad.setPointerCapture(e.pointerId); pad.classList.add('on');
    P.set(e.pointerId, { x: e.clientX, y: e.clientY, sx: e.clientX, sy: e.clientY, t0: Date.now(), moved: false });
    if (P.size === 1) {
      vw.peak = 1; vw.scrolled = false; vw.gt0 = Date.now();
      if (Date.now() - (vw.lastTap || 0) < 320) { vw.padDrag = true; press(272, true); buzz(); } // tap, then touch again and hold: drag
    } else { vw.peak = Math.max(vw.peak || 0, P.size); }
  };
  pad.onpointermove = (e) => {
    const p = P.get(e.pointerId); if (!p) return;
    const dx = e.clientX - p.x, dy = e.clientY - p.y; p.x = e.clientX; p.y = e.clientY;
    if (Math.hypot(e.clientX - p.sx, e.clientY - p.sy) > 8) p.moved = true;
    if (P.size === 1) { if (p.moved) moveBy(dx, dy); }
    else if (P.size >= 2) { vw.scrolled = vw.scrolled || p.moved; Asend('in.scroll', { dx: -dx * 0.25, dy: -dy * 0.25 }); }
  };
  const up = (e) => {
    const p = P.get(e.pointerId); if (!p) return;
    P.delete(e.pointerId);
    if (P.size === 0) {
      pad.classList.remove('on');
      const quick = Date.now() - vw.gt0 < 280;
      if (vw.padDrag) { press(272, false); vw.padDrag = false; vw.lastTap = 0; }
      else if (e.type === 'pointerup' && quick && !p.moved && vw.peak === 1) { press(272, true); press(272, false); vw.lastTap = Date.now(); }
      else if (e.type === 'pointerup' && quick && vw.peak === 2 && !vw.scrolled) { press(273, true); press(273, false); buzz(); }
    }
  };
  pad.onpointerup = up; pad.onpointercancel = up;
  const hold = (el, b) => {
    el.addEventListener('mousedown', (e) => e.preventDefault());
    el.onpointerdown = (e) => { e.preventDefault(); el.setPointerCapture(e.pointerId); el.classList.add('on'); press(b, true); buzz(); };
    const rel = () => { if (el.classList.contains('on')) { el.classList.remove('on'); press(b, false); } };
    el.onpointerup = rel; el.onpointercancel = rel; el.oncontextmenu = (e) => e.preventDefault();
  };
  hold($('vb-l'), 272); hold($('vb-r'), 273);
  const kb = $('vb-k'), t = $('v-text'), v = $('viewer');
  kb.addEventListener('mousedown', (e) => e.preventDefault());
  kb.onclick = () => { if (document.activeElement === t) t.blur(); v.classList.toggle('fk'); };
  t.addEventListener('focus', () => v.classList.add('kbd'));
  t.addEventListener('blur', () => v.classList.remove('kbd'));
  window.addEventListener('orientationchange', () => setTimeout(() => { if (!v.hidden) vdraw(); }, 150));
})();

// ---------- Fleet's own keyboard (phone) ----------
(function fleetKeys() {
  const box = $('v-kb'), v = $('viewer'), chars = [];
  const mk = (parent, label, o) => {
    const b = document.createElement('button'); b.className = 'fk-k' + (o.cls ? ' ' + o.cls : ''); b.textContent = label; if (o.m) b.dataset.m = o.m; if (o.flex) b.style.flex = o.flex; if (o.ch) { b.dataset.ch = o.ch; chars.push(b); }
    const fire = () => { if (o.m) setMod(o.m, !vw.mods[o.m]); else if (o.fn) o.fn(); else pressKey(o.sym); if (navigator.vibrate) navigator.vibrate(5); };
    let tm, iv;
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.onpointerdown = (e) => { e.preventDefault(); b.setPointerCapture(e.pointerId); b.classList.add('down'); fire(); if (o.rep) tm = setTimeout(() => { iv = setInterval(fire, 55); }, 380); };
    const end = () => { b.classList.remove('down'); clearTimeout(tm); clearInterval(iv); };
    b.onpointerup = end; b.onpointercancel = end; b.oncontextmenu = (e) => e.preventDefault();
    parent.appendChild(b); return b;
  };
  const row = (cls) => { const r = document.createElement('div'); r.className = 'fk-r ' + (cls || ''); box.appendChild(r); return r; };
  const r0 = row('scroll');
  mk(r0, 'Esc', { sym: SYM.esc, cls: 'fn' }); mk(r0, 'Tab', { sym: SYM.tab, cls: 'fn' });
  for (const [l, k] of [['←', 'left'], ['↑', 'up'], ['↓', 'down'], ['→', 'right']]) mk(r0, l, { sym: SYM[k], rep: true, cls: 'fn' });
  for (let i = 1; i <= 12; i++) mk(r0, 'F' + i, { sym: 0xffbd + i, cls: 'fn' });
  for (const [l, s] of [['Home', 0xff50], ['End', 0xff57], ['PgUp', 0xff55], ['PgDn', 0xff56], ['Ins', 0xff63], ['Del', 0xffff], ['PrtSc', 0xff61]]) mk(r0, l, { sym: s, cls: 'fn' });
  const letters = (s) => { const r = row(); for (const c of s) mk(r, c, { sym: c.charCodeAt(0), ch: c }); return r; };
  letters('1234567890-=');
  letters('qwertyuiop[]');
  letters("asdfghjkl;'");
  const r4 = row(); mk(r4, '⇧', { m: 'shift', flex: '1.5' }); for (const c of 'zxcvbnm,./') mk(r4, c, { sym: c.charCodeAt(0), ch: c }); mk(r4, '⌫', { sym: SYM.bksp, flex: '1.5', rep: true });
  const r5 = row(); mk(r5, 'Ctrl', { m: 'ctrl', flex: '1.3' }); mk(r5, 'Alt', { m: 'alt', flex: '1.1' }); mk(r5, 'Super', { m: 'super', flex: '1.4' });
  mk(r5, 'space', { sym: 0x20, flex: '4', rep: true }); mk(r5, '↵', { sym: SYM.enter, flex: '1.3' });
  mk(r5, 'Aa', { fn: () => { v.classList.remove('fk'); $('v-text').focus(); }, flex: '1.1', cls: 'fn' }); mk(r5, '⌄', { fn: () => v.classList.remove('fk'), flex: '1.1', cls: 'fn' });
  vw.refreshKeys = () => { const up = !!vw.mods.shift; for (const b of chars) b.textContent = up ? b.dataset.ch.toUpperCase() : b.dataset.ch; };
})();

// ---------- Back ----------
// Android's Back button, a browser's Back and the iPhone's swipe all follow the page history. Fleet keeps one
// entry there whenever something is open, so Back closes that thing instead of leaving the app.
function goBack() {
  if (scanning) { $('scancancel').click(); return; }
  if (!$('sheet').hidden) { $('sheet').hidden = true; return; }
  const open = [...document.querySelectorAll('.screen')].find((x) => !x.hidden);
  const via = { edit: 'e-cancel', term: 't-back', machine: 'm-back', viewer: 'v-close', link: 'l-back', phone: 'p-back', settings: 's-back', intro: 'i-skip' }[open && open.id];
  if (via === 'i-skip' && $('i-skip').hidden) $('i-next').click(); else if (via) $(via).click();
}
(function backInit() {
  let armed = false, undoing = false;
  const home = () => !$('list').hidden && $('sheet').hidden && !scanning;
  const sync = () => {
    if (undoing) return;
    if (!home() && !armed) { try { history.pushState({ fleet: 1 }, ''); armed = true; } catch {} }
    else if (home() && armed) { armed = false; undoing = true; history.back(); }
  };
  window.addEventListener('popstate', () => {
    if (undoing) { undoing = false; sync(); return; }
    armed = false; goBack(); sync();
  });
  const mo = new MutationObserver(() => sync());
  for (const el of [...document.querySelectorAll('.screen'), $('sheet'), $('scanbar')]) mo.observe(el, { attributes: true, attributeFilter: ['hidden'] });
})();
