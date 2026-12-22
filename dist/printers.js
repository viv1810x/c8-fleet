// 3D printers: the Printers tab, finding and adding a printer, and the printer's own screen.
//
// Everything a printer is asked goes through one request, printer_call (the work is done by the
// fleet-printers crate). It runs on this device, or, when the printer cannot be reached from here
// (the phone is away from home), on a computer at home that runs Fleet Agent: the printer's "via".
// Nothing here is a stream: the picture of the model and the camera are asked for again and again,
// each request only after the one before it has been answered, so a slow link just means fewer pictures.
//
// This file only defines things; app.js (loaded after it) calls in.

const PKIND = { moonraker: 'Klipper', octoprint: 'Print server', prusalink: 'Prusa', sdcp: 'Elegoo', bambu: 'Bambu Lab', creality: 'Creality' };
// what a printer's password is called, and where the person finds it
const pKeyName = (d) => (d.printer === 'prusalink' ? 'password' : d.printer === 'bambu' ? 'access code' : 'key');
const pKeyTitle = (d) => (d.printer === 'prusalink' ? 'PrusaLink password' : d.printer === 'bambu' ? 'Access code' : 'API key');
// what a person should know before a print is started from here
const pStartNote = (d) => (d.printer === 'bambu' ? ' With a filament changer, Fleet starts the print with the filament in its first slot.' : '');
const pKeyWhere = (d) => (d.printer === 'prusalink' ? 'It is shown on the printer’s screen under Settings, Network, PrusaLink.' : d.printer === 'bambu' ? 'It is shown on the printer’s screen: Settings, then the network (or LAN Only Mode) page.' : '');
const pstat = {}, proute = {};
let pgen = 0;
// closes the large view of a model, while one is open
let pvClose = null;
const isPrinter = (d) => !!d && d.group === 'printer';
const pcfg = (d) => ({ printer: d.printer, host: d.host, printerPort: d.printerPort || 0, printerKey: d.printerKey || '', printerId: d.printerId || '', cam: d.cam || '' });
const pLocal = (cfg, method, params) => invoke('printer_call', { cfg, method, params: params || {} });
const pVia = (id, cfg, method, params) => invoke('agent_call', { id, method: 'printer.call', params: { cfg, method, params: params || {} } });
const pAgents = () => devices.filter((x) => x.agentKey && !isPrinter(x));
const pName = (d) => d.name || d.host;
const usbCam = (s) => /^\/dev\/video\d+$/.test(s || '') || s === 'test'; // "test": a pretend camera, for the tests
const fmtDur = (s) => { s = Math.max(0, Math.round(s)); const h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60); return h ? h + 'h ' + m + 'm' : m ? m + ' min' : s + ' s'; };
const fmtSize = (n) => (n >= 1e9 ? (n / 1e9).toFixed(1) + ' GB' : n >= 1e6 ? (n / 1e6).toFixed(1) + ' MB' : n >= 1e3 ? Math.round(n / 1e3) + ' KB' : n + ' B');
const fmtWhen = (t) => { if (!t) return ''; const d = new Date(t * 1000), now = new Date(); return d.toDateString() === now.toDateString() ? d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : d.toLocaleDateString([], { day: 'numeric', month: 'short', year: d.getFullYear() === now.getFullYear() ? undefined : 'numeric' }); };

// A computer with an older Fleet Agent may still call a print server by its maker's name; Fleet does not.
const THEIRS = new RegExp('\\b' + 'Octo' + 'Print' + '\\b', 'g');
const noName = (t) => String(t || '').replace(THEIRS, 'the print server').replace(/^the print server/, 'The print server');
// What went wrong, in words. Requests that went through a computer at home fail in that computer's words.
function perr(e, d) {
  const s = String((e && e.message) || e || '');
  if (/unknown (request|method)|printer\.call/i.test(s)) return 'That computer runs an older Fleet Agent. Update Fleet Agent on it (1.2 or newer) to reach printers through it.';
  if (/does not know printers of the kind/i.test(s) && d && d.via) return 'That computer runs an older Fleet Agent, which does not know this kind of printer yet. Update Fleet Agent on it (2.0 or newer).';
  if (s.startsWith('AGENT:')) return agentErr(s, d && devices.find((x) => x.id === d.via));
  return noName(s.length > 260 ? s.slice(0, 260) + '…' : s || 'Something went wrong');
}

// One request to a printer, the way that worked last (or the way given).
function PR(d, method, params, how) {
  how = how || proute[d.id] || 'direct';
  return how === 'via' && d.via ? pVia(d.via, pcfg(d), method, params) : pLocal(pcfg(d), method, params);
}

// How the printer is. The way that worked last is asked first. When that fails, or none is known yet, it is
// asked from here and through the computer at home at the same time, and the first to answer is the way from then on.
async function pStatus(d) {
  const ask = (how) => PR(d, 'status', null, how).then((st) => ({ how, st: st || {} }), (e) => ({ how, failed: true, st: { online: false, state: 'offline', stateText: 'Offline', msg: perr(e, d) } }));
  if (!d.via || !devices.some((x) => x.id === d.via)) return (await ask('direct')).st;
  if (proute[d.id]) { const r = await ask(proute[d.id]); if (r.st.online !== false) return r.st; }
  const both = ['direct', 'via'].map(ask);
  const won = await new Promise((done) => { let left = both.length; for (const p of both) p.then((r) => { if (r.st.online !== false) done(r); else if (!--left) done(null); }); });
  if (won) { proute[d.id] = won.how; return won.st; }
  delete proute[d.id];
  const [here, there] = await Promise.all(both), pc = pName(devices.find((x) => x.id === d.via));
  return { ...here.st, msg: (here.st.msg || 'Cannot reach the printer from here.') + ' ' + (there.failed ? 'Going through ' + pc + ' did not work either: ' + there.st.msg : pc + ' cannot reach it either.') };
}
const pDirectTry = {};
async function refreshPrinter(d) {
  const st = await pStatus(d); pstat[d.id] = st; status[d.id] = st.online !== false;
  if (proute[d.id] === 'via' && Date.now() - (pDirectTry[d.id] || 0) > 45000) { // back home? then the direct way is the quicker one
    pDirectTry[d.id] = Date.now();
    pLocal(pcfg(d), 'status').then((s) => { if (s && s.online !== false && proute[d.id] === 'via') delete proute[d.id]; }).catch(() => {});
  }
  return st;
}

// One picture from the printer's camera: its own, an address, or a USB camera on a computer.
function pSnap(d) {
  if (usbCam(d.cam)) return d.camVia ? pVia(d.camVia, pcfg(d), 'snap') : pLocal(pcfg(d), 'snap');
  return PR(d, 'snap');
}

