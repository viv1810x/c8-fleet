#!/usr/bin/env python3
# End-to-end check of Fleet's own screens (run it through test-app-ui.sh, which starts everything):
#   the real Fleet page in headless Chrome -> Fleet Web -> a Fleet Agent with the pretend screen.
# First sized like a phone: the lists, search, order, pinning, Settings, backups and the lock.
# Then like a computer's window: the list beside what is open, the keyboard, and a remote screen.
# Usage: test-app-ui.py <Fleet Web address> <an empty folder for files> <an empty folder for the browser> <version> [folder for screenshots]
import base64, hashlib, importlib.util, json, os, re, secrets, sys, time

BASE, FILES, PROFILE, VERSION = sys.argv[1:5]
SHOTS = sys.argv[5] if len(sys.argv) > 5 else ''

# the browser driver is the one the typing test uses
sys.argv = [sys.argv[0], BASE, os.devnull, PROFILE]
spec = importlib.util.spec_from_file_location('drive', os.path.join(os.path.dirname(os.path.abspath(__file__)), 'test-input.py'))
src = open(spec.origin).read().split('# ---- start ----')[0]
D = {'__name__': 'drive'}
exec(compile(src, spec.origin, 'exec'), D)
c, check, finish, wait_for = D['c'], D['check'], D['finish'], D['wait_for']


def ev(expr):
    return D['ev'](expr)


def gave_up():
    try:
        print('      the page showed: screen=%s | sheet=%r | toast=%r | lock=%r' % (
            ev("screenNow"), (ev("$('sheet').hidden ? '' : $('panel').textContent") or '')[:200], toast()[:200], (ev("$('lock').hidden ? '' : $('lock').textContent") or '')[:120]))
    except Exception as e:
        print('      (could not ask the page: %s)' % e)
    finish()


D['finish'] = gave_up


def js(s):
    return json.dumps(s)


def click(sel, text='', what=None, timeout=15):
    """Clicks the first visible element matching `sel` whose text contains `text`."""
    expr = "(() => { const b = [...document.querySelectorAll(%s)].find((x) => x.textContent.includes(%s) && x.offsetParent !== null && !x.disabled); if (!b) return false; b.click(); return true; })()" % (js(sel), js(text))
    wait_for(lambda: ev(expr), what or f'"{text}" to tap ({sel})', timeout)


def text_of(sel):
    return ev("(() => { const e = document.querySelector(%s); return e && e.offsetParent !== null ? e.textContent : ''; })()" % js(sel)) or ''


def shown(sel):
    return bool(ev("(() => { const e = document.querySelector(%s); return !!e && e.offsetParent !== null; })()" % js(sel)))


def toast():
    return ev("$('toast').hidden ? '' : $('toast').textContent") or ''


def shot(name):
    if not SHOTS:
        return
    time.sleep(0.5)
    r = c.send('Page.captureScreenshot', {'format': 'png'}, D['S'])
    open(os.path.join(SHOTS, name + '.png'), 'wb').write(base64.b64decode(r['data']))


def names():
    return ev("[...document.querySelectorAll('#cards .card .n')].map((x) => x.textContent)")


def home():
    ev("(() => { $('sheet').hidden = true; if (screenNow !== 'list') goBack(); })()")
    wait_for(lambda: ev("screenNow === 'list'"), 'the list')


def settings():
    home()
    click('#setbtn')
    wait_for(lambda: ev("screenNow === 'settings'"), 'Settings')


def choose(opt, label):
    """Taps one choice of an option under Settings."""
    click('#set-body [data-opt=%s] .seg button' % opt, label)


def key(k, ctrl=False):
    ev("document.dispatchEvent(new KeyboardEvent('keydown', { key: %s, ctrlKey: %s, bubbles: true, cancelable: true })); 1" % (js(k), 'true' if ctrl else 'false'))


def pin_tap(digits):
    for d in digits:
        click('#lock .pad button[data-k="%s"]' % d, '', 'the %s key of the lock' % d)


def set_file(sel, path):
    doc = c.send('DOM.getDocument', {'depth': 0}, D['S'])['root']['nodeId']
    node = c.send('DOM.querySelector', {'nodeId': doc, 'selector': sel}, D['S'])['nodeId']
    c.send('DOM.setFileInputFiles', {'files': [path], 'nodeId': node}, D['S'])


