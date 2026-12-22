#!/usr/bin/env python3
# Takes the pictures for the website and the store listing (run it through make-shots.sh, which starts everything).
# Phone pictures are 1080 x 1920, the size Google Play asks for; the wide ones are 2560 x 1600.
# Usage: make-shots.py <Fleet Web address> <the pretend printers' control address> <an empty folder for the browser> <folder for the pictures>
import base64, importlib.util, json, os, secrets, sys, time, urllib.request

BASE, CONTROL, PROFILE, OUT = sys.argv[1:5]

# the browser driver is the one the typing test uses
sys.argv = [sys.argv[0], BASE, os.devnull, PROFILE]
spec = importlib.util.spec_from_file_location('drive', os.path.join(os.path.dirname(os.path.abspath(__file__)), 'test-input.py'))
src = open(spec.origin).read().split('# ---- start ----')[0]
D = {'__name__': 'drive'}
exec(compile(src, spec.origin, 'exec'), D)
c, finish, wait_for = D['c'], D['finish'], D['wait_for']


def ev(expr):
    return D['ev'](expr)


def js(s):
    return json.dumps(s)


def control(path, body=None):
    req = urllib.request.Request(CONTROL + path, data=json.dumps(body).encode() if body is not None else None, headers={'content-type': 'application/json'})
    return json.loads(urllib.request.urlopen(req, timeout=5).read())


def click(sel, text='', what=None, timeout=20):
    expr = "(() => { const b = [...document.querySelectorAll(%s)].find((x) => x.textContent.includes(%s) && x.offsetParent !== null && !x.disabled); if (!b) return false; b.click(); return true; })()" % (js(sel), js(text))
    wait_for(lambda: ev(expr), what or f'"{text}" to tap ({sel})', timeout)


def text_of(sel):
    return ev("(() => { const e = document.querySelector(%s); return e && e.offsetParent !== null ? e.textContent : ''; })()" % js(sel)) or ''


# What the pictures must not show: this computer's own addresses. Every 127.0.0.x becomes a home address.
DRESS = """(() => {
  $('toast').hidden = true;
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = w.nextNode(); n; n = w.nextNode()) {
    if (/127\\.0\\.0\\.\\d+/.test(n.nodeValue)) n.nodeValue = n.nodeValue.replace(/127\\.0\\.0\\.(\\d+)/g, (m, d) => '192.168.1.' + (40 + +d));
    // (the pictures are taken through Fleet Web; the app on a phone says "this phone" where Fleet Web names its computer)
    if (n.nodeValue.includes('the computer that runs Fleet Web')) n.nodeValue = n.nodeValue.replace('the computer that runs Fleet Web', 'this phone');
  }
  return 1;
})()"""


def shot(name, wait=0.8):
    time.sleep(wait)
    ev(DRESS)
    time.sleep(0.15)
    r = c.send('Page.captureScreenshot', {'format': 'png'}, D['S'])
    open(os.path.join(OUT, name + '.png'), 'wb').write(base64.b64decode(r['data']))
    print('  ' + name + '.png', flush=True)


def size(width, height, scale, phone):
    c.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': height, 'deviceScaleFactor': scale, 'mobile': phone}, D['S'])
    c.send('Emulation.setTouchEmulationEnabled', {'enabled': phone}, D['S'])


def start(url):
    c.send('Page.navigate', {'url': url}, D['S'])
    wait_for(lambda: ev("typeof devices !== 'undefined' && devices.length > 0 && typeof openSettings === 'function' && typeof openPrinter === 'function'"), 'the list of machines')


def home(tab):
    ev("(() => { $('sheet').hidden = true; if (typeof pvClose === 'function') pvClose(); while (screenNow !== 'list') goBack(); tab = %s; render(); })()" % js(tab))
    wait_for(lambda: ev("screenNow === 'list'"), 'the list')


def printer(kind):
    return ev("(() => { const d = devices.find((x) => x.printer === %s); return d ? d.id : ''; })()" % js(kind))