// Other people's names are used only to say what Fleet can be used with.
function pMarks() {
  const el = document.createElement('div'); el.className = 'pmarks';
  el.textContent = 'Fleet can be used with printers that run Klipper (through Moonraker) or PrusaLink, with Elegoo, Bambu Lab and Creality printers, and with a print server on a small computer next to the printer. It is an independent app, not made, supported or endorsed by any of them; their names belong to their owners.';
  return el;
}

// ---------- the list ----------
const pBusy = (st) => !!st && (st.state === 'printing' || st.state === 'paused');
const pWhere = (d) => (OPT.on('showAddr') ? d.host + ' · ' : '') + (PKIND[d.printer] || 'Printer');
function pLine(d, st) {
  if (!st) return pWhere(d);
  if (pBusy(st)) return Math.round((st.progress || 0) * 100) + '%' + (st.left ? ' · ' + fmtDur(st.left) + ' left' : '') + (st.file ? ' · ' + st.file : '');
  if (st.state === 'finished' && st.file) return 'Finished ' + st.file;
  if (st.online !== false && st.msg) return noName(st.msg);
  return pWhere(d);
}
function pPill(st) {
  if (!st) return ['', '…'];
  if (st.online === false) return ['off', 'Offline'];
  if (st.state === 'error') return ['warn', st.stateText || 'Error'];
  if (st.state === 'offline') return ['warn', st.stateText || 'Not connected'];
  return ['on', st.state === 'finished' ? 'Done' : st.stateText || 'Ready'];
}
function printerCard(d) {
  const st = pstat[d.id], c = document.createElement('div'); c.className = 'card'; c.setAttribute('role', 'button'); c.tabIndex = 0; c.dataset.id = d.id;
  const [cls, txt] = pPill(st);
  c.innerHTML = '<div class="ico">' + ico('printer') + '</div><div class="t"><div class="n"></div><div class="s"></div>' +
    (pBusy(st) ? '<div class="bar-s"><i style="width:' + Math.round((st.progress || 0) * 100) + '%"></i></div>' : '') + '</div>' +
    '<div class="st ' + cls + '"><i></i><span></span></div><button class="more" aria-label="More">' + ico('more') + '</button>';
  if (DESK) c.oncontextmenu = (e) => { e.preventDefault(); managePrinter(d); };
  if (tintOf(d)) { c.classList.add('tinted'); c.style.setProperty('--tint', tintOf(d)); }
  c.querySelector('.n').textContent = pName(d); if (pinned(d)) c.querySelector('.n').insertAdjacentHTML('afterbegin', '<i class="pin"></i>');
  c.querySelector('.s').textContent = pLine(d, st); c.querySelector('.st span').textContent = txt;
  c.querySelector('.more').onclick = (e) => { e.stopPropagation(); managePrinter(d); };
  c.onclick = () => openPrinter(d);
  c.onkeydown = (e) => { if (e.key === 'Enter' && e.target === c) openPrinter(d); };
  return c;
}
function managePrinter(d) {
  sheet(pName(d), [['Open', () => openPrinter(d), '', 'printer'], [pinned(d) ? 'Unpin from the top' : 'Pin to the top', () => togglePin(d), '', 'pin'], ['Colour', () => chooseTint(d), '', 'layers'], ['Settings', () => editPrinter(d), '', 'gear']], d.host + ' · ' + (PKIND[d.printer] || 'Printer'));
}

// ---------- small panels ----------
// A panel in the bottom sheet that this file fills itself. `open()` tells whether it is still the one on screen
// (not cancelled, and not replaced by another sheet), so that whatever was waiting behind it can stop.
function pPanel(title, sub) {
  const p = $('panel'); p.textContent = ''; const mark = {}; p._mark = mark;
  const h = document.createElement('h3'); h.textContent = title; p.appendChild(h);
  const s = document.createElement('div'); s.className = 'sub'; s.textContent = sub || ''; s.hidden = !sub; p.appendChild(s);
  const body = document.createElement('div'); body.className = 'pbody'; p.appendChild(body);
  const foot = document.createElement('div'); p.appendChild(foot);
  const x = document.createElement('button'); x.textContent = 'Cancel'; x.className = 'cancel'; x.onclick = () => ($('sheet').hidden = true); p.appendChild(x);
  $('sheet').hidden = false;
  return { body, foot, sub: (t) => { s.textContent = t; s.hidden = !t; }, title: (t) => (h.textContent = t), open: () => !$('sheet').hidden && p._mark === mark && h.isConnected, close: () => { if (p._mark === mark && h.isConnected) $('sheet').hidden = true; },
    button: (label, fn, icon, cls) => { const b = document.createElement('button'); if (cls) b.className = cls; b.innerHTML = (icon ? ico(icon) : '') + '<span></span>'; b.querySelector('span').textContent = label; b.onclick = fn; body.appendChild(b); return b; },
    wait: (t) => { body.innerHTML = '<div class="pwait"><div class="spin"></div><span></span></div>'; body.querySelector('span').textContent = t; } };
}