def start(url, width, height, phone):
    c.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': height, 'deviceScaleFactor': 2 if phone else 1, 'mobile': phone}, D['S'])
    c.send('Emulation.setTouchEmulationEnabled', {'enabled': phone}, D['S'])
    c.send('Page.navigate', {'url': url}, D['S'])
    wait_for(lambda: ev("typeof devices !== 'undefined' && devices.length > 0 && typeof openSettings === 'function' && typeof lockAsk === 'function'"), 'the list of machines')


# ---- start: sign in to the throw-away gateway ----
tid = c.send('Target.createTarget', {'url': BASE + '/'})['targetId']
D['S'] = S = c.send('Target.attachToTarget', {'targetId': tid, 'flatten': True})['sessionId']
for d in ('Runtime', 'Page', 'DOM'):
    c.send(d + '.enable', session=S)
c.send('Emulation.setDeviceMetricsOverride', {'width': 400, 'height': 860, 'deviceScaleFactor': 2, 'mobile': True}, S)
c.send('Page.navigate', {'url': BASE + '/'}, S)
wait_for(lambda: ev("location.origin === %s && document.readyState === 'complete'" % js(BASE)), 'the sign-in page')
pw = secrets.token_urlsafe(18)  # a throw-away password for this throw-away gateway; kept in memory only
if ev("fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: %s }) }).then((r) => r.status)" % js(pw)) != 200:
    print('FAIL: could not sign in to the test gateway')
    finish()
c.errors.clear()
start(BASE + '/?phone', 400, 860, True)
wait_for(lambda: ev("!$('intro').hidden"), 'the welcome pages')
check('the welcome pages have a page about printers', ev("(() => { let n = 0, found = false; while (n++ < 12) { if ($('slides').textContent.includes('3D printers')) found = true; if ($('i-skip').hidden) break; $('i-next').click(); } return found; })()"))
ev("$('i-next').click(); 1")
wait_for(lambda: ev("screenNow === 'list'"), 'the list')

# ---- 0. what Fleet Web tells the browser about keeping the page to itself ----
heads = ev("fetch('/app.js').then((r) => Object.fromEntries(['content-security-policy', 'x-frame-options', 'x-content-type-options', 'referrer-policy'].map((k) => [k, r.headers.get(k) || ''])))")
csp = heads['content-security-policy']
check('Fleet Web forbids being shown inside another page, scripts from elsewhere and guessed file types', heads['x-frame-options'] == 'DENY' and heads['x-content-type-options'] == 'nosniff' and heads['referrer-policy'] == 'no-referrer'
      and "script-src 'self';" in csp and "frame-ancestors 'none'" in csp and "object-src 'none'" in csp and 'unsafe-eval' not in csp, str(heads))
check('an inline script is not run', ev("(() => { const s = document.createElement('script'); s.textContent = 'window.__inline = 1'; document.head.appendChild(s); s.remove(); return window.__inline === undefined; })()"))

# ======== A. sized like a phone ========
# ---- 1. the list ----
check('the three lists are at the bottom, each with how many it holds', ev("[...document.querySelectorAll('#tabs button')].map((b) => b.querySelector('.lbl').textContent + ':' + b.querySelector('.n').textContent).join()") == 'Computers:6,Servers:2,Printers:', ev("[...document.querySelectorAll('#tabs button')].map((b) => b.textContent).join()"))
check('the bar with the lists sits at the bottom of a phone', ev("$('nav').getBoundingClientRect().bottom > innerHeight - 4 && $('nav').getBoundingClientRect().top > innerHeight - 110"))
wait_for(lambda: text_of('#sum') == '2 of 6 online', 'the line that says how many are online: ' + text_of('#sum'), 25)
check('a line under the title says how many are online', text_of('#sum') == '2 of 6 online')
check('machines are listed in the order they were added', names() == ['Workshop PC', 'Studio PC', 'Laptop', 'Garden shed PC', 'Old tower', 'attic machine'], str(names()))
check('a machine that is off and can be woken offers that', 'Wake' in ev("[...document.querySelectorAll('#cards .card')].find((x) => x.textContent.includes('Garden shed')).textContent"))
shot('a01-list')