def open_card(name):
    wait_for(lambda: ev("[...document.querySelectorAll('#cards .card .n')].some((x) => x.textContent === %s)" % js(name)), 'the card of %s among: %s' % (name, ev("tab + ': ' + [...document.querySelectorAll('#cards .card .n')].map((x) => x.textContent).join()")), 30)
    click('#cards .card', name, 'the card of ' + name)
    wait_for(lambda: ev("screenNow === 'machine' && cur && cur.name === %s" % js(name)), name + ' to open')


def fingers(moves):
    ev("(() => { const pv = document.querySelector('.mc.large .pv'), r = pv.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;"
       " for (const [t, id, dx, dy] of %s) pv.dispatchEvent(new PointerEvent('pointer' + t, { pointerId: id, pointerType: 'touch', clientX: x + dx, clientY: y + dy, bubbles: true, cancelable: true })); })()" % json.dumps(moves))


def cam():
    return ev("(() => { const i = document.querySelector('.pv:not(.cam) img'); return i && !i.hidden ? i.dataset.cam : ''; })()") or ''


# ---- sign in to the throw-away gateway ----
tid = c.send('Target.createTarget', {'url': BASE + '/'})['targetId']
D['S'] = S = c.send('Target.attachToTarget', {'targetId': tid, 'flatten': True})['sessionId']
for d in ('Runtime', 'Page', 'DOM'):
    c.send(d + '.enable', session=S)
# The numbers of the computer in the pictures are invented too (the real ones would be those of this computer).
GB = 1024 ** 3
STATS = {'cpu': 12, 'cores': 8, 'threads': 16, 'memTotal': 32 * GB, 'memFree': 21.4 * GB, 'disks': [{'free': 612 * GB, 'total': 931 * GB}], 'temp': 41, 'uptime': 3 * 86400 + 4 * 3600, 'os': 'Linux', 'load': [0.6, 0.4, 0.3]}
c.send('Page.addScriptToEvaluateOnNewDocument', {'source': """(() => { let t; Object.defineProperty(window, '__TAURI__', { configurable: true, get: () => t, set: (v) => {
  const inv = v.core.invoke;
  v.core.invoke = (cmd, args) => (cmd === 'agent_call' && args && args.method === 'stats' ? Promise.resolve(%s) : cmd === 'agent_route' ? Promise.resolve('lan') : inv(cmd, args));
  t = v; } }); })()""" % json.dumps(STATS)}, S)
size(405, 720, 8 / 3, True)
c.send('Page.navigate', {'url': BASE + '/'}, S)
wait_for(lambda: ev("location.origin === %s && document.readyState === 'complete'" % js(BASE)), 'the sign-in page')
pw = secrets.token_urlsafe(18)  # a throw-away password for this throw-away gateway; kept in memory only
if ev("fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: %s }) }).then((r) => r.status)" % js(pw)) != 200:
    print('could not sign in to the throw-away gateway')
    finish()
c.errors.clear()
start(BASE + '/?phone')
wait_for(lambda: ev("!$('intro').hidden"), 'the welcome pages')
ev("$('i-skip').click(); 1")
wait_for(lambda: ev("screenNow === 'list'"), 'the list')

# ---- the printers: found on the network, then given names ----
for label, kind, name in (('Klipper', 'moonraker', 'Workshop printer'), ('Elegoo', 'sdcp', 'Resin printer'), ('Creality', 'creality', 'Garage printer')):
    home('printer')
    click('#add' if ev("devices.some((x) => x.printer)") else '#ecta')
    click('#panel .prow2', label, timeout=40)
    wait_for(lambda: printer(kind) and ev("screenNow === 'machine' && cur.printer === %s" % js(kind)), 'the %s printer to be added' % label, 40)
    wait_for(lambda: ev("!!(devices.find((x) => x.printer === %s) || {}).via" % js(kind)), 'Fleet to note that the computer reaches the %s printer too' % label, 30)
    ev("(async () => { const d = (await invoke('list_devices')).find((x) => x.printer === %s); await invoke('save_device', { device: { ...d, name: %s } }); await load(); return 1; })()" % (js(kind), js(name)))
    wait_for(lambda: ev("devices.some((x) => x.name === %s)" % js(name)), 'the name ' + name)