// ---------- adding a printer ----------
// Looks on the network, shows what it found; one tap adds it. A key is only asked for when the printer wants one.
async function addPrinterFlow(viaId) {
  const via = viaId ? devices.find((x) => x.id === viaId) : null;
  const pn = pPanel('Add a printer', via ? 'Looking from ' + pName(via) + '…' : 'Looking for printers on this network…');
  pn.wait('This takes a few seconds.'); pn.foot.appendChild(pMarks());
  let found = [], why = '';
  try { found = (await (via ? pVia(via.id, {}, 'discover') : pLocal({}, 'discover'))).found || []; } catch (e) { why = perr(e, { via: viaId }); }
  if (!pn.open()) return;
  pn.body.textContent = '';
  pn.sub(found.length ? 'Tap a printer to add it.' : why || 'No printer answered. It may be off, on another network, or of a kind Fleet does not know yet.');
  for (const f of found) {
    const have = devices.some((x) => isPrinter(x) && x.printer === f.printer && x.host === f.host);
    const b = pn.button(f.name || 'Printer at ' + f.host, () => { if (!have) addFound(f, viaId); }, 'printer', 'prow2' + (have ? ' have' : ''));
    const s = document.createElement('small'); s.textContent = (PKIND[f.printer] || 'Printer') + (f.model && f.model !== PKIND[f.printer] && f.printer !== 'octoprint' ? ' ' + f.model : '') + (f.name ? ' · ' + f.host : '') + (have ? ' · already added' : ''); b.querySelector('span').appendChild(s);
  }
  pn.button('Enter the address by hand', () => addByAddress(viaId), 'edit');
  if (!via) { const ag = pAgents(); if (ag.length) pn.button('Look from one of my computers', () => sheet('Look from which computer?', ag.map((a) => [pName(a), () => addPrinterFlow(a.id), '', 'monitor']), 'For a printer on another network than this device, for example when you are away from home. The computer needs Fleet Agent 1.2 or newer.'), 'monitor'); }
}
function addByAddress(viaId) {
  ask('Printer address', [['192.168.1.50 or its name']], 'Find it', async ([host]) => {
    if (!host) return toast('Enter the printer’s address first', 3000, '');
    const pn = pPanel('Add a printer', 'Asking ' + host + ' what it is…'); pn.wait('One moment.');
    try { const f = await (viaId ? pVia(viaId, {}, 'probe', { host }) : pLocal({}, 'probe', { host })); if (pn.open()) addFound(f, viaId); }
    catch (e) { pn.close(); toast(perr(e, { via: viaId }), 8000); }
  }, { sub: 'The address is on the printer’s screen, usually under Network or Wi-Fi.' });
}
async function addFound(f, viaId) {
  if (f.unsupported) { $('sheet').hidden = true; return toast(f.unsupported, 9000); }
  const dev = { id: '', name: f.name || '3D printer', host: f.host, kind: 'Printer', group: 'printer', ssh: false, printer: f.printer, printerPort: f.port || 0, printerKey: '', printerId: f.id || '', cam: '', camVia: '', via: viaId || '' };
  const how = viaId ? 'via' : 'direct';
  const finish = async (key) => {
    dev.printerKey = key || '';
    const pn = pPanel('Adding ' + dev.name, ''); pn.wait('Checking that it answers…');
    let st = null;
    try { st = await PR(dev, 'status', { adding: true }, how); } catch (e) { st = { online: false, msg: perr(e, dev) }; }
    if (!pn.open()) return;
    if (st && st.needsKey) { pn.close(); toast(st.msg || 'The printer did not accept that ' + pKeyName(dev) + '.', 7000); return needKey(st.msg); }
    if (!st || st.online === false) { pn.close(); return toast((st && st.msg) || 'The printer did not answer.', 8000); }
    if (st.name && !f.name) dev.name = st.name;
    try { await invoke('save_device', { device: dev }); } catch (e) { pn.close(); return toast(nice(e)); }
    pn.close(); tab = 'printer'; store.set('fleetTab', tab); await load();
    const saved = devices.find((x) => isPrinter(x) && x.printer === dev.printer && x.host === dev.host);
    if (!saved) return;
    proute[saved.id] = how; pstat[saved.id] = st; status[saved.id] = true;
    toast('Added ' + pName(saved), 3500, ''); openPrinter(saved);
    if (!viaId) findVia(saved);
  };
  const needKey = (why) => {
    if (dev.printer === 'octoprint') return octoKey(dev, how, finish);
    const label = pKeyName(dev);
    ask(pKeyTitle(dev), [[label[0].toUpperCase() + label.slice(1), '', 'text', 'password']], 'Add printer', ([k]) => (k ? finish(k.trim()) : toast('Enter it first', 3000, '')),
      { sub: why || pKeyWhere(dev) || 'This printer asks for an API key. You find it in Mainsail or Fluidd under Settings.' });
  };
  if (f.needsKey) needKey(); else finish('');
}
// A print server hands out a key itself once "Allow" is pressed on its page.
async function octoKey(dev, how, done) {
  const pn = pPanel('Allow Fleet on the print server', 'Asking the print server…'); pn.wait('One moment.');
  const paste = () => ask('API key of the print server', [['Key', '', 'text', 'password']], 'Use this key', ([k]) => (k ? done(k) : toast('Paste the key first', 3000, '')), { sub: 'On the print server’s own page: Settings, Application Keys. Make one for Fleet and paste it here.' });
  let t;
  try { t = await PR(dev, 'auth_begin', null, how); } catch (e) { if (!pn.open()) return; pn.close(); toast(perr(e, dev), 8000); return paste(); }
  if (!pn.open()) return;
  if (!t.token) return paste();
  pn.sub('Open the print server’s own page in a browser (signed in). It shows “Fleet wants access”. Press Allow there; this continues by itself.');
  pn.wait('Waiting for you to press Allow…');
  pn.button('Paste a key instead', paste, 'paste');
  for (let i = 0; i < 150 && pn.open(); i++) {
    await sleep(1500);
    let r; try { r = await PR(dev, 'auth_poll', { token: t.token }, how); } catch { continue; }
    if (!pn.open()) return;
    if (r.state === 'ok') return done(r.key);
    if (r.state === 'denied') { pn.close(); return toast('The print server did not allow it. Try again, or paste a key.', 7000); }
  }
  if (pn.open()) { pn.close(); toast('Nobody pressed Allow on the print server’s page. Try again when you are at it.', 7000, ''); }
}
// After a printer was added from here: is there a computer with Fleet Agent that reaches it too? Then the
// printer can be used through that computer when this device is away from home.
async function findVia(d) {
  if (d.via) return;
  const ok = await Promise.all(pAgents().map(async (a) => { try { const st = await pVia(a.id, pcfg(d), 'status', { adding: true }); return st && st.online !== false ? a : null; } catch { return null; } }));
  const a = ok.find(Boolean);
  if (!a) return;
  // (the printer as it is stored now gets it, not as it was when the asking began: it may have been renamed meanwhile)
  let now; try { now = (await invoke('list_devices')).find((x) => x.id === d.id); } catch { return; }
  if (!now || now.via) return;
  // (the list may have been read anew while this was being saved: the printer as it is in the list now gets it too)
  try { await invoke('save_device', { device: { ...now, via: a.id } }); for (const x of [now, d, devices.find((y) => y.id === d.id)]) if (x) x.via = a.id; toast('Away from home, Fleet reaches ' + pName(d) + ' through ' + pName(a) + '.', 5000, ''); } catch {}
}

