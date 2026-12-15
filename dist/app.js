const T = window.__TAURI__;
const invoke = (c, a) => T.core.invoke(c, a);
const $ = (id) => document.getElementById(id);
const show = (id) => { for (const s of document.querySelectorAll('.screen')) s.hidden = s.id !== id; };
let devices = [], status = {}, editing = null, pollTimer = null;
const store = { get: (k) => { try { return localStorage.getItem(k); } catch { return null; } }, set: (k, v) => { try { localStorage.setItem(k, v); } catch {} } };
const groupOf = (d) => d.group || (d.kind === 'Server' ? 'server' : 'pc');
let tab = store.get('fleetTab') === 'server' ? 'server' : 'pc';

function toast(msg, ms = 3500) {
  const t = $('toast'); t.textContent = msg; t.hidden = false;
  clearTimeout(toast.t); toast.t = setTimeout(() => (t.hidden = true), ms);
}

// ---------- list ----------
async function load() {
  devices = await invoke('list_devices');
  render();
  refreshStatus();
}
function render() {
  const mine = devices.filter((d) => groupOf(d) === tab);
  for (const b of document.querySelectorAll('#tabs button')) {
    b.classList.toggle('on', b.dataset.g === tab);
    b.querySelector('.n').textContent = '(' + devices.filter((d) => groupOf(d) === b.dataset.g).length + ')';
  }
  const em = $('empty'); em.hidden = mine.length > 0;
  em.textContent = tab === 'pc' ? 'No personal computers yet. Tap + to add one, or scan its QR code.' : 'No servers yet. Tap + to add one, or scan its QR code.';
  const box = $('cards'); box.textContent = '';
  for (const d of mine) {
    const c = document.createElement('div'); c.className = 'card';
    const st = status[d.id];
    c.innerHTML = '<span class="dot ' + (st === true ? 'on' : st === false ? 'off' : '') + '"></span>' +
      '<div class="t"><div class="n"></div><div class="s"></div></div><div class="tags"></div>';
    c.querySelector('.n').textContent = d.name || d.host;
    c.querySelector('.s').textContent = d.host + ' · ' + (d.kind === 'Server' ? 'Linux' : d.kind || 'Linux');
    const tags = c.querySelector('.tags');
    if (d.ssh) tags.insertAdjacentHTML('beforeend', '<span class="tag">SSH</span>');
    if (d.ctrlUrl) tags.insertAdjacentHTML('beforeend', '<span class="tag">CTRL</span>');
    let timer = null, long = false;
    c.addEventListener('touchstart', () => { long = false; timer = setTimeout(() => { long = true; manage(d); }, 550); }, { passive: true });
    c.addEventListener('touchend', () => clearTimeout(timer));
    c.addEventListener('touchmove', () => clearTimeout(timer), { passive: true });
    c.addEventListener('contextmenu', (e) => { e.preventDefault(); });
    c.addEventListener('click', () => { if (!long) tap(d); });
    box.appendChild(c);
  }
}
async function refreshStatus() {
  await Promise.all(devices.map(async (d) => {
    const port = d.statusPort || (d.ssh ? d.sshPort || 22 : 80);
    try { status[d.id] = await invoke('check_port', { host: d.host, port }); } catch { status[d.id] = false; }
  }));
  if (!$('list').hidden) render();
}
function sheet(title, items) {
  const p = $('panel'); p.textContent = '';
  const h = document.createElement('h3'); h.textContent = title; p.appendChild(h);
  for (const [label, fn, cls] of items) {
    const b = document.createElement('button'); b.textContent = label; if (cls) b.className = cls;
    b.onclick = () => { $('sheet').hidden = true; if (fn) fn(); };
    p.appendChild(b);
  }
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel';
  x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  $('sheet').hidden = false;
}
function tap(d) {
  const opts = [];
  if (d.ssh) opts.push(['SSH terminal', () => openTerm(d)]);
  if (d.ctrlUrl) opts.push(['Remote control', () => openCtrl(d)]);
  if (opts.length === 1) return opts[0][1]();
  if (opts.length === 0) return edit(d);
  sheet(d.name || d.host, opts);
}
function manage(d) {
  const items = [['Edit', () => edit(d)]];
  if (d.mac) items.unshift(['Wake (Wake-on-LAN)', async () => {
    try { await invoke('wake', { mac: d.mac }); toast('Wake packet sent'); } catch (e) { toast(String(e)); }
  }]);
  if (d.ssh) items.unshift(['SSH terminal', () => openTerm(d)]);
  if (d.ctrlUrl) items.unshift(['Remote control', () => openCtrl(d)]);
  sheet(d.name || d.host, items);
}
async function openCtrl(d) {
  try { await invoke('open_url', { url: d.ctrlUrl.trim() }); }
  catch (e) { toast('Could not open it. For vnc:// or rdp:// links, install a VNC or RDP app. ' + e, 6000); }
}
for (const b of document.querySelectorAll('#tabs button')) b.onclick = () => { tab = b.dataset.g; store.set('fleetTab', tab); render(); };
$('add').onclick = () => {
  const items = [];
  if (T.barcodeScanner) items.push(['Scan a QR code', scanAny]);
  items.push(['Paste a link (fleet://add…)', () => ask('Paste the link', [['fleet://add?…']], 'Add', ([v]) => handleScan(v))]);
  items.push(['Enter by hand', () => edit(null)]);
  sheet(tab === 'pc' ? 'Add a personal computer' : 'Add a server', items);
};
$('help').onclick = () => intro(false);

