// Settings, the lock, and backups of the list of machines. Loaded after app.js.

const CFG = window.FLEET_CONFIG || {};
const SITE = (CFG.siteUrl || '').trim();
const openSite = async (page) => { try { await invoke('open_url', { url: SITE + page }); } catch (e) { toast('Could not open the page. Visit ' + SITE + page, 8000); } };

function chooseTint(d) {
  sheet('Colour for ' + (d.name || d.host), Object.keys(TINTS).map((n) => [n, () => { store.set('tint:' + d.id, TINTS[n] || null); render(); if (cur && cur.id === d.id && screenNow === 'machine') tap(d); }, '', null]), 'Shown on its icon so you can spot it quickly.');
}

// ---------- the settings screen ----------
let setPage = '';
function openSettings(keepScroll) {
  const b = $('set-body'), at = keepScroll && !setPage ? b.scrollTop : 0; b.textContent = '';
  setPage = ''; document.querySelector('#settings header h2').textContent = 'Settings';
  const sec = (t) => { const h = document.createElement('div'); h.className = 'set-h'; h.textContent = t; b.appendChild(h); const c = document.createElement('div'); c.className = 'set-c'; b.appendChild(c); return c; };
  // a row of choices; `get` and `set` read and keep the value
  const seg = (c, label, opts, get, set, small) => {
    const r = document.createElement('div'); r.className = 'set-r'; r.innerHTML = '<label></label><div class="seg"></div>'; r.querySelector('label').textContent = label;
    for (const [v, n] of opts) { const x = document.createElement('button'); x.textContent = n; x.dataset.v = v; x.className = get() === v ? 'on' : ''; x.onclick = () => { set(v); for (const y of r.querySelectorAll('.seg button')) y.classList.toggle('on', y === x); }; r.querySelector('.seg').appendChild(x); }
    if (small) { const s = document.createElement('small'); s.textContent = small; r.appendChild(s); }
    c.appendChild(r); return r;
  };
  const opt = (c, label, key, opts, small, after) => { const r = seg(c, label, opts, () => OPT.get(key), (v) => { OPT.set(key, v); if (after) after(v); }, small); r.dataset.opt = key; return r; };
  const look = (c, label, key, opts, storeKey) => seg(c, label, opts, () => LOOK[key], (v) => { LOOK[key] = v; store.set(storeKey, v); store.set('lookPalette', ''); applyLook(); for (const y of b.querySelectorAll('.pal')) y.classList.remove('on'); render(); });
  const sw = (c, label, small, get, set, key) => {
    const r = document.createElement('label'); r.className = 'set-sw'; r.innerHTML = '<span></span><input type="checkbox">'; r.firstChild.textContent = label; if (key) r.dataset.opt = key;
    if (small) { const s = document.createElement('small'); s.textContent = small; r.firstChild.appendChild(s); }
    const i = r.querySelector('input'); i.checked = get(); i.onchange = () => set(i.checked); c.appendChild(r); return r;
  };
  const flag = (c, label, key, small, after) => sw(c, label, small, () => OPT.on(key), (on) => { OPT.set(key, on ? '1' : '0'); if (after) after(on); }, key);
  const link = (c, t, small, fn, cls) => { const x = document.createElement('button'); x.className = 'set-link' + (cls ? ' ' + cls : ''); x.innerHTML = '<span></span><small></small>'; x.firstChild.textContent = t; x.lastChild.textContent = small || ''; x.onclick = fn; c.appendChild(x); return x; };

  // ---- how it looks ----
  const th = sec('Appearance');
  const grid = document.createElement('div'); grid.className = 'pal-grid'; th.appendChild(grid);
  const curPal = store.get('lookPalette') === null ? 'Midnight' : store.get('lookPalette');
  for (const p of PALETTES) {
    const x = document.createElement('button'); x.className = 'pal' + (curPal === p.n ? ' on' : '');
    x.innerHTML = '<i></i><span></span>'; x.querySelector('span').textContent = p.n; x.firstChild.style.background = 'linear-gradient(135deg,' + p.sw[0] + ' 0%,' + p.sw[0] + ' 45%,' + p.sw[1] + ' 100%)';
    x.onclick = () => { usePalette(p); openSettings(true); render(); };
    grid.appendChild(x);
  }
  look(th, 'Theme', 'theme', [['auto', 'Auto'], ['dark', 'Dark'], ['black', 'Black'], ['light', 'Light']], 'lookTheme');
  opt(th, 'Text size', 'text', [['small', 'Small'], ['default', 'Normal'], ['large', 'Large']], '', applyLook);
  const fold = link(th, 'More looks', 'Accent, style, corners, spacing', () => { fold.remove(); more(); });
  const more = () => {
    const ar = document.createElement('div'); ar.className = 'set-r'; ar.innerHTML = '<label>Accent colour</label><div class="sw-row"></div>'; th.appendChild(ar);
    for (const n of Object.keys(ACCENTS)) { const s = document.createElement('button'); s.className = 'swatch' + (LOOK.accent === n ? ' on' : ''); s.style.background = ACCENTS[n][0]; s.setAttribute('aria-label', n); s.onclick = () => { LOOK.accent = n; store.set('lookAccent', n); store.set('lookPalette', ''); applyLook(); for (const y of ar.querySelectorAll('.swatch')) y.classList.toggle('on', y === s); for (const y of b.querySelectorAll('.pal')) y.classList.remove('on'); }; ar.querySelector('.sw-row').appendChild(s); }
    look(th, 'Style', 'glass', [['off', 'Solid'], ['on', 'Glass']], 'lookGlass');
    look(th, 'Corners', 'shape', [['sharp', 'Sharp'], ['soft', 'Soft'], ['round', 'Round']], 'lookShape');
    look(th, 'Spacing', 'density', [['comfortable', 'Comfortable'], ['compact', 'Compact']], 'lookDensity');
    opt(th, 'Movement', 'motion', [['auto', 'On'], ['off', 'Off']], 'Off stops the small animations when screens and panels open.', applyLook);
  };

  // ---- reaching machines from anywhere ----
  const aw = sec('Away from home');
  const [ready, of] = awayCount();
  link(aw, 'Set up Tailscale', !of ? '' : ready === of ? 'All ' + of + ' ready' : ready + ' of ' + of + ' ready', openAway).id = 'set-away';

  // ---- the lists ----
  const li = sec('Lists');
  opt(li, 'Open Fleet with', 'startTab', [['last', 'Last used'], ['pc', 'Computers'], ['server', 'Servers'], ['printer', 'Printers']]);
  opt(li, 'Order', 'sort', [['added', 'As added'], ['name', 'By name'], ['online', 'Online first']], 'Machines you pin always come first. Pin one from its ⋯ menu.', render);
  flag(li, 'Show addresses', 'showAddr', 'Off hides addresses in the lists, for example when someone is looking at your screen.', render);
  opt(li, 'Look for changes every', 'refresh', [['5', '5 s'], ['15', '15 s'], ['30', '30 s'], ['60', '1 min']], 'How often Fleet asks your machines whether they are on. Less often saves battery.');

  // ---- controlling a computer ----
  const rs = sec('Remote screen');
  opt(rs, 'Picture', 'quality', [['auto', 'Auto'], ['fast', 'Fast'], ['balanced', 'Balanced'], ['sharp', 'Sharp'], ['full', 'Full']], 'Auto is sharp at home and lighter over a link from far away. You can still change it while a screen is open.');
  if (isMobile()) {
    opt(rs, 'Pointer speed', 'pointer', [['slow', 'Slow'], ['normal', 'Normal'], ['fast', 'Fast']]);
    opt(rs, 'Scrolling with two fingers', 'scroll', [['natural', 'Natural'], ['reversed', 'Reversed']], 'Natural moves the page with your fingers, like on a phone.');
    if (navigator.vibrate) flag(rs, 'Small vibrations', 'haptics', 'A tick when you click, drag or press a key.');
  }
  if (navigator.wakeLock) flag(rs, 'Keep this display on', 'awake', 'While a remote screen is shown, this device does not dim or lock.');
  flag(rs, 'Ask before sleep, restart and shut down', 'confirmPower', 'Off sends them the moment you tap.');

  const te = sec('Terminal');
  opt(te, 'Text size', 'termSize', [['11', 'Small'], ['13', 'Normal'], ['15', 'Large'], ['17', 'Larger']], 'Used the next time a terminal opens.');

  const pr = sec('Printers and temperatures');
  opt(pr, 'Temperatures in', 'tempUnit', [['c', '°C'], ['f', '°F']], '', () => { if (screenNow === 'machine' && cur && isWide()) tap(cur); });

  // ---- keeping others out ----
  if (!WEB) {
    const sf = sec('Lock');
    link(sf, 'Lock Fleet with a PIN', lockOn() ? 'On' : 'Off', () => (lockOn() ? lockTurnOff() : lockSetup())).id = 'set-lock';
    if (lockOn()) {
      opt(sf, 'Ask again after', 'lockAfter', [['0', 'Leaving Fleet'], ['60', '1 minute'], ['300', '5 minutes']]);
      link(sf, 'Change the PIN', '', lockChange);
    }
    const n = document.createElement('div'); n.className = 'set-r'; n.innerHTML = '<small style="margin:0"></small>'; n.firstChild.textContent = 'The lock keeps someone who picks up this device out of Fleet. It does not encrypt what Fleet has stored.'; sf.appendChild(n);
  }

  // ---- the list of machines as a file ----
  const bk = sec('Backup');
  link(bk, 'Save my machines to a file', '', exportAsk).id = 'set-export';
  link(bk, 'Add machines from a backup file', '', importPick).id = 'set-import';

  const ab = sec('About');
  link(ab, 'Version', CFG.version || '').id = 'set-version';
  link(ab, 'Introduction and help', '', () => intro(false));
  if (isMobile() && FLEET_DOWNLOAD) link(ab, 'Get Fleet for your computer', 'Open the download page', openDownload);
  if (SITE) {
    link(ab, 'Website', SITE.replace(/^https?:\/\//, '').replace(/\/$/, ''), () => openSite(''));
    link(ab, 'Privacy', '', () => openSite('privacy.html'));
    link(ab, 'Open-source licences', '', () => openSite('licenses.html'));
  }
  link(ab, 'Reset all settings', '', () => sheet('Reset all settings?', [['Reset', () => {
    OPT.reset(); LOOK.theme = 'dark'; LOOK.accent = 'Blue'; LOOK.shape = 'soft'; LOOK.density = 'comfortable'; LOOK.glass = 'off'; LOOK.hues = '';
    for (const k of ['lookTheme', 'lookAccent', 'lookShape', 'lookDensity', 'lookGlass', 'lookHues', 'lookPalette']) store.set(k, null);
    applyLook(); openSettings(); render(); toast('Settings are back to how Fleet comes.', 3500, '');
  }, 'danger']], 'Looks and options go back to how Fleet comes. Your machines, their colours and the lock stay.'), 'danger').id = 'set-reset';
  b.insertAdjacentHTML('beforeend', '<div class="set-foot">Fleet talks to your machines directly.<br>No account, no cloud.</div>');
  show('settings'); b.scrollTop = at;
}
$('setbtn').innerHTML = ico('gear');
$('setbtn').onclick = () => openSettings();
$('s-back').onclick = () => (setPage ? openSettings() : show('list'));

// ---------- away from home ----------
// Fleet reaches a machine at its home address first and at its Tailscale address when that fails. This page says
// how to get there, and asks each paired computer for its Tailscale address so that no code has to be scanned again.
const TS_GET = 'https://tailscale.com/download';
const hasTs = (d) => !!(d.tsHost && d.tsHost.trim() && d.tsHost.trim() !== d.host.trim());
const awayCount = () => { const m = devices.filter((d) => !isPrinter(d)); return [m.filter(hasTs).length, m.length]; };
const AWAY = {
  ready: ['Ready', 'ok'], found: ['Ready, address found', 'ok'], none: ['Not set up yet', ''], asking: ['Asking…', ''],
  off: ['Tailscale is not running on it', 'warn'], old: ['Update Fleet Agent on it to 2.0, or run fleet-qr on it again and scan the code', 'warn'],
  quiet: ['Did not answer. Try again at home, with it switched on', 'warn'], ssh: ['No Fleet Agent on it: type its Tailscale address under Edit, More options', ''],
};
let awayState = {};
function openAway(keep) {
  const b = $('set-body'), at = keep ? b.scrollTop : 0; b.textContent = ''; setPage = 'away';
  document.querySelector('#settings header h2').textContent = 'Away from home';
  const here = WEB ? 'the computer that runs Fleet Web' : isMobile() ? 'this phone' : 'this computer';
  const add = (html) => { b.insertAdjacentHTML('beforeend', html); return b.lastElementChild; };
  if (isWide()) { const back = add('<button class="set-link away-back"><span>‹ All settings</span></button>'); back.onclick = () => openSettings(); }
  add('<p class="away-p">At home, Fleet talks straight to your machines. Away from home it reaches them over <b>Tailscale</b>, a private network between your own devices that is free for personal use. Nothing passes through a server of Fleet’s: there is none.</p>');
  add('<div class="set-h">Set it up, once</div>');
  const c = add('<div class="set-c"></div>');
  const step = (n, title, text) => { c.insertAdjacentHTML('beforeend', '<div class="step"><i>' + n + '</i><div><b></b><p></p></div></div>'); const s = c.lastElementChild; s.querySelector('b').textContent = title; s.querySelector('p').textContent = text; return s.lastElementChild; };
  const btn = (to, label, fn, cls) => { const x = document.createElement('button'); x.className = 'btn small' + (cls ? ' ' + cls : ''); x.textContent = label; x.onclick = fn; to.appendChild(x); return x; };
  btn(step(1, 'Get Tailscale on ' + here, 'Install it, open it and sign in. Any of the sign-in choices works; just use the same one everywhere.'), 'Get Tailscale', () => invoke('open_url', { url: TS_GET }).catch(() => toast('Visit ' + TS_GET, 8000, '')), 'pri').id = 'away-get';
  step(2, 'Get Tailscale on each computer', 'On every machine you want to reach: install it from tailscale.com/download and sign in with the same account. For a server without a desktop, that page gives one command to run.');
  btn(step(3, 'Let Fleet find the addresses', 'At home, with your machines switched on: Fleet asks each one for its Tailscale address and remembers it. Nothing else is needed.'), 'Check my machines', awayCheck, 'pri').id = 'away-check';
  step(4, 'When you are out', 'Switch Tailscale on, on ' + here + '. Fleet uses it by itself, and a machine reached that way says “via Tailscale”.');
  const m = devices.filter((d) => !isPrinter(d));
  if (m.length) {
    add('<div class="set-h">Your machines</div>');
    const l = add('<div class="set-c" id="away-list"></div>');
    for (const d of m) {
      const [text, cls] = AWAY[awayState[d.id] || (hasTs(d) ? 'ready' : d.agentKey ? 'none' : 'ssh')];
      l.insertAdjacentHTML('beforeend', '<div class="away-m' + (text.length > 26 ? ' long' : '') + '"><span></span><small class="' + cls + '"></small></div>');
      l.lastElementChild.firstChild.textContent = d.name || d.host; l.lastElementChild.lastChild.textContent = text;
    }
  }
  if (devices.some(isPrinter)) add('<p class="away-p" style="margin-top:14px">Printers need no Tailscale of their own. Away from home, Fleet reaches a printer through one of your computers at home; which one is under the printer’s Edit.</p>');
  add('<div class="set-foot">Tailscale is a product of Tailscale Inc. Fleet is an independent app<br>and is not made or endorsed by them.</div>');
  show('settings'); b.scrollTop = at;
}
async function awayCheck() {
  const m = devices.filter((d) => !isPrinter(d) && d.agentKey);
  if (!m.length) return toast('Add a computer that runs Fleet Agent first.', 4000, '');
  awayState = {}; for (const d of m) awayState[d.id] = 'asking';
  openAway(true);
  let found = 0;
  await Promise.all(m.map(async (d) => {
    try {
      const r = await invoke('agent_call', { id: d.id, method: 'tailscale', params: null });
      const ip = r && typeof r.ip === 'string' && /^\d{1,3}(\.\d{1,3}){3}$/.test(r.ip) ? r.ip : '';
      if (ip && ip !== (d.tsHost || '').trim() && ip !== d.host.trim()) { await invoke('save_device', { device: { ...d, tsHost: ip } }); found++; awayState[d.id] = 'found'; }
      else awayState[d.id] = ip || hasTs(d) ? 'ready' : 'off';
    } catch (e) { awayState[d.id] = hasTs(d) ? 'ready' : /unknown request/i.test(String((e && e.message) || e)) ? 'old' : 'quiet'; }
  }));
  if (found) await load();
  if (setPage === 'away' && screenNow === 'settings') openAway(true);
  const [ready, of] = awayCount();
  toast(ready === of ? 'All your machines are ready for away from home.' : ready + ' of ' + of + ' machines are ready. The list says what the others need.', 5000, '');
}

// ---------- the lock ----------
// A PIN that is asked for when Fleet opens and when it comes back from the background. Only a salted hash of
// it is kept. It is a lock on the app's door, not encryption.
const lockOn = () => !!store.get('lockHash');
let lockHeld = 0, hiddenAt = 0, lockKeys = null;
// Fleet itself sent the person away for a moment (to pick a file): do not ask for the PIN when they come back
const lockHold = () => { lockHeld = Date.now(); };
function lockPad(o) {
  // o: { title, sub, len (0: any length from 4 to 8, with an OK button), cancel, forgot, done(pin) -> '' or an error text }
  const L = $('lock'); let pin = '';
  L.innerHTML = '<div class="mark">' + ico('lock') + '</div><h2></h2><p></p><div class="dots"></div><div class="pad"></div>';
  L.querySelector('h2').textContent = o.title; const msg = L.querySelector('p'); msg.textContent = o.sub || '';
  const dots = L.querySelector('.dots'), pad = L.querySelector('.pad');
  const paint = () => { const n = o.len || Math.max(4, pin.length); dots.innerHTML = Array.from({ length: n }, (_, i) => '<i class="' + (i < pin.length ? 'on' : '') + '"></i>').join(''); if (okB) okB.style.visibility = pin.length >= 4 ? 'visible' : 'hidden'; };
  const say = (t, bad) => { msg.textContent = t; msg.classList.toggle('bad', !!bad); };
  const submit = async () => {
    const wait = lockWait(); if (o.guard && wait) { pin = ''; paint(); return say('Too many wrong tries. Wait ' + (wait > 60 ? Math.ceil(wait / 60) + ' minutes' : wait + ' seconds') + '.', true); }
    const err = await o.done(pin);
    if (err) { pin = ''; paint(); say(err, true); L.classList.remove('shake'); void L.offsetWidth; L.classList.add('shake'); buzz(60); }
  };
  const key = (k) => {
    if (k === 'back') pin = pin.slice(0, -1);
    else if (k === 'ok') { if (pin.length >= 4) submit(); return; }
    else if (pin.length < (o.len || 8)) { pin += k; buzz(4); }
    paint(); if (msg.classList.contains('bad')) say(o.sub || '');
    if (o.len && pin.length === o.len) submit();
  };
  const mk = (label, k, cls, html) => { const x = document.createElement('button'); if (cls) x.className = cls; if (html) x.innerHTML = html; else x.textContent = label; if (k) { x.dataset.k = k; x.onclick = () => key(k); } x.setAttribute('aria-label', label); pad.appendChild(x); return x; };
  for (const d of '123456789') mk(d, d);
  let okB = null;
  if (o.cancel) mk('Cancel', '', 'plain').onclick = () => { lockHide(); o.cancel(); };
  else if (!o.len) okB = mk('OK', 'ok', 'plain');
  else mk('', '', 'plain').style.visibility = 'hidden';
  mk('0', '0');
  mk('Delete', 'back', 'plain', ico('bksp'));
  if (o.cancel && !o.len) { okB = document.createElement('button'); okB.className = 'btn pri'; okB.textContent = 'Next'; okB.style.cssText = 'max-width:244px;margin-top:16px'; okB.dataset.k = 'ok'; okB.onclick = () => key('ok'); L.appendChild(okB); }
  if (o.forgot) { const f = document.createElement('button'); f.className = 'forgot'; f.textContent = 'Forgot the PIN?'; f.onclick = lockForgot; L.appendChild(f); }
  lockKeys = key; paint();
  if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
  for (const el of document.body.children) if (el.id !== 'lock' && el.tagName !== 'SCRIPT') el.inert = true;
  L.hidden = false;
}
function lockHide() { $('lock').hidden = true; $('lock').textContent = ''; lockKeys = null; for (const el of document.body.children) el.inert = false; }
document.addEventListener('keydown', (e) => {
  if (!lockKeys || $('lock').hidden) return;
  if (/^[0-9]$/.test(e.key)) lockKeys(e.key); else if (e.key === 'Backspace') lockKeys('back'); else if (e.key === 'Enter') lockKeys('ok'); else if (e.key === 'Tab') return; else return;
  e.preventDefault(); e.stopPropagation();
}, true);
// wrong tries: five are free, after that each one costs a wait that doubles (up to a quarter of an hour)
const lockWait = () => Math.max(0, Math.ceil(((parseInt(store.get('lockUntil')) || 0) - Date.now()) / 1000));
function lockAsk() {
  if (!lockOn() || !$('lock').hidden) return;
  const len = parseInt(store.get('lockLen')) || 0;
  lockPad({ title: 'Fleet is locked', sub: 'Enter your PIN', len, forgot: true, guard: true, done: (pin) => {
    if (pinHash(store.get('lockSalt') || '', pin) === store.get('lockHash')) { store.set('lockFails', null); store.set('lockUntil', null); lockHide(); return ''; }
    const n = (parseInt(store.get('lockFails')) || 0) + 1; store.set('lockFails', String(n));
    if (n >= 5) store.set('lockUntil', String(Date.now() + Math.min(900, 30 * 2 ** (n - 5)) * 1000));
    return n >= 5 ? 'Wrong PIN. Wait before the next try.' : 'Wrong PIN';
  } });
}
function lockNew(title, after) {
  lockPad({ title, sub: '4 to 8 digits', len: 0, cancel: () => {}, done: (first) => {
    lockPad({ title: 'Enter it once more', sub: 'To be sure it is the one you meant', len: first.length, cancel: () => {}, done: (again) => {
      if (again !== first) return 'That was not the same. Try again.';
      const salt = Array.from(crypto.getRandomValues(new Uint8Array(16)), (x) => x.toString(16).padStart(2, '0')).join('');
      store.set('lockSalt', salt); store.set('lockHash', pinHash(salt, first)); store.set('lockLen', String(first.length)); store.set('lockFails', null); store.set('lockUntil', null);
      lockHide(); after(); return '';
    } });
    return '';
  } });
}
const lockSetup = () => lockNew('Choose a PIN', () => { toast('Fleet now asks for this PIN when it opens.', 4000, ''); openSettings(true); });
// to switch the lock off or change the PIN, the PIN in use is asked for first
function lockProve(title, then) {
  lockPad({ title, sub: 'Enter your PIN', len: parseInt(store.get('lockLen')) || 0, cancel: () => {}, guard: true, done: (pin) => {
    if (pinHash(store.get('lockSalt') || '', pin) !== store.get('lockHash')) return 'Wrong PIN';
    lockHide(); then(); return '';
  } });
}
const lockClear = () => { for (const k of ['lockSalt', 'lockHash', 'lockLen', 'lockFails', 'lockUntil']) store.set(k, null); };
const lockTurnOff = () => lockProve('Turn the lock off', () => { lockClear(); toast('The lock is off.', 3000, ''); openSettings(true); });
const lockChange = () => lockProve('Change the PIN', () => lockNew('Choose a new PIN', () => { toast('The PIN was changed.', 3000, ''); openSettings(true); }));
// The way back in without the PIN costs the list of machines: whoever holds the device gets an empty Fleet.
function lockForgot() {
  const L = $('lock');
  L.innerHTML = '<div class="mark">' + ico('alert') + '</div><h2>Start again without the PIN?</h2><p style="max-width:300px">Fleet forgets every machine and printer on this device, with their passwords and keys, and the lock. You then add them again. Nothing changes on the machines themselves.</p>';
  const mk = (t, cls, fn) => { const x = document.createElement('button'); x.className = 'btn ' + cls; x.textContent = t; x.style.cssText = 'max-width:300px;margin-top:10px'; x.onclick = fn; L.appendChild(x); };
  L.querySelector('p').style.marginBottom = '12px';
  mk('Forget everything and start again', 'danger', async () => {
    try { for (const d of await invoke('list_devices')) await invoke('delete_device', { id: d.id }); } catch (e) { lockAsk2(); return toast(nice(e), 6000); }
    for (const k of store.keys()) if (/^(tint|pin|pcam):/.test(k)) store.set(k, null);
    lockClear(); lockHide(); cur = null; show('list'); await load(); toast('Fleet is empty and unlocked.', 4000, '');
  });
  mk('Back', 'ghost', lockAsk2);
  lockKeys = null;
}
const lockAsk2 = () => { $('lock').hidden = true; lockAsk(); };
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { hiddenAt = Date.now(); return; }
  if (!lockOn() || !hiddenAt) return;
  const held = lockHeld && Date.now() - lockHeld < 180000; lockHeld = 0;
  if (!held && (Date.now() - hiddenAt) / 1000 >= (parseInt(OPT.get('lockAfter')) || 0)) lockAsk();
});
if (!WEB) lockAsk();