# ---- 2. search ----
check('with this many machines there is a search box', shown('#search'))
ev("(() => { $('search').value = 'STUD'; $('search').dispatchEvent(new Event('input')); })()")
check('typing finds a machine by name, whatever the case', names() == ['Studio PC'], str(names()))
ev("(() => { $('search').value = '127.0.0.43'; $('search').dispatchEvent(new Event('input')); })()")
check('and by address', names() == ['Old tower'], str(names()))
ev("(() => { $('search').value = 'zebra'; $('search').dispatchEvent(new Event('input')); })()")
check('nothing found is said so', names() == [] and 'Nothing here matches' in text_of('#cards .nomatch'), text_of('#cards'))
shot('a02-search')
click('#tabs button', 'Servers')
check('going to another list clears the search', ev("$('search').value") == '' and names() == ['Media box', 'Backup server'] and not shown('#search'), str(names()))
click('#tabs button', 'Printers')
check('an empty list says how to fill it', text_of('#etitle') == 'No printers yet' and text_of('#ecta') == 'Find my printer' and text_of('#sum') == '')
click('#tabs button', 'Computers')

# ---- 3. the order, and pinning ----
settings()
shot('a03-settings')
check('Settings shows the version', text_of('#set-version') == 'Version' + VERSION, text_of('#set-version'))
choose('sort', 'By name')
home()
check('by name: capital letters and small ones are sorted together', names() == ['attic machine', 'Garden shed PC', 'Laptop', 'Old tower', 'Studio PC', 'Workshop PC'], str(names()))
settings()
choose('sort', 'Online first')
home()
check('online first', names()[:2] == ['Workshop PC', 'Studio PC'] and names()[2:] == ['Laptop', 'Garden shed PC', 'Old tower', 'attic machine'], str(names()))
ev("[...document.querySelectorAll('#cards .card')].find((x) => x.textContent.includes('Old tower')).querySelector('.more').click()")
click('#panel button', 'Pin to the top')
check('a pinned machine comes first and is marked', names()[0] == 'Old tower' and ev("!!document.querySelector('#cards .card .n .pin')") and ev("document.querySelectorAll('#cards .card .pin').length") == 1, str(names()))
settings()
choose('sort', 'As added')
home()
check('pinned stays first in every order', names() == ['Old tower', 'Workshop PC', 'Studio PC', 'Laptop', 'Garden shed PC', 'attic machine'], str(names()))

# ---- 4. options ----
settings()
ev("document.querySelector('#set-body [data-opt=showAddr] input').click()")
home()
subs = ev("[...document.querySelectorAll('#cards .card .s')].map((x) => x.textContent)")
check('addresses can be hidden in the lists', all('127.' not in x for x in subs) and subs[1] == 'Linux' and 'Windows' in subs, str(subs))
settings()
ev("document.querySelector('#set-body [data-opt=showAddr] input').click()")
choose('text', 'Large')
check('text size: large makes everything larger', ev("document.documentElement.dataset.text") == 'large' and ev("getComputedStyle(document.documentElement).fontSize") == '18px', ev("getComputedStyle(document.documentElement).fontSize"))
choose('text', 'Normal')
click('#set-body .seg button', 'Light')
check('a light theme', ev("document.documentElement.dataset.theme") == 'light' and ev("getComputedStyle(document.body).backgroundColor") == 'rgb(244, 245, 248)', ev("getComputedStyle(document.body).backgroundColor"))
shot('a04-settings-light')
home()
shot('a05-list-light')
settings()
click('#set-body .seg button', 'Dark')
choose('tempUnit', '°F')
check('temperatures in Fahrenheit', ev("fmtTemp(100, true) + ' ' + fmtTemp(60)") == '212°F 140°', ev("fmtTemp(100, true)"))
choose('tempUnit', '°C')
check('and back in Celsius', ev("fmtTemp(100, true) + ' ' + fmtTemp(60)") == '100°C 60°')
choose('startTab', 'Servers')
choose('refresh', '5 s')
choose('quality', 'Sharp')
choose('termSize', 'Large')
ev("$('set-body').scrollTop = 99999")
shot('a06-settings-lower')
start(BASE + '/?phone', 400, 860, True)
check('what was chosen is kept, and Fleet opens with the list that was asked for', ev("tab") == 'server' and ev("OPT.get('refresh') + OPT.get('quality') + OPT.get('termSize') + OPT.get('sort')") == '5sharp15added' and names() == ['Media box', 'Backup server'], ev("tab"))
check('the welcome pages are not shown a second time', ev("screenNow") == 'list')
settings()
click('#set-reset')
click('#panel button', 'Reset')
check('Reset all settings puts everything back, and leaves the machines and what was pinned', ev("OPT.get('refresh') + OPT.get('quality') + OPT.get('startTab')") == '15autolast' and ev("devices.length") == 8 and ev("pinned(devices.find((x) => x.name === 'Old tower'))"), ev("OPT.get('startTab')"))
home()
click('#tabs button', 'Computers')