// ---------- edit ----------
const f = () => $('form').elements;
function edit(d) {
  editing = d; const e = f();
  const v = d || { kind: 'Linux', ssh: true, sshPort: 22, group: tab };
  e.name.value = v.name || ''; e.host.value = v.host || ''; e.kind.value = v.kind === 'Server' ? 'Linux' : (v.kind || 'Linux'); e.group.value = groupOf(v);
  e.ssh.checked = !!v.ssh; e.sshPort.value = v.sshPort || 22; e.user.value = v.user || '';
  e.pass.value = v.pass || ''; e.key.value = v.key || ''; e.ctrlUrl.value = v.ctrlUrl || '';
  e.mac.value = v.mac || ''; e.statusPort.value = v.statusPort || '';
  $('e-title').textContent = d ? 'Edit machine' : 'New machine';
  $('e-delete').hidden = !d; sshVis(); show('edit');
}
function sshVis() { $('ssh-fields').hidden = !f().ssh.checked; }
$('form').elements.ssh.onchange = sshVis;
$('e-cancel').onclick = () => show('list');
$('e-save').onclick = async () => {
  const e = f();
  if (!e.host.value.trim()) return toast('Enter an address');
  const dev = {
    id: editing ? editing.id : '', name: e.name.value.trim(), host: e.host.value.trim(), kind: e.kind.value, group: e.group.value,
    ssh: e.ssh.checked, sshPort: parseInt(e.sshPort.value) || 22, user: e.user.value.trim(), pass: e.pass.value,
    key: e.key.value, hostKey: '', ctrlUrl: e.ctrlUrl.value.trim(), mac: e.mac.value.trim(),
    statusPort: parseInt(e.statusPort.value) || 0,
  };
  try { await invoke('save_device', { device: dev }); } catch (x) { return toast(String(x)); }
  tab = dev.group; store.set('fleetTab', tab);
  show('list'); load();
};
$('e-delete').onclick = () => sheet('Delete ' + (editing.name || editing.host) + '?', [['Delete', async () => {
  await invoke('delete_device', { id: editing.id }); show('list'); load();
}, 'danger']]);

// ---------- terminal ----------
let term, fit, sid = null, unlisten = null, ctrlOn = false;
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