# colours and pins, as someone would set them
ev("(() => { const t = (typeof TINTS !== 'undefined' && (Array.isArray(TINTS) ? TINTS.map((x) => (typeof x === 'string' ? x : x.n || x.id || x[0])) : Object.keys(TINTS))) || []; "
   "const set = (id, i) => t.length && store.set('tint:' + id, t[i % t.length]); set('pc', 0); set('studio', 3); set('m4', 2); store.set('pin:pc', '1'); OPT.set('showAddr', '0'); return t.join(); })()")

# ---- 1. the list ----
home('pc')
wait_for(lambda: text_of('#sum') == '3 of 5 online', 'the line that says how many are on: ' + text_of('#sum'), 30)
shot('p01-computers')

# ---- 2. one computer ----
open_card('Workshop PC')
wait_for(lambda: 'Memory of' in text_of('#m-body'), 'the numbers of the computer')
shot('p02-computer')
click('#m-body .tabs2 button', 'Controls')
shot('p03-controls')

# ---- 3. a print, with its model ----
home('printer')
open_card('Workshop printer')
click('#m-body .tabs2 button', 'Files')
click('#m-body .flist .fr', 'vase.gcode')
click('#panel button', 'Look at the model')
wait_for(lambda: '220 layers' in text_of('#m-body .pv-cap'), 'the picture of the file', 60)
click('#m-body .pv-big', '', 'the button that opens the model large')
wait_for(lambda: ev("!!document.querySelector('body > .mc.large')"), 'the large view of the model')
fingers([('down', 7, 0, 0)] + [('move', 7, -9 * i, 3 * i) for i in range(1, 9)] + [('up', 7, -72, 24)])
wait_for(lambda: cam() not in ('', '45 30 1'), 'the model turned: ' + cam(), 30)
time.sleep(2.5)  # the sharp picture follows the quick one
shot('p05-model')
click('.mc.large .pv-print', 'Print this file')
click('#panel button', 'Start printing')
wait_for(lambda: text_of('#m-body .pp-state') == 'Printing', 'the print to start', 40)
control('/set', {'kind': 'moonraker', 'progress': 0.62})
wait_for(lambda: text_of('#m-body .pp-pct') in ('62%', '63%'), 'the progress: ' + text_of('#m-body .pp-pct'), 40)
wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv:not(.cam) img'); return !!i && !i.hidden && i.naturalWidth > 100; })()"), 'the model of the print', 60)
ev("$('m-body').scrollTop = 0; 1")
shot('p04-printing', 2)
home('printer')
wait_for(lambda: '62%' in text_of('#cards') or '63%' in text_of('#cards'), 'the print in the list: ' + text_of('#cards')[:200], 30)
shot('p06-printers')

# ---- 4. Settings, and away from home ----
home('pc')
click('#setbtn')
wait_for(lambda: ev("screenNow === 'settings'"), 'Settings')
shot('p07-settings')
click('#set-away')
wait_for(lambda: text_of('#settings header h2') == 'Away from home', 'the page about being away from home')
shot('p08-away')
ev("document.querySelector('#away-list').scrollIntoView({ block: 'center' }); 1")
shot('p09-away-machines')

# ---- 5. a computer's window ----
size(1280, 960, 2, False)
start(BASE + '/?desktop')
wait_for(lambda: ev("document.body.classList.contains('wide')"), 'the wide layout')
home('pc')
wait_for(lambda: text_of('#sum') == '3 of 5 online', 'the line that says how many are on: ' + text_of('#sum'), 30)
open_card('Workshop PC')
wait_for(lambda: 'Memory of' in text_of('#m-body'), 'the numbers of the computer')
shot('w01-computer', 1.5)
home('printer')
open_card('Workshop printer')
control('/set', {'kind': 'moonraker', 'progress': 0.64})
wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv:not(.cam) img'); return !!i && !i.hidden && i.naturalWidth > 100; })()"), 'the model of the print', 60)
shot('w02-printer', 2.5)
click('#setbtn')
wait_for(lambda: ev("screenNow === 'settings'"), 'Settings')
shot('w03-settings')
print('done', flush=True)
os._exit(0)