# ---- 5. a machine ----
click('#cards .card', 'Workshop PC')
wait_for(lambda: ev("screenNow === 'machine' && !!document.querySelector('#m-body .stats')"), 'what the machine says about itself')
check('a machine opens with its screen, its terminal and its numbers', 'See and control' in text_of('#m-body .tiles') and ev("document.querySelectorAll('#m-body .stat').length") >= 3 and text_of('#m-body .mhead .st') == 'Online', text_of('#m-body .mhead'))
shot('a07-machine')
click('#m-body .tabs2 button', 'Controls')
time.sleep(0.6)
shot('a08-controls')
ev("(() => { OPT.set('confirmPower', '0'); })()")
click('#m-body .tabs2 button', 'Overview')
check('power: asking first is the rule', ev("(() => { OPT.set('confirmPower', '1'); [...document.querySelectorAll('#m-body .pb')].find((x) => x.textContent === 'Restart').click(); const t = $('sheet').hidden ? '' : $('panel').textContent; $('sheet').hidden = true; return t; })()").startswith('Restart Workshop PC?'))
home()

# ---- 5b. away from home ----
settings()
check('Settings says how many machines are ready for away from home', text_of('#set-away') == 'Set up Tailscale0 of 8 ready', text_of('#set-away'))
click('#set-away')
wait_for(lambda: text_of('#settings header h2') == 'Away from home', 'the page about being away from home')
steps = ev("[...document.querySelectorAll('#set-body .step b')].map((x) => x.textContent)")
# (this test reaches the machines through Fleet Web, so that is where Tailscale has to be; the apps say "this phone" or "this computer")
check('the page takes you through Tailscale in four steps', len(steps) == 4 and steps[0] == 'Get Tailscale on the computer that runs Fleet Web' and steps[2] == 'Let Fleet find the addresses', str(steps))
rows = ev("Object.fromEntries([...document.querySelectorAll('#away-list .away-m')].map((x) => [x.firstChild.textContent, x.lastChild.textContent]))")
check('and says where each machine stands', rows.get('Workshop PC') == 'Not set up yet' and rows.get('Laptop', '').startswith('No Fleet Agent on it') and len(rows) == 8, str(rows))
shot('a12-away')
ev("(() => { window.__opened = []; window.open = (url) => { window.__opened.push(url); return null; }; })()")
click('#away-get')
check('"Get Tailscale" opens the page where it is downloaded', ev("window.__opened.join()") == 'https://tailscale.com/download', str(ev("window.__opened")))
click('#away-check')
wait_for(lambda: ev("(devices.find((x) => x.name === 'Workshop PC') || {}).tsHost") == '100.101.102.103', 'the Tailscale address of the computer to be found', 30)
wait_for(lambda: 'machines are ready' in toast(), 'being told how it went: ' + toast())
rows = ev("Object.fromEntries([...document.querySelectorAll('#away-list .away-m')].map((x) => [x.firstChild.textContent, x.lastChild.textContent]))")
check('"Check my machines" asks each computer for its Tailscale address and keeps it', rows.get('Workshop PC') == 'Ready, address found' and toast().startswith('1 of 8 machines are ready'), str(rows.get('Workshop PC')) + ' | ' + toast())
shot('a13-away-found')
ev("goBack()")
check('Back goes to Settings, which now counts that machine', ev("screenNow") == 'settings' and text_of('#settings header h2') == 'Settings' and text_of('#set-away') == 'Set up Tailscale1 of 8 ready', text_of('#set-away'))
ev("goBack()")
check('and Back again to the list', ev("screenNow") == 'list')