async function openTerm(d) {
  show('term'); $('t-title').textContent = d.name || d.host; $('t-state').textContent = 'connecting…';
  $('xt').textContent = ''; setCtrl(false);
  term = new Terminal({ fontSize: 13, cursorBlink: true, fontFamily: 'monospace', scrollback: 5000, theme: { background: '#000000' } });
  fit = new FitAddon.FitAddon(); term.loadAddon(fit); term.open($('xt')); fit.fit();
  term.onData(typed);
  const b64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
  const notes = [];
  try {
    sid = await invoke('ssh_open', { id: d.id, cols: term.cols, rows: term.rows });
  } catch (e) { $('t-state').textContent = 'failed'; term.write('\r\n' + e + '\r\n'); return; }
  unlisten = await T.event.listen('ssh-' + sid, (ev) => {
    const { kind, data } = ev.payload;
    if (kind === 'data') { $('t-state').textContent = 'connected'; term.write(b64(data)); }
    else if (kind === 'info') term.write('\x1b[90m' + data + '\x1b[0m\r\n');
    else if (kind === 'error') { $('t-state').textContent = 'failed'; term.write('\r\n\x1b[31m' + data + '\x1b[0m\r\n'); sid = null; }
    else if (kind === 'close') { $('t-state').textContent = 'closed'; term.write('\r\n\x1b[90m[connection closed]\x1b[0m\r\n'); sid = null; }
  });
  term.focus();
}
async function closeTerm() {
  if (sid) invoke('ssh_close', { sid }); sid = null;
  if (unlisten) { unlisten(); unlisten = null; }
  if (term) { term.dispose(); term = null; }
  show('list'); refreshStatus();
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
pollTimer = setInterval(() => { if (!$('list').hidden && !document.hidden) refreshStatus(); }, 15000);

// ---------- link: phone <-> computer ----------
let isDesktop = false, linkTimer = null, inboxTimer = null;
document.addEventListener('visibilitychange', () => { if (!document.hidden && !$('link').hidden && !isDesktop) renderLink(); });
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
function box(html) { const d = document.createElement('div'); d.className = 'box'; d.innerHTML = html; $('l-body').appendChild(d); return d; }
function btn(parent, label, fn, cls) { const b = document.createElement('button'); b.textContent = label; if (cls) b.className = cls; b.onclick = fn; parent.appendChild(b); return b; }
function ask(title, fields, ok, go) {
  const p = $('panel'); p.textContent = '';
  const h = document.createElement('h3'); h.textContent = title; p.appendChild(h);
  const els = fields.map(([ph, val, mode]) => { const i = document.createElement('input'); i.placeholder = ph; i.value = val || ''; if (mode) i.inputMode = mode; i.style.marginBottom = '8px'; p.appendChild(i); return i; });
  const b = document.createElement('button'); b.textContent = ok; b.style.textAlign = 'center'; b.style.background = '#0a84ff';
  b.onclick = () => { $('sheet').hidden = true; go(els.map((e) => e.value.trim())); }; p.appendChild(b);
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel'; x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  $('sheet').hidden = false;
}
async function openLink() {
  show('link'); await renderLink();
  clearInterval(linkTimer);
  if (isDesktop) linkTimer = setInterval(() => { if (!$('link').hidden && $('sheet').hidden) renderLink(); }, 4000);
}
async function renderLink() { if (isDesktop) await renderDesktopLink(); else await renderPhoneLink(); }
async function renderDesktopLink() {
  $('l-title').textContent = 'Phone';
  const info = await invoke('pairing_info');
  $('l-body').textContent = '';
  const b = box('<b>Pair a phone</b><p>On the phone open Fleet, tap ⇄ and scan this QR code. You only do this once; the phone stays paired until you unpair or delete the app.</p>' +
    '<div class="qr">' + info.qr + '</div><p style="text-align:center">or enter this code:</p><p>Address: <b>' + esc(info.ips.join('  or  ')) + '</b></p><div class="code">' + esc(info.code) + '</div>');
  btn(b, 'New code', async () => { await invoke('new_code'); renderLink(); });
  if (!info.phones.length) box('<p>No phones paired yet.</p>');
  for (const ph of info.phones) {
    const c = box('<b>' + esc(ph.name) + '</b><p>' + esc(ph.ip || 'address unknown') + (ph.adb ? ' · screen control set up' : ' · screen control not set up') + '</p>');
    btn(c, 'Mirror and control the screen', async () => {
      const serial = ph.adb || '';
      if (!serial) return toast('Set up screen control first');
      try { await invoke('adb_connect', { serial }); await invoke('mirror', { serial }); toast('Opening the phone window…'); } catch (e) { toast(String(e), 6000); }
    }, 'pri');
    btn(c, 'Set up screen control (Wireless debugging)', () => {
      toast('On the phone: Settings › Developer options › Wireless debugging › Pair device with pairing code', 9000);
      ask('Pair with Wireless debugging', [['Phone address', ph.ip, 'text'], ['Pairing port (from the pairing dialog)', '', 'numeric'], ['Pairing code', '', 'numeric'], ['Connect port (main Wireless debugging screen)', '', 'numeric']], 'Pair and connect', async ([host, pp, code, cp]) => {
        try { const serial = await invoke('adb_setup', { host, pairPort: pp, code, connectPort: cp }); await invoke('set_phone_adb', { token: ph.token, serial }); toast('Screen control is ready'); renderLink(); } catch (e) { toast(String(e), 8000); }
      });
    });
    btn(c, 'Change connect address…', () => ask('ADB address (ip:port)', [['ip:port', ph.adb]], 'Save', async ([v]) => { await invoke('set_phone_adb', { token: ph.token, serial: v }); renderLink(); }));
    btn(c, 'Send text to the phone', () => ask('Send to ' + ph.name, [['Text']], 'Send', async ([t]) => { if (t) { await invoke('send_to_phone', { token: ph.token, text: t }); toast('Queued. The phone gets it while Fleet is open.'); } }));
    btn(c, 'Unpair', async () => { await invoke('forget_phone', { token: ph.token }); renderLink(); });
  }
}
async function renderPhoneLink() {
  $('l-title').textContent = 'Computer';
  const dl = await invoke('desktop_link');
  $('l-body').textContent = '';
  if (dl) {
    const b = box('<b>Paired with ' + esc(dl.name) + '</b><p>' + esc(dl.host) + ':' + dl.port + '</p><p>Keep Fleet open to receive text sent from the computer. Screen control is set up on the computer.</p>');
    btn(b, 'Add the computer’s machines here', async () => {
      try {
        const list = await invoke('desktop_devices'); let n = 0;
        for (const d of list) {
          if (devices.some((x) => x.host === d.host && x.name === d.name)) continue;
          d.id = ''; await invoke('save_device', { device: d }); n++;
        }
        await load(); toast(n + ' added. Passwords are not copied, so add them in each machine.', 6000);
      } catch (e) { toast(String(e), 6000); }
    }, 'pri');
    btn(b, 'Unpair', async () => { await invoke('unpair_desktop'); startInbox(); renderLink(); });
  } else {
    const b = box('<b>Pair with a computer</b><p>Open Fleet on the computer, tap ⇄, and scan the QR code. You only pair once.</p>');
    btn(b, 'Scan QR code', scanAny, 'pri');
    b.insertAdjacentHTML('beforeend', '<p style="margin-top:14px">Or enter it by hand:</p>');
    const h = document.createElement('input'); h.placeholder = 'Computer address, e.g. 192.168.1.157'; h.autocapitalize = 'none'; b.appendChild(h);
    const c = document.createElement('input'); c.placeholder = '6-digit code'; c.inputMode = 'numeric'; b.appendChild(c);
    btn(b, 'Pair', () => doPair(h.value.split(',').map((x) => x.trim()).filter(Boolean), c.value.trim()));
  }
  if (dl) notifBox();
}
async function doPair(hosts, code) {
  try { const name = await invoke('pair_with', { hosts, port: null, code }); toast('Paired with ' + name); startInbox(); renderLink(); }
  catch (e) { toast(String(e), 6000); }
}
let scanning = false;
async function scanAny() {
  const bs = T.barcodeScanner;
  if (!bs) return toast('QR scanning is not available here');
  try {
    let p = await bs.checkPermissions(); if (p !== 'granted') p = await bs.requestPermissions();
    if (p !== 'granted') return toast('Camera permission is needed to scan');
    scanning = true; document.body.classList.add('scanning'); $('scanbar').hidden = false;
    const r = await bs.scan({ windowed: true, formats: ['QR_CODE'] });
    stopScan();
    await handleScan(r.content);
  } catch (e) { stopScan(); if (!/cancel/i.test(String(e))) toast('Scan failed: ' + e); }
}
function stopScan() { scanning = false; document.body.classList.remove('scanning'); $('scanbar').hidden = true; }
$('scancancel').onclick = async () => { try { await T.barcodeScanner.cancel(); } catch {} stopScan(); };
const scanQr = scanAny;
async function handleScan(text) {
  text = (text || '').trim();
  if (text.startsWith('fleet://pair')) {
    const u = new URL(text.replace('fleet://', 'http://'));
    return doPair((u.searchParams.get('h') || '').split(',').filter(Boolean), u.searchParams.get('c') || '');
  }
  if (text.startsWith('fleet://add')) {
    const q = new URL(text.replace('fleet://', 'http://')).searchParams;
    const kind = q.get('k') || 'Linux';
    const nd = {
      id: '', name: q.get('n') || '', host: q.get('h') || '', kind, group: q.get('g') === 'server' ? 'server' : 'pc',
      ssh: q.get('s') !== '0', sshPort: parseInt(q.get('p')) || 22, user: q.get('u') || '', pass: '', key: '', hostKey: '',
      ctrlUrl: q.get('c') || '', mac: q.get('m') || '', statusPort: 0,
    };
    if (!nd.host) return toast('That QR code has no address');
    const old = devices.find((x) => x.host === nd.host && (x.sshPort || 22) === nd.sshPort);
    if (old) { toast('Already added. Opening it.'); return edit(old); }
    tab = nd.group; store.set('fleetTab', tab); render();
    edit(null); const e = f();
    e.name.value = nd.name; e.host.value = nd.host; e.kind.value = nd.kind === 'Server' ? 'Linux' : nd.kind; e.group.value = nd.group;
    e.ssh.checked = nd.ssh; e.sshPort.value = nd.sshPort; e.user.value = nd.user; e.ctrlUrl.value = nd.ctrlUrl; e.mac.value = nd.mac; sshVis();
    $('e-title').textContent = 'Added from QR';
    toast('Details filled in. Add the password (or a key) and tap Save.', 6000);
    return;
  }
  toast('That is not a Fleet QR code');
}
function notifBox() {
  const N = window.FleetNative; if (!N) return;
  const b = box('<b>Show phone notifications on the computer</b>');
  const on = N.notifAccess();
  b.insertAdjacentHTML('beforeend', '<p>' + (on ? 'Notification access is on.' : 'Needs Notification access: tap below, then switch on Fleet.') + '</p>');
  if (!on) btn(b, 'Grant notification access', () => N.openNotifSettings(), 'pri');
  btn(b, N.mirrorOn() ? 'Sending notifications: ON (tap to turn off)' : 'Sending notifications: OFF (tap to turn on)', () => { N.setMirror(!N.mirrorOn()); renderLink(); });
  b.insertAdjacentHTML('beforeend', '<p>Ongoing and private notifications are skipped.</p>');
}
function startInbox() {
  clearInterval(inboxTimer);
  inboxTimer = setInterval(async () => {
    if (document.hidden || isDesktop) return;
    try {
      const msgs = await invoke('inbox_poll');
      for (const m of msgs) sheet('From the computer', [[m.length > 80 ? m.slice(0, 80) + '…' : m, null], ['Copy', () => navigator.clipboard && navigator.clipboard.writeText(m)]]);
    } catch {}
  }, 3000);
}
$('linkbtn').onclick = openLink;
$('l-back').onclick = () => { clearInterval(linkTimer); show('list'); };
(async () => { isDesktop = await invoke('is_desktop'); if (!isDesktop) startInbox(); })();

show('list'); load();


// ---------- intro ----------
function intro(first) {
  const mobile = !!T.barcodeScanner;
  const slides = [
    ['🛰️', 'Welcome to Fleet', '<p>One app for all your computers and servers.</p><p>See which are online, open a terminal, wake a sleeping PC, or jump into remote desktop, from your phone or your computer.</p>'],
    ['📷', 'Add a machine with a QR code', '<div class="step"><b>1</b><span>On the machine, open a terminal and run:</span></div><code>fleet-qr</code><div class="step"><b>2</b><span>' + (mobile ? 'Here, tap + then Scan a QR code and point the camera at the terminal.' : 'On your phone, open Fleet, tap + and scan the code it shows.') + '</span></div><div class="step"><b>3</b><span>Check the details, enter the password once, tap Save.</span></div><p class="dim" style="font-size:14px">The QR code never contains passwords. Don’t have <i>fleet-qr</i> yet? See the last page.</p>'],
    ['🗂️', 'Two tabs', '<p><b>Personal computers</b> are your desktops and laptops.</p><p><b>Servers</b> are the machines that run all the time.</p><p>fleet-qr picks the right tab for you, and you can change it on any machine under Edit.</p>'],
    ['⇄', 'Connect phone and computer', '<p>Install Fleet on your computer too, then tap ⇄ on both to pair once with a QR code.</p><p>After that the phone can show its notifications on the computer, receive text from it, and be mirrored and controlled from the computer’s screen.</p>'],
    ['💻', 'Install on Linux', '<p>Personal computer (app + fleet-qr):</p><code>gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash</code><p>Server (just fleet-qr, no screen needed):</p><code>gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash -s -- --server</code><p class="dim" style="font-size:14px">Needs the GitHub CLI logged in, because the repo is private. Tap a command to select it.</p>'],
  ];
  let i = 0;
  const draw = () => {
    const [ic, h, body] = slides[i];
    $('slides').innerHTML = '<div class="big">' + ic + '</div><h2>' + h + '</h2>' + body;
    $('dots').innerHTML = slides.map((_, k) => '<i class="' + (k === i ? 'on' : '') + '"></i>').join('');
    $('i-next').textContent = i === slides.length - 1 ? (first ? 'Get started' : 'Done') : 'Next';
    $('i-skip').style.visibility = i === slides.length - 1 ? 'hidden' : 'visible';
  };
  const done = () => { store.set('fleetIntro', '2'); show('list'); };
  $('i-next').onclick = () => { if (i < slides.length - 1) { i++; draw(); } else done(); };
  $('i-skip').onclick = done;
  draw(); show('intro');
}
if (store.get('fleetIntro') !== '2') intro(true);