// ---------- the printer's settings ----------
function editPrinter(d) {
  const pn = pPanel(pName(d), d.printer === 'octoprint' ? 'A printer on a print server' : (PKIND[d.printer] || 'Printer') + ' printer');
  const field = (label, value, ph, type) => { const l = document.createElement('label'); l.className = 'pf'; l.innerHTML = '<span></span>'; l.firstChild.textContent = label; const i = document.createElement('input'); i.value = value || ''; i.placeholder = ph || ''; if (type) i.type = type; i.autocapitalize = 'none'; i.autocomplete = 'off'; l.appendChild(i); pn.body.appendChild(l); return i; };
  const choice = (label, opts, value) => { const l = document.createElement('label'); l.className = 'pf'; l.innerHTML = '<span></span>'; l.firstChild.textContent = label; const s = document.createElement('select'); for (const [v, t] of opts) { const o = document.createElement('option'); o.value = v; o.textContent = t; s.appendChild(o); } s.value = value; l.appendChild(s); pn.body.appendChild(l); return s; };
  const name = field('Name', d.name, 'Workshop printer'), host = field('Address', d.host, '192.168.1.50');
  const keyLabel = pKeyName(d)[0].toUpperCase() + pKeyName(d).slice(1);
  const key = d.printer === 'sdcp' ? null : field(keyLabel, d.printerKey, d.printer === 'moonraker' ? 'Only if the printer asks for one' : '', 'password');
  // where the picture comes from
  const camOpts = [['', 'The printer’s own camera'], ['url', 'A camera address']];
  const camNow = usbCam(d.cam) ? 'usb|' + (d.camVia || '') + '|' + d.cam : d.cam ? 'url' : '';
  if (usbCam(d.cam)) camOpts.push([camNow, 'USB camera' + (d.camVia ? ' on ' + pName(devices.find((x) => x.id === d.camVia) || { name: 'a computer' }) : ' on this device')]);
  const cam = choice('Camera', camOpts, camNow);
  const camUrl = field('Camera address', usbCam(d.cam) ? '' : d.cam, 'http://192.168.1.60:8080/?action=stream');
  const camVis = () => (camUrl.parentElement.hidden = cam.value !== 'url'); cam.onchange = camVis; camVis();
  const note = document.createElement('div'); note.className = 'pnote2'; note.textContent = 'Looking for USB cameras on this device and your computers…'; pn.body.appendChild(note);
  const via = choice('Away from home, go through', [['', 'Nothing'], ...pAgents().map((a) => [a.id, pName(a)])], d.via && devices.some((x) => x.id === d.via) ? d.via : '');
  const vnote = document.createElement('div'); vnote.className = 'pnote2'; vnote.textContent = 'A computer with Fleet Agent on the printer’s network. Fleet uses it when this device cannot reach the printer itself.'; pn.body.appendChild(vnote);
  const save = document.createElement('button'); save.className = 'go'; save.textContent = 'Save'; pn.body.appendChild(save);
  pn.button('Remove this printer', () => sheet('Remove ' + pName(d) + '?', [['Remove', async () => { try { await invoke('delete_device', { id: d.id }); } catch (e) { return toast(nice(e)); } delete pstat[d.id]; delete proute[d.id]; show('list'); load(); }, 'danger', 'trash']], 'This only removes it from Fleet. Nothing on the printer changes.'), 'trash', 'danger');
  save.onclick = async () => {
    if (!host.value.trim()) return toast('Enter the printer’s address first');
    const dev = { ...d, name: name.value.trim(), host: host.value.trim(), printerKey: key ? key.value.trim() : '', via: via.value };
    if (cam.value === '') { dev.cam = ''; dev.camVia = ''; }
    else if (cam.value === 'url') { dev.cam = camUrl.value.trim(); dev.camVia = ''; if (dev.cam && !/^https?:\/\//i.test(dev.cam)) dev.cam = 'http://' + dev.cam; }
    else { const [, id, devPath] = cam.value.split('|'); dev.cam = devPath; dev.camVia = id; }
    try { await invoke('save_device', { device: dev }); } catch (e) { return toast(nice(e)); }
    pn.close(); delete proute[d.id]; await load();
    const now = devices.find((x) => x.id === d.id); if (now && !$('machine').hidden && cur && cur.id === d.id) openPrinter(now);
  };
  // USB cameras: on this device (the computer app, or the machine Fleet Web runs on) and on each computer with Fleet Agent
  (async () => {
    const add = (list, id, where) => { for (const c of list) { const v = 'usb|' + id + '|' + c.dev; if (![...cam.options].some((o) => o.value === v)) { const o = document.createElement('option'); o.value = v; o.textContent = (c.name || 'USB camera') + ' on ' + where; cam.appendChild(o); } } return list.length; };
    let n = 0;
    try { n += add((await pLocal({}, 'cams')).cams || [], '', WEB ? 'the Fleet Web machine' : 'this device'); } catch {}
    await Promise.all(pAgents().map(async (a) => { try { n += add((await pVia(a.id, {}, 'cams')).cams || [], a.id, pName(a)); } catch {} }));
    if (pn.open()) note.textContent = n ? 'A USB camera plugged into a computer near the printer can be picked above.' : 'To watch with a USB camera, plug it into a Linux computer that runs Fleet Agent 1.2 or newer; it then shows up above.';
  })();
}

// ---------- the printer's screen ----------
function openPrinter(d) {
  cur = d; const gen = ++pgen; show('machine'); clearInterval(mTimer);
  $('m-title').textContent = pName(d);
  const body = $('m-body'); body.textContent = ''; body.scrollTop = 0;
  const alive = () => gen === pgen && cur === d && !$('machine').hidden;
  body.insertAdjacentHTML('beforeend', '<div class="mhead"><div class="ico">' + ico('printer') + '</div><div class="t"><div class="n"></div><div class="s"></div></div><div class="st"><i></i><span>…</span></div></div>');
  const head = body.querySelector('.mhead'); head.querySelector('.n').textContent = pName(d);
  if (tintOf(d)) { head.classList.add('tinted'); head.style.setProperty('--tint', tintOf(d)); }
  const where = () => d.host + ' · ' + (PKIND[d.printer] || 'Printer') + (proute[d.id] === 'via' && d.via ? ' · through ' + pName(devices.find((x) => x.id === d.via) || { name: 'a computer' }) : '');
  head.querySelector('.s').textContent = where();

  const bar = document.createElement('div'); bar.className = 'tabs2'; body.appendChild(bar);
  const secs = {};
  const showSec = (id) => { for (const k in secs) secs[k].hidden = k !== id; for (const x of bar.querySelectorAll('button')) x.classList.toggle('on', x.dataset.s === id); };
  for (const [id, label] of [['print', 'Print'], ['files', 'Files']]) {
    const s = document.createElement('div'); s.className = 'tsec psec'; s.hidden = id !== 'print'; body.appendChild(s); secs[id] = s;
    const b = document.createElement('button'); b.textContent = label; b.dataset.s = id; b.className = id === 'print' ? 'on' : ''; b.onclick = () => showSec(id); bar.appendChild(b);
  }

  // ---- progress ----
  secTarget = secs.print;
  const pc = card('Now'); pc.el.classList.add('wide');
  pc.body.innerHTML = '<div class="pp-top"><b class="pp-pct">…</b><div class="pp-t"><div class="pp-state"></div><div class="pp-file"></div></div></div>' +
    '<div class="bar-s big"><i style="width:0"></i></div><div class="pp-meta"></div><div class="pp-msg" hidden></div><div class="stats pp-temps"></div><div class="pp-btns"></div>';
  const q = (s) => pc.body.querySelector(s);
  let acting = false;
  const act = async (what, okText) => { if (acting) return; acting = true; try { await PR(d, what); toast(okText, 3000, ''); await tick(); } catch (e) { toast(perr(e, d), 7000); } acting = false; };
  const pbtn = (label, fn, cls) => { const b = document.createElement('button'); b.className = 'btn small ' + (cls || ''); b.textContent = label; b.onclick = fn; q('.pp-btns').appendChild(b); };
  function paint(st) {
    if (!alive()) return;
    const [cls, txt] = pPill(st), pill = head.querySelector('.st'); pill.className = 'st ' + cls; pill.querySelector('span').textContent = txt;
    head.querySelector('.s').textContent = where();
    const busy = pBusy(st), has = busy || ['finished', 'cancelled'].includes(st.state);
    q('.pp-pct').textContent = st.online === false ? '–' : has ? Math.round((st.progress || 0) * 100) + '%' : '';
    q('.pp-pct').hidden = !(has || st.online === false);
    q('.pp-state').textContent = st.online === false ? 'Offline' : st.stateText || '';
    q('.pp-file').textContent = has || st.state === 'error' ? st.file || '' : st.online === false ? '' : 'Pick a file under Files to print it.';
    q('.bar-s').hidden = !has; q('.bar-s i').style.width = Math.round((st.progress || 0) * 100) + '%';
    q('.bar-s').classList.toggle('paused', st.state === 'paused');
    const meta = [];
    if (has && st.layers) meta.push('Layer ' + Math.min(st.layer || 0, st.layers) + ' of ' + st.layers);
    if (has && st.elapsed) meta.push(fmtDur(st.elapsed) + ' so far');
    if (busy && st.left) meta.push(fmtDur(st.left) + ' left');
    q('.pp-meta').textContent = meta.join(' · '); q('.pp-meta').hidden = !meta.length;
    const m = q('.pp-msg'); m.textContent = noName(st.msg || st.note || ''); m.hidden = !(st.msg || st.note); m.classList.toggle('bad', st.state === 'error' || st.online === false);
    const t = q('.pp-temps'); t.textContent = '';
    for (const x of st.temps || []) { const s = document.createElement('div'); s.className = 'stat'; s.innerHTML = '<b></b><span></span><em></em>'; s.querySelector('b').textContent = fmtTemp(x.actual); s.querySelector('span').textContent = x.name; s.querySelector('em').textContent = x.target ? '→ ' + fmtTemp(x.target) : ''; t.appendChild(s); }
    t.hidden = !(st.temps || []).length;
    const may = !(st.caps && st.caps.control === false);
    const sig = [st.state, st.needsKey, st.online, may].join('|'), bb = q('.pp-btns');
    if (bb.dataset.sig !== sig) {
      bb.dataset.sig = sig; bb.textContent = '';
      if (st.needsKey) pbtn(d.printer === 'octoprint' ? 'Ask the print server for a key' : 'Enter the ' + pKeyName(d), () => rekey(), 'pri');
      else if (st.online === false) pbtn('Try again', () => tick(), '');
      else if (!may) { /* the printer only lets Fleet watch: the note above says how to change that */ }
      else if (st.state === 'printing') { pbtn('Pause', () => act('pause', 'Pausing')); pbtn('Cancel print', confirmCancel, 'danger'); }
      else if (st.state === 'paused') { pbtn('Resume', () => act('resume', 'Resuming'), 'pri'); pbtn('Cancel print', confirmCancel, 'danger'); }
      bb.hidden = !bb.children.length;
    }
  }
  const confirmCancel = () => sheet('Cancel this print?', [['Cancel the print', () => act('cancel', 'Stopping the print'), 'danger', 'stop']], 'The printer stops and the print cannot be continued.');
  const rekey = () => {
    const done = async (k) => { try { await invoke('save_device', { device: { ...d, printerKey: k } }); await load(); const now = devices.find((x) => x.id === d.id); if (now) openPrinter(now); } catch (e) { toast(nice(e)); } };
    if (d.printer === 'octoprint') return octoKey(d, proute[d.id] || 'direct', done);
    ask(pKeyTitle(d), [['', '', 'text', 'password']], 'Save', ([k]) => k && done(k.trim()), { sub: pKeyWhere(d) || 'You find it in Mainsail or Fluidd under Settings.' });
  };
  async function tick() { const st = await refreshPrinter(d); paint(st); return st; }

  // ---- the model, drawn up to where the print is ----
  const mc = card('Model'); let mode = store.get('fleetPView') === 'top' ? 'top' : '3d', preview = null, lastAsk = '';
  // from where the model is looked at: turned, tilted, brought closer, moved. `large`: the view that fills the window.
  const USUAL = { turn: 45, tilt: 30, zoom: 1, dx: 0, dy: 0 };
  let cam = { ...USUAL }, large = false, moving = false;
  const usual = () => cam.turn === 45 && cam.tilt === 30 && cam.zoom === 1 && !cam.dx && !cam.dy;
  mc.body.innerHTML = '<div class="pv"><img alt="" hidden draggable="false"><div class="pv-msg">…</div><button class="pv-big" hidden aria-label="Larger, to look at it from all sides">' + ico('expand') + '</button></div>' +
    '<div class="pv-foot"><span class="pv-cap"></span><div class="seg"><button data-m="3d">3D</button><button data-m="top">Layer</button></div></div>' +
    '<div class="pv-acts"><button class="btn small pv-reset" hidden>Reset the view</button><button class="btn small pri pv-print" hidden>Print this file</button></div>' +
    '<div class="pv-hint" hidden></div>';
  const pv = mc.body.querySelector('.pv'), mimg = mc.body.querySelector('img'), mmsg = mc.body.querySelector('.pv-msg'), mcap = mc.body.querySelector('.pv-cap');
  const bigB = mc.body.querySelector('.pv-big'), resetB = mc.body.querySelector('.pv-reset'), printB = mc.body.querySelector('.pv-print'), hint = mc.body.querySelector('.pv-hint');
  hint.textContent = isMobile() ? 'One finger turns it. Two fingers bring it closer and move it. Tap twice to start over.' : 'Drag to turn it, scroll to come closer, drag with the right button (or Shift) to move it.';
  let mBusy = false, mAgain = false;
  async function modelNow() { // one at a time; asked for again meanwhile, it goes round once more
    if (mBusy) { mAgain = true; return 400; }
    mBusy = true; let w;
    try { do { mAgain = false; w = await modelTick(); } while (mAgain && alive()); } finally { mBusy = false; }
    return w;
  }
  const setMode = (m, first) => { mode = m; store.set('fleetPView', m); for (const b of mc.body.querySelectorAll('.seg button')) b.classList.toggle('on', b.dataset.m === m); lastAsk = ''; if (!first) modelNow(); };
  for (const b of mc.body.querySelectorAll('.seg button')) b.onclick = () => setMode(b.dataset.m);
  setMode(mode, true);
  const say = (t) => { mmsg.textContent = t; mmsg.hidden = !t; if (t) { mimg.hidden = true; mcap.textContent = ''; bigB.hidden = true; } };
  const accent = () => { const m = /^#?([0-9a-f]{6})$/i.exec(getComputedStyle(document.documentElement).getPropertyValue('--acc').trim()); const n = m ? parseInt(m[1], 16) : 0x4f8cff; return [n >> 16 & 255, n >> 8 & 255, n & 255]; };
  async function modelTick() {
    if (document.hidden || secs.print.hidden) return 800;
    const st = pstat[d.id]; if (!st) return 600;
    if (st.online === false) { say(''); mmsg.textContent = '–'; mmsg.hidden = false; return 3000; }
    const shows = pBusy(st) || ['finished', 'cancelled', 'error'].includes(st.state);
    const file = preview ? preview.p : shows ? st.path : '';
    if (!file) { say(st.caps && st.caps.view === false ? 'Resin printers cure a whole layer at once, so there is no path to draw. The layer count above shows how far the print is.' : 'The model appears here while a print is running. To look at a file before printing it, tap it under Files.'); lastAsk = ''; return 2500; }
    // (while it is being moved the pictures are small, so that they keep up; the sharp one follows)
    const k = Math.min(2, window.devicePixelRatio || 1) * (moving ? 0.5 : 1), px = (n) => Math.max(moving ? 160 : 240, Math.min(1000, Math.round(n * k)));
    const w = px(pv.clientWidth), h = large ? px(pv.clientHeight) : w;
    const p = { file, w, h, top: mode === 'top', color: accent() };
    if (large || !usual()) Object.assign(p, mode === 'top' ? { zoom: cam.zoom, dx: cam.dx, dy: cam.dy } : { turn: Math.round(cam.turn * 10) / 10, tilt: Math.round(cam.tilt * 10) / 10, zoom: cam.zoom, dx: cam.dx, dy: cam.dy, orbit: true });
    printB.hidden = !(preview && preview.k !== false); printB.disabled = pBusy(st); printB.textContent = pBusy(st) ? 'The printer is busy' : 'Print this file';
    if (preview || st.state === 'finished') p.whole = true;
    else if (st.filePos) p.pos = st.filePos;
    else if (st.layer) p.layer = st.layer;
    else p.progress = st.progress || 0;
    const sig = JSON.stringify(p);
    if (sig === lastAsk && !mimg.hidden) return 1500;
    let r; try { r = await PR(d, 'view', p); } catch (e) { say(perr(e, d)); return 5000; }
    if (!alive()) return;
    if (r.state === 'loading') { if (mimg.hidden) say('Reading the model… ' + (r.pct || 0) + '%'); return 500; }
    if (r.state !== 'ready') { say(r.why || 'There is no model to draw for this file.'); lastAsk = ''; return 6000; }
    mimg.src = 'data:image/jpeg;base64,' + r.data; mimg.dataset.view = p.top ? 'top' : '3d'; mimg.dataset.cam = [p.turn === undefined ? 45 : p.turn, p.tilt === undefined ? 30 : p.tilt, +(p.zoom || 1).toFixed(2)].join(' ');
    mimg.hidden = false; mmsg.hidden = true; lastAsk = sig; bigB.hidden = large;
    mcap.textContent = (preview ? preview.n + ' · ' + r.layers + ' layers · ' + (r.height || 0).toFixed(1) + ' mm tall' : 'Layer ' + r.layer + ' of ' + r.layers + ' · ' + (r.z || 0).toFixed(2) + ' mm') + (r.simplified ? ' · simplified' : '');
    mc.el.querySelector('h3 span').textContent = preview ? 'Preview' : 'Model';
    return pBusy(st) && !preview ? 2500 : 4000;
  }
  const back = document.createElement('button'); back.textContent = 'Back to the print'; back.hidden = true; back.onclick = () => { preview = null; back.hidden = true; printB.hidden = true; lastAsk = ''; say('…'); modelNow(); }; mc.el.querySelector('h3').appendChild(back);
  const showPreview = (it) => { preview = it; back.hidden = false; lastAsk = ''; say('Reading the model…'); showSec('print'); mc.el.scrollIntoView({ block: 'nearest' }); modelNow(); };
  // starting a file that is on the printer: asked once more, from the list of files and from the model's picture alike
  const startStored = (it) => sheet('Print ' + it.n + '?', [['Start printing', async () => {
    try { await PR(d, 'start', { path: it.p }); toast('Starting ' + it.n, 3500, ''); if (preview) back.onclick(); setLarge(false); showSec('print'); tick(); } catch (e) { toast(perr(e, d), 8000); }
  }, '', 'play']], 'Check that the bed is clear and the printer is ready.' + pStartNote(d));
  printB.onclick = () => { if (preview) startStored(preview); };

  // ---- looking at it from all sides ----
  // The large view fills the window; there one finger (or the mouse) turns the model, two fingers or the wheel
  // bring it closer, and it can be moved. With a mouse it can be turned in its small picture as well.
  const closeB = document.createElement('button'); closeB.textContent = 'Close'; closeB.hidden = true; closeB.className = 'pv-close'; mc.el.querySelector('h3').appendChild(closeB);
  const spot = document.createComment('the model');
  function setLarge(on) {
    if (on === large) return;
    large = on;
    if (on) { mc.el.replaceWith(spot); document.body.appendChild(mc.el); pvClose = () => setLarge(false); }
    else { if (spot.parentNode) spot.replaceWith(mc.el); else mc.el.remove(); pvClose = null; pts.clear(); moving = false; }
    mc.el.classList.toggle('large', on); closeB.hidden = !on; hint.hidden = !on; bigB.hidden = on || mimg.hidden; lastAsk = ''; modelNow();
  }
  closeB.onclick = () => setLarge(false);
  bigB.onclick = (e) => { e.stopPropagation(); setLarge(true); };
  const pts = new Map(); let grip = null, wheelT = 0, tapAt = 0;
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const two = () => { const [a, b] = [...pts.values()]; return { d: Math.max(1, Math.hypot(a[0] - b[0], a[1] - b[1])), x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2 }; };
  const moved = () => { resetB.hidden = usual(); modelNow(); };
  const resetCam = () => { cam = { ...USUAL }; moved(); };
  resetB.onclick = resetCam;
  pv.addEventListener('pointerdown', (e) => {
    if (e.target.closest('button') || mimg.hidden || !(large || e.pointerType === 'mouse')) return;
    try { pv.setPointerCapture(e.pointerId); } catch {}
    pts.set(e.pointerId, [e.clientX, e.clientY, e.clientX, e.clientY]); grip = pts.size === 2 ? two() : null; e.preventDefault();
  });
  pv.addEventListener('pointermove', (e) => {
    const was = pts.get(e.pointerId); if (!was) return;
    const dx = e.clientX - was[0], dy = e.clientY - was[1]; if (!dx && !dy) return;
    was[0] = e.clientX; was[1] = e.clientY; moving = true;
    const W = pv.clientWidth || 1, H = pv.clientHeight || 1;
    if (pts.size >= 2 && grip) { const g = two(); cam.zoom = clamp(cam.zoom * g.d / grip.d, 0.5, 8); cam.dx = clamp(cam.dx + (g.x - grip.x) / W, -3, 3); cam.dy = clamp(cam.dy + (g.y - grip.y) / H, -3, 3); grip = g; }
    else if (mode === 'top' || e.shiftKey || (e.buttons & 2)) { cam.dx = clamp(cam.dx + dx / W, -3, 3); cam.dy = clamp(cam.dy + dy / H, -3, 3); }
    else { cam.turn = (cam.turn + dx * 0.45 + 3600) % 360; cam.tilt = clamp(cam.tilt + dy * 0.35, 8, 89); }
    moved();
  });
  const lift = (e) => {
    const was = pts.get(e.pointerId); if (!was) return;
    pts.delete(e.pointerId); grip = pts.size === 2 ? two() : null;
    if (pts.size) return;
    const still = Math.hypot(e.clientX - was[2], e.clientY - was[3]) < 6;
    if (moving) { moving = false; modelNow(); }
    if (!still || e.type !== 'pointerup') return;
    // a tap: the small picture opens large; in the large one, two taps start over
    if (!large) setLarge(true); else if (Date.now() - tapAt < 350) { tapAt = 0; resetCam(); } else tapAt = Date.now();
  };
  pv.addEventListener('pointerup', lift); pv.addEventListener('pointercancel', lift);
  // (a finger on the small picture scrolls the page as before; a tap opens it large)
  mimg.addEventListener('click', () => { if (!large && !pts.size && matchMedia('(pointer: coarse)').matches) setLarge(true); });
  pv.addEventListener('wheel', (e) => {
    if (!large || mimg.hidden) return;
    e.preventDefault(); cam.zoom = clamp(cam.zoom * Math.exp(-e.deltaY * 0.0015), 0.5, 8);
    moving = true; clearTimeout(wheelT); wheelT = setTimeout(() => { moving = false; modelNow(); }, 220); moved();
  }, { passive: false });
  pv.addEventListener('contextmenu', (e) => { if (large) e.preventDefault(); });

  // ---- the camera ----
  const cc = card('Camera'); let camOn = store.get('pcam:' + d.id) !== '0', fails = 0;
  cc.body.innerHTML = '<div class="pv cam"><img alt="" hidden><div class="pv-msg">…</div></div>';
  const cimg = cc.body.querySelector('img'), cmsg = cc.body.querySelector('.pv-msg');
  const tog = document.createElement('button'); cc.el.querySelector('h3').appendChild(tog);
  const camPaint = () => { tog.textContent = camOn ? 'Turn off' : 'Turn on'; if (!camOn) { cimg.hidden = true; cmsg.hidden = false; cmsg.textContent = 'The camera is off.'; } else if (cimg.hidden) cmsg.textContent = 'Connecting to the camera…'; };
  tog.onclick = () => { camOn = !camOn; store.set('pcam:' + d.id, camOn ? '1' : '0'); fails = 0; camPaint(); };
  camPaint();
  async function camTick() {
    if (!camOn || document.hidden || secs.print.hidden) return 700;
    const st = pstat[d.id]; if (!st) return 500;
    if (st.online === false && !usbCam(d.cam) && !d.cam) { cimg.hidden = true; cmsg.hidden = false; cmsg.textContent = 'The printer is offline.'; return 3000; }
    try {
      const r = await pSnap(d); if (!alive()) return;
      cimg.src = 'data:' + r.mime + ';base64,' + r.data; cimg.hidden = false; cmsg.hidden = true; fails = 0;
      return 450;
    } catch (e) {
      if (!alive()) return;
      fails++; if (fails > 1 || cimg.hidden) { cimg.hidden = true; cmsg.hidden = false; cmsg.textContent = perr(e, usbCam(d.cam) ? { via: d.camVia } : d); }
      return fails > 3 ? 10000 : 2500;
    }
  }

  // ---- the printer's storage ----
  secTarget = secs.files;
  const pick = document.createElement('input'); pick.type = 'file'; pick.multiple = true; pick.hidden = true; pick.id = 'p-pick'; secs.files.appendChild(pick);
  const fc = card('On the printer', ['Send files', () => { lockHold(); pick.click(); }]); fc.el.classList.add('wide');
  fc.body.innerHTML = '<div class="pup" hidden><div class="pup-t"></div><div class="bar-s big"><i style="width:0"></i></div></div><div class="crumb"></div><div class="flist"></div>';
  const up = fc.body.querySelector('.pup'), fl = fc.body.querySelector('.flist'), crumb = fc.body.querySelector('.crumb');
  let path = '', sending = false;
  const go = async (p) => {
    let r; try { r = await PR(d, 'files', { path: p }); } catch (e) { if (alive()) { fl.innerHTML = '<div class="empty-s"></div>'; fl.firstChild.textContent = perr(e, d); crumb.textContent = ''; } return; }
    if (!alive()) return;
    path = r.path; fl.textContent = '';
    crumb.textContent = (r.path ? r.path.replace(/^\/?(local|usb|gcodes)\/?/, '').replace(/\/$/, '') || 'All files' : 'All files') + (r.free ? ' · ' + fmtSize(r.free) + ' free' : '');
    const row = (icon, name, meta, fn, file) => { const x = document.createElement('div'); x.className = 'fr' + (file ? ' file' : ''); x.innerHTML = ico(icon) + '<span class="fn"></span><span class="fm"></span>'; x.querySelector('.fn').textContent = name; x.querySelector('.fm').textContent = meta; x.onclick = fn; fl.appendChild(x); return x; };
    if (r.parent !== null && r.parent !== undefined) row('back', 'Up', '', () => go(r.parent));
    for (const it of (r.items || []).slice(0, 400)) {
      if (it.d) { row('folder', it.n, '', () => go(it.p)); continue; }
      const meta = [it.s ? fmtSize(it.s) : '', fmtWhen(it.t)].filter(Boolean).join(' · ');
      row('file', it.n, meta, () => {
        const st = pstat[d.id] || {}, items = [];
        if (it.k !== false) items.push(['Print', () => startStored(it), '', 'play']);
        if (!(st.caps && st.caps.view === false) && (/\.(gcode|gco|gc|g)$/i.test(it.p) || (d.printer === 'bambu' && /\.3mf$/i.test(it.p)))) items.push(['Look at the model', () => showPreview(it), '', 'layers']);
        if (!r.readOnly) items.push(['Delete', () => sheet('Delete ' + it.n + '?', [['Delete from the printer', async () => { try { await PR(d, 'delete', { path: it.p }); go(path); } catch (e) { toast(perr(e, d), 7000); } }, 'danger', 'trash']], 'This cannot be undone.'), 'danger', 'trash']);
        sheet(it.n, items, meta);
      }, true);
    }
    if (!(r.items || []).length) fl.insertAdjacentHTML('beforeend', '<div class="empty-s">Nothing here yet. “Send files” puts some on the printer.</div>');
  };
  const b64 = (u8) => { let s = ''; for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000)); return btoa(s); };
  const upShow = (t, f) => { up.hidden = false; up.querySelector('.pup-t').textContent = t; up.querySelector('i').style.width = Math.round(Math.max(0, Math.min(1, f)) * 100) + '%'; };
  // One file to the printer, into the folder `dir`. `lead` goes before what the progress line says ("2 of 5 · ").
  async function put(f, print, dir, lead) {
    const how = proute[d.id] || 'direct', call = (m, p) => PR(d, m, p, how);
    let token = '';
    try {
      upShow(lead + 'Reading ' + f.name, 0);
      token = (await call('put_begin', { name: f.name, size: f.size })).token;
      const CH = 393216;
      for (let off = 0; off < f.size; off += CH) {
        const buf = new Uint8Array(await f.slice(off, off + CH).arrayBuffer());
        await call('put_chunk', { token, data: b64(buf) });
        upShow(lead + 'Reading ' + f.name + ' · ' + Math.round((off + buf.length) / f.size * 100) + '%', (off + buf.length) / f.size);
      }
      await call('put_end', { token, print, dir });
      for (;;) {
        const s = await call('put_state', { token });
        if (s.phase === 'done') break;
        if (s.phase === 'error') { token = ''; throw new Error(s.error || 'The printer did not take the file.'); }
        upShow(lead + 'Sending ' + (lead ? f.name : 'to the printer') + ' · ' + Math.round(s.size ? s.sent / s.size * 100 : 0) + '%', s.size ? s.sent / s.size : 0);
        await sleep(350);
      }
    } catch (e) {
      if (token) call('put_abort', { token }).catch(() => {});
      throw e;
    }
  }
  async function send(f, print) {
    if (sending) return toast('Files are still on their way. Wait for them to arrive.', 3500, '');
    sending = true; const dir = path;
    try {
      await put(f, print, dir, '');
      toast(print ? 'Sent. ' + pName(d) + ' is starting ' + f.name + '.' : 'Sent ' + f.name + ' to ' + pName(d) + '.', 4500, '');
      if (alive()) { go(dir); if (print) { showSec('print'); tick(); } }
    } catch (e) { toast('Sending failed: ' + perr(e, d), 8000); }
    up.hidden = true; sending = false;
  }
  // Several files: one after the other (a printer takes one at a time), each said by name, and what did not arrive said at the end.
  async function sendAll(files) {
    if (sending) return toast('Files are still on their way. Wait for them to arrive.', 3500, '');
    sending = true; const dir = path, failed = []; let ok = 0;
    for (let i = 0; i < files.length; i++) {
      if (!alive()) { failed.push([files[i].name, 'stopped when the printer’s screen was left']); continue; }
      try { await put(files[i], false, dir, (i + 1) + ' of ' + files.length + ' · '); ok++; if (alive()) go(dir); } catch (e) { failed.push([files[i].name, perr(e, d)]); }
    }
    up.hidden = true; sending = false;
    if (!failed.length) toast('Sent ' + ok + ' files to ' + pName(d) + '.', 4500, '');
    else toast((ok ? 'Sent ' + ok + ' of ' + files.length + '. ' : 'Nothing was sent. ') + 'Not sent: ' + failed[0][0] + ' (' + failed[0][1] + ')' + (failed.length > 1 ? ' and ' + (failed.length - 1) + ' more' : '') + '.', 10000);
  }
  pick.onchange = () => {
    const all = [...(pick.files || [])]; pick.value = ''; if (!all.length) return;
    const files = all.filter((f) => f.size);
    if (!files.length) return toast(all.length > 1 ? 'Those files are empty.' : 'That file is empty.', 4000);
    if (files.length === 1) {
      const f = files[0];
      return sheet(f.name, [['Send and print now', () => send(f, true), '', 'play'], ['Just send it', () => send(f, false), '', 'upload']], fmtSize(f.size) + ' · check that the bed is clear before printing.' + pStartNote(d));
    }
    sheet('Send ' + files.length + ' files', [['Send them', () => sendAll(files), '', 'upload']],
      files.slice(0, 3).map((f) => f.name).join(', ') + (files.length > 3 ? ' and ' + (files.length - 3) + ' more' : '') + ' · ' + fmtSize(files.reduce((n, f) => n + f.size, 0)) + (all.length > files.length ? ' · ' + (all.length - files.length) + ' empty, left out' : '') + '. To print one, tap it in the list once it is there.');
  };
  secTarget = null;

  // ---- keep everything current, each at its own pace, only while this screen is up ----
  const loop = async (fn, ms) => { while (alive()) { let w = ms; try { w = (await fn()) || ms; } catch {} await sleep(w); } };
  if (pstat[d.id]) paint(pstat[d.id]);
  loop(async () => { if (document.hidden) return 1500; const st = await tick(); return pBusy(st) ? 2000 : 4000; }, 2500);
  loop(modelNow, 2500); loop(camTick, 600);
  go('');
}