# ---- 6. a backup ----
# what the page hands to the browser as a download is kept here instead of being written to this computer
ev("(() => { window.__saved = []; window.__names = []; const mk = URL.createObjectURL.bind(URL); URL.createObjectURL = (b) => { window.__saved.push(b); return mk(b); }; const go = HTMLAnchorElement.prototype.click; HTMLAnchorElement.prototype.click = function () { if (this.hasAttribute('download')) window.__names.push(this.download); else go.call(this); }; store.set('tint:' + devices.find((x) => x.name === 'Old tower').id, '#14b8a6'); })()")
settings()
click('#set-export')
check('saving asks whether passwords and keys go into the file', 'With passwords and keys' in text_of('#panel') and 'Without passwords and keys' in text_of('#panel') and 'keep it somewhere private' in text_of('#panel .sub'), text_of('#panel'))
click('#panel button', 'Without passwords and keys')
wait_for(lambda: ev("window.__saved.length === 1"), 'the backup file')
plain = json.loads(ev("window.__saved[0].text()"))
check('a backup without them holds every machine and no password or key', plain['app'] == 'Fleet' and len(plain['devices']) == 8 and plain['secrets'] is False and all(not d.get(k) for d in plain['devices'] for k in ('pass', 'key', 'agentKey', 'printerKey')), str([d['name'] for d in plain['devices']]))
check('and says so afterwards', 'Saved 8 machines' in toast() and 'private' not in toast(), toast())
check('the file is named after the day', re.fullmatch(r'fleet-backup-\d{4}-\d\d-\d\d\.json', ev("window.__names[0]") or '') is not None, str(ev("window.__names")))
click('#set-export')
click('#panel button', 'With passwords and keys')
wait_for(lambda: ev("window.__saved.length === 2"), 'the second backup file')
full = json.loads(ev("window.__saved[1].text()"))
by = {d['name']: d for d in full['devices']}
check('a backup with them holds the keys too, and reminds to keep the file private', len(by['Workshop PC']['agentKey']) > 20 and by['Studio PC']['pass'] != '' and 'Keep that file private' in toast(), toast())
check('what was pinned and coloured is in the backup', full['looks'].get(by['Old tower']['id']) == {'tint': '#14b8a6', 'pin': True}, str(full['looks']))
path = os.path.join(FILES, 'fleet-backup.json')
open(path, 'w').write(json.dumps(full))
ev("Promise.all(['Old tower', 'Studio PC', 'Media box'].map((n) => invoke('delete_device', { id: devices.find((x) => x.name === n).id }))).then(() => load()).then(() => devices.length)")
wait_for(lambda: ev("devices.length") == 5, 'three machines to be gone')
ev("(() => { for (const k of store.keys()) if (/^(tint|pin):/.test(k)) store.set(k, null); })()")
set_file('#imp-pick', path)
wait_for(lambda: 'Add 3 machines?' in text_of('#panel h3'), 'the question before machines are added: ' + text_of('#panel') + toast())
check('adding from a backup says how many are new and how many are here already', '5 already here' in text_of('#panel .sub'), text_of('#panel .sub'))
click('#panel button', 'Add them')
wait_for(lambda: ev("devices.length") == 8, 'the machines from the backup')
back = ev("(() => { const d = devices.find((x) => x.name === 'Studio PC'), o = devices.find((x) => x.name === 'Old tower'), m = devices.find((x) => x.name === 'Media box'); return { pass: d.pass, port: d.statusPort, kind: d.kind, pin: pinned(o), tint: tintOf(o), group: m.group }; })()")
check('they come back as they were: password, system, list, pin and colour', back == {'pass': by['Studio PC']['pass'], 'port': by['Studio PC']['statusPort'], 'kind': 'Windows', 'pin': True, 'tint': '#14b8a6', 'group': 'server'}, str({k: v for k, v in back.items() if k != 'pass'}))
set_file('#imp-pick', path)
wait_for(lambda: 'already here' in toast(), 'being told that nothing is new: ' + toast())
check('adding the same backup again adds nothing', ev("devices.length") == 8 and toast() == 'Every machine in that backup is already here.', toast())
junk = os.path.join(FILES, 'notes.json')
open(junk, 'w').write('{"app": "Something else", "devices": "no"}')
set_file('#imp-pick', junk)
wait_for(lambda: 'not a Fleet backup' in toast(), 'a file that is not a backup to be refused: ' + toast())
open(junk, 'w').write('not json at all')
ev("$('toast').hidden = true")
set_file('#imp-pick', junk)
wait_for(lambda: 'not a Fleet backup' in toast(), 'a file that is not even JSON to be refused: ' + toast())
check('a file that is not a backup is refused and changes nothing', ev("devices.length") == 8)
odd = os.path.join(FILES, 'odd.json')
open(odd, 'w').write(json.dumps({'app': 'Fleet', 'devices': [{'host': 'printer.example', 'group': 'printer', 'printer': 'no-such-kind', 'name': 'Odd'}, {'host': ' 10.9.9.9 ', 'name': 7, 'sshPort': 'abc', 'group': 'nonsense', 'agentPort': 99999999}, {'name': 'no address'}, 'text', None]}))
set_file('#imp-pick', odd)
wait_for(lambda: 'Add 2 machines?' in text_of('#panel h3'), 'the odd backup: ' + text_of('#panel') + toast())
click('#panel button', 'Add them')
wait_for(lambda: ev("devices.length") == 9, 'the usable machine of the odd backup')
got = ev("(() => { const d = devices.find((x) => x.host === '10.9.9.9'); return d ? [d.name, d.sshPort, d.group, d.agentPort] : null; })()")
check('a backup with odd entries adds what is usable, tidied, and skips the rest', got == ['', 22, 'pc', 65535] and not ev("devices.some((x) => x.name === 'Odd')"), str(got))
ev("invoke('delete_device', { id: devices.find((x) => x.host === '10.9.9.9').id }).then(() => load()).then(() => 1)")
home()