// ---------- backup ----------
// A file with the list of machines, to move to another device or to keep. Written by this device, to this device.
const b64u8 = (u8) => { let s = ''; for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000)); return btoa(s); };
async function saveBytes(name, u8) {
  const N = window.FleetNative;
  if (N && N.saveBegin) {
    if (!N.saveBegin(name)) throw new Error('Could not create the file in Downloads.');
    let ok = true; for (let i = 0; i < u8.length && ok; i += 262144) ok = N.saveChunk(b64u8(u8.subarray(i, i + 262144)));
    const where = N.saveEnd(ok); if (!ok) throw new Error('Could not write the file.'); return where || 'Downloads';
  }
  if (WEB) { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob([u8], { type: 'application/json' })); a.download = name; document.body.appendChild(a); a.click(); setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 4000); return 'your Downloads'; }
  let where = ''; for (let i = 0, first = true; i < u8.length || first; i += 262144, first = false) where = await invoke('save_chunk', { name, data: b64u8(u8.subarray(i, i + 262144)), first });
  return where || 'Downloads';
}
const SECRETS = ['pass', 'key', 'agentKey', 'printerKey'];
function exportAsk() {
  if (!devices.length) return toast('There are no machines to save yet.', 3500, '');
  sheet('Save my machines to a file', [
    ['With passwords and keys', () => exportBackup(true), '', 'lock'],
    ['Without passwords and keys', () => exportBackup(false), '', 'file'],
  ], 'With them, the file opens your machines for whoever has it: keep it somewhere private. Without them, Fleet asks for passwords again and computers with Fleet Agent are paired again.');
}
async function exportBackup(secrets) {
  try {
    const list = (await invoke('list_devices')).map((d) => { const x = { ...d }; if (!secrets) for (const k of SECRETS) if (k in x) x[k] = ''; return x; });
    const looks = {}; for (const d of list) { const t = tintOf(d); if (t || pinned(d)) looks[d.id] = { tint: t, pin: pinned(d) }; }
    const doc = { app: 'Fleet', kind: 'backup', format: 1, made: new Date().toISOString(), secrets: !!secrets, devices: list, looks };
    const day = new Date(), name = 'fleet-backup-' + day.getFullYear() + '-' + String(day.getMonth() + 1).padStart(2, '0') + '-' + String(day.getDate()).padStart(2, '0') + '.json';
    const where = await saveBytes(name, new TextEncoder().encode(JSON.stringify(doc, null, 1)));
    toast('Saved ' + list.length + (list.length === 1 ? ' machine' : ' machines') + ' to ' + where + (secrets ? '. Keep that file private.' : '.'), 6000, '');
  } catch (e) { toast('Could not save the backup: ' + nice(e), 7000); }
}
const importInput = document.createElement('input'); importInput.type = 'file'; importInput.accept = '.json,application/json'; importInput.hidden = true; importInput.id = 'imp-pick'; document.body.appendChild(importInput);
function importPick() { lockHold(); importInput.value = ''; importInput.click(); }
const sameMachine = (a, b) => groupOf(a) === groupOf(b) && a.host === b.host && (isPrinter(a) ? a.printer === b.printer : (a.sshPort || 22) === (b.sshPort || 22));
importInput.onchange = async () => {
  const f = importInput.files && importInput.files[0]; if (!f) return;
  // (emptied straight away, so that picking the same file once more is noticed)
  let text = ''; try { text = await f.text(); } catch {} importInput.value = '';
  if (text.length > 4000000) return toast('That file is too large to be a Fleet backup.', 5000);
  let doc; try { doc = JSON.parse(text); } catch { return toast('That file is not a Fleet backup.', 5000); }
  const list = doc && doc.app === 'Fleet' && Array.isArray(doc.devices) ? doc.devices.filter((d) => d && typeof d === 'object' && typeof d.host === 'string' && d.host.trim()) : null;
  if (!list) return toast('That file is not a Fleet backup.', 5000);
  if (!list.length) return toast('That backup has no machines in it.', 4000, '');
  const fresh = list.filter((d) => !devices.some((x) => sameMachine(x, d)));
  if (!fresh.length) return toast('Every machine in that backup is already here.', 4500, '');
  sheet('Add ' + fresh.length + (fresh.length === 1 ? ' machine' : ' machines') + '?', [['Add ' + (fresh.length === 1 ? 'it' : 'them'), () => importBackup(fresh, doc.looks || {}), '', 'download']],
    f.name + (list.length > fresh.length ? ' · ' + (list.length - fresh.length) + ' already here' : '') + (doc.secrets ? '' : ' · saved without passwords and keys'));
};
async function importBackup(list, looks) {
  // computers first: a printer may be reached through one of them, and that link has to follow the computer's new place in the list
  const str = (v) => (typeof v === 'string' ? v : ''), num = (v) => (Number.isFinite(+v) ? Math.max(0, Math.min(65535, Math.round(+v))) : 0);
  const tidy = (d) => {
    const g = ['pc', 'server', 'printer'].includes(d.group) ? d.group : d.kind === 'Server' ? 'server' : 'pc';
    const x = { id: '', name: str(d.name).slice(0, 80), host: str(d.host).trim().slice(0, 255), kind: str(d.kind) || 'Linux', group: g, ssh: !!d.ssh, sshPort: num(d.sshPort) || 22, user: str(d.user), pass: str(d.pass), key: str(d.key), hostKey: str(d.hostKey), ctrlUrl: str(d.ctrlUrl), mac: str(d.mac), statusPort: num(d.statusPort), agentPort: num(d.agentPort), agentKey: str(d.agentKey), tsHost: str(d.tsHost) };
    if (g === 'printer') Object.assign(x, { kind: 'Printer', ssh: false, printer: str(d.printer), printerPort: num(d.printerPort), printerKey: str(d.printerKey), printerId: str(d.printerId), cam: str(d.cam), camVia: str(d.camVia), via: str(d.via) });
    return x;
  };
  let n = 0; const moved = {};
  try {
    for (const d of list.filter((x) => x.group !== 'printer')) {
      await invoke('save_device', { device: tidy(d) }); n++;
      const now = (await invoke('list_devices')).find((x) => !isPrinter(x) && sameMachine(x, tidy(d))); if (now && d.id) moved[d.id] = now.id;
    }
    const all = await invoke('list_devices');
    for (const d of list.filter((x) => x.group === 'printer')) {
      const x = tidy(d); if (!PKIND[x.printer]) continue;
      // a link to a computer that was already here before the backup was added keeps working when that computer has the same id
      const to = (id) => (!id ? '' : moved[id] || (all.some((y) => y.id === id) ? id : ''));
      const camWas = x.camVia; x.via = to(x.via); x.camVia = to(x.camVia); if (camWas && !x.camVia && usbCam(x.cam)) x.cam = '';
      await invoke('save_device', { device: x }); n++;
      const now = (await invoke('list_devices')).find((y) => isPrinter(y) && sameMachine(y, x)); if (now && d.id) moved[d.id] = now.id;
    }
    for (const [old, id] of Object.entries(moved)) { const l = looks[old]; if (l && typeof l === 'object') { if (typeof l.tint === 'string' && Object.values(TINTS).includes(l.tint) && l.tint) store.set('tint:' + id, l.tint); if (l.pin) store.set('pin:' + id, '1'); } }
  } catch (e) { toast('Stopped after ' + n + ': ' + nice(e), 7000); await load(); return; }
  await load(); if (screenNow === 'settings') show(isWide() ? 'settings' : 'list');
  toast('Added ' + n + (n === 1 ? ' machine' : ' machines') + ' from the backup.', 4500, '');
}