# ---- 7. the lock ----
digests = {n: hashlib.sha256(b'a' * n).hexdigest() for n in (0, 1, 55, 56, 63, 64, 65, 119, 120, 1000)}
check('the hash the lock uses is SHA-256', ev("sha256hex('abc')") == hashlib.sha256(b'abc').hexdigest() and all(ev("sha256hex('a'.repeat(%d))" % n) == h for n, h in digests.items()) and ev("sha256hex('grüße 🙂')") == hashlib.sha256('grüße 🙂'.encode()).hexdigest())
check('there is no lock until one is set', not ev("lockOn()") and ev("$('lock').hidden"))
ev("lockSetup()")
wait_for(lambda: text_of('#lock h2') == 'Choose a PIN', 'the lock asking for a new PIN')
pin_tap('24')
check('a PIN needs four digits', ev("getComputedStyle(document.querySelector('#lock .btn.pri')).visibility") == 'hidden')
pin_tap('68')
shot('a09-lock-new')
click('#lock .btn.pri', 'Next')
wait_for(lambda: text_of('#lock h2') == 'Enter it once more', 'the lock asking again')
pin_tap('2469')
check('a second entry that differs is refused', 'not the same' in text_of('#lock p') and not ev("lockOn()"), text_of('#lock p'))
pin_tap('2468')
wait_for(lambda: ev("$('lock').hidden && lockOn()"), 'the lock to be set')
kept = ev("JSON.stringify(Object.fromEntries(store.keys().filter((k) => k.startsWith('lock')).map((k) => [k, store.get(k)])))")
check('only a salted hash of the PIN is kept', '2468' not in kept and len(json.loads(kept)['lockHash']) == 64 and len(json.loads(kept)['lockSalt']) == 32, re.sub(r'[0-9a-f]{20,}', '…', kept))
ev("lockAsk()")
wait_for(lambda: text_of('#lock h2') == 'Fleet is locked', 'the lock')
shot('a10-locked')
check('while locked, nothing behind the lock can be reached', ev("$('list').inert === true && $('sheet').inert === true") and ev("(() => { const b = screenNow; goBack(); document.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true })); return screenNow === b && !$('lock').hidden; })()"))
pin_tap('1111')
check('a wrong PIN stays out', 'Wrong PIN' in text_of('#lock p') and not ev("$('lock').hidden"), text_of('#lock p'))
pin_tap('2468')
wait_for(lambda: ev("$('lock').hidden"), 'the right PIN to open the lock')
check('the right PIN opens it, and everything is reachable again', ev("$('list').inert === false && !$('lock').textContent"))
# coming back from the background
ev("(() => { window.__hid = false; Object.defineProperty(document, 'hidden', { get: () => window.__hid, configurable: true }); window.__away = (ms) => { window.__hid = true; document.dispatchEvent(new Event('visibilitychange')); hiddenAt -= ms; window.__hid = false; document.dispatchEvent(new Event('visibilitychange')); }; })()")
ev("window.__away(1000)")
check('coming back to Fleet asks for the PIN again', text_of('#lock h2') == 'Fleet is locked')
for k in '2468':
    key(k)
wait_for(lambda: ev("$('lock').hidden"), 'the PIN typed on a keyboard to open the lock')
check('the PIN can be typed on a keyboard', True)
ev("(() => { OPT.set('lockAfter', '300'); window.__away(120000); })()")
check('with "after 5 minutes", two minutes away do not lock', ev("$('lock').hidden"))
ev("window.__away(301000)")
check('and more than five do', text_of('#lock h2') == 'Fleet is locked')
pin_tap('2468')
wait_for(lambda: ev("$('lock').hidden"), 'the lock to open')
ev("(() => { OPT.set('lockAfter', '0'); lockHold(); window.__away(5000); })()")
check('picking a file (which leaves Fleet for a moment) does not lock', ev("$('lock').hidden"))
ev("window.__away(5000)")
for _ in range(5):
    pin_tap('0000')
check('after five wrong tries there is a wait', ev("lockWait()") > 20 and 'Wait' in text_of('#lock p'), text_of('#lock p'))
pin_tap('2468')
check('during the wait even the right PIN is not taken', not ev("$('lock').hidden") and 'Too many wrong tries' in text_of('#lock p'), text_of('#lock p'))
ev("store.set('lockUntil', String(Date.now() - 1))")
click('#lock .forgot')
check('"Forgot the PIN?" says what it costs before doing anything', 'forgets every machine' in text_of('#lock p') and ev("devices.length") == 8, text_of('#lock p'))
shot('a11-forgot')
click('#lock .btn', 'Back')
wait_for(lambda: text_of('#lock h2') == 'Fleet is locked', 'the lock again')
pin_tap('2468')
wait_for(lambda: ev("$('lock').hidden"), 'the lock to open after the wait')
check('once the wait is over the right PIN opens it', ev("!store.get('lockFails')"))
ev("lockTurnOff()")
wait_for(lambda: text_of('#lock h2') == 'Turn the lock off', 'the PIN being asked for before the lock goes')
pin_tap('2460')
check('the lock cannot be turned off without the PIN', ev("lockOn()") and 'Wrong PIN' in text_of('#lock p'))
pin_tap('2468')
wait_for(lambda: ev("$('lock').hidden && !lockOn()"), 'the lock to be off')
check('with the PIN it can', not ev("store.keys().some((k) => k.startsWith('lock'))"))
home()

# ======== B. sized like a computer's window ========
c.errors_phone = list(c.errors)
start(BASE + '/?desktop', 1280, 800, False)
wait_for(lambda: ev("screenNow === 'list'"), 'the list')
check('in a wide window the list stays at the left', ev("document.body.classList.contains('wide')") and shown('#idle') and ev("$('list').getBoundingClientRect().width") < 400 and ev("$('nav').getBoundingClientRect().top") < 200, str(ev("$('list').getBoundingClientRect().width")))
check('and the search box is always there', shown('#search'))
shot('b01-wide')
click('#cards .card', 'Workshop PC')
wait_for(lambda: ev("screenNow === 'machine' && !!document.querySelector('#m-body .stats')"), 'the machine beside the list')
check('a machine opens beside the list, and is marked in it', shown('#list') and shown('#machine') and not shown('#idle') and ev("$('machine').getBoundingClientRect().left") >= 340 and ev("document.querySelector('#cards .card.sel .n').textContent") == 'Workshop PC')
shot('b02-wide-machine')
click('#cards .card', 'Studio PC')
wait_for(lambda: ev("cur.name === 'Studio PC'"), 'the other machine')
check('picking another machine swaps what is beside the list', ev("document.querySelectorAll('#cards .card.sel').length") == 1 and ev("document.querySelector('#cards .card.sel .n').textContent") == 'Studio PC' and text_of('#m-body .mhead .n') == 'Studio PC')
key('Escape')
check('Escape closes it', ev("screenNow") == 'list' and shown('#idle') and ev("document.querySelectorAll('#cards .card.sel').length") == 0)
key('k', ctrl=True)
check('Ctrl+K goes to the search box', ev("document.activeElement === $('search')"))
ev("(() => { $('search').value = 'lap'; $('search').dispatchEvent(new Event('input')); })()")
key('Escape')
check('Escape empties it', ev("$('search').value") == '' and len(names()) == 6)
key(',', ctrl=True)
check('Ctrl+, opens Settings beside the list', ev("screenNow") == 'settings' and shown('#list') and shown('#settings'))
shot('b03-wide-settings')
click('#set-away')
wait_for(lambda: text_of('#settings header h2') == 'Away from home', 'the page about being away from home, beside the list')
check('away from home: in a wide window the page has its own way back to Settings', shown('#set-body .away-back') and ev("document.querySelectorAll('#set-body .step').length") == 4)
shot('b03b-wide-away')
click('#set-body .away-back')
check('which leads back there', text_of('#settings header h2') == 'Settings' and shown('#set-away'))
key('n', ctrl=True)
check('Ctrl+N starts a new machine', ev("screenNow") == 'edit' and shown('#form'))
ev("$('e-cancel').click()")
ev("document.querySelector('#cards .card .more').click()")
box = ev("(() => { const r = $('panel').getBoundingClientRect(); return [r.left, r.right, r.top, r.bottom, innerWidth, innerHeight]; })()")
check('questions come as a box in the middle, not as a sheet from below', box[3] < box[5] - 40 and box[2] > 40 and abs((box[0] + box[1]) / 2 - box[4] / 2) < 3, str(box))
shot('b04-wide-dialog')
ev("$('sheet').hidden = true")
click('#cards .card', 'Workshop PC')
click('#m-body .tile', 'Screen')
wait_for(lambda: ev("screenNow === 'viewer' && vw.shown"), 'the remote screen', 30)
check('a remote screen takes the whole window', not shown('#list') and ev("$('viewer').getBoundingClientRect().width") == 1280)
key('n', ctrl=True)
key(',', ctrl=True)
key('k', ctrl=True)
check('while it is open, Ctrl+N and the like are left to the other machine', ev("screenNow") == 'viewer')
shot('b05-wide-viewer')
ev("$('v-close').click()")
wait_for(lambda: ev("screenNow === 'machine'"), 'the machine again')
c.send('Emulation.setDeviceMetricsOverride', {'width': 700, 'height': 800, 'deviceScaleFactor': 1, 'mobile': False}, S)
wait_for(lambda: not ev("document.body.classList.contains('wide')"), 'the window to count as narrow')
check('made narrow, the window shows one thing at a time again', shown('#machine') and not shown('#list'))
c.send('Emulation.setDeviceMetricsOverride', {'width': 1280, 'height': 800, 'deviceScaleFactor': 1, 'mobile': False}, S)
wait_for(lambda: ev("document.body.classList.contains('wide')"), 'the window to count as wide')
check('and wide again, both', shown('#machine') and shown('#list'))
key('Escape')

# ---- last: the way back in without the PIN ----
ev("(() => { store.set('lockSalt', 'ab'); store.set('lockHash', pinHash('ab', '1357')); store.set('lockLen', '4'); lockAsk(); })()")
click('#lock .forgot')
click('#lock .btn', 'Forget everything')
wait_for(lambda: ev("$('lock').hidden && devices.length === 0"), 'Fleet to be emptied')
check('"Forgot the PIN?" empties Fleet and takes the lock away', not ev("lockOn()") and ev("screenNow") == 'list' and text_of('#etitle') == 'No computers yet' and ev("!store.keys().some((k) => /^(tint|pin):/.test(k))"))
shot('b06-empty')
NAME = 'Octo' + 'Print'
check('no other product\'s protected name is in the page or its files', all(NAME not in ev("fetch(%s).then((r) => r.text())" % js('/' + f)) for f in ('app.js', 'printers.js', 'settings.js', 'options.js', 'app.css', 'config.js')) and NAME not in ev("document.documentElement.outerHTML"))
finish()
