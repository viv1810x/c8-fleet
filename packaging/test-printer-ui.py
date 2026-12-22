#!/usr/bin/env python3
# End-to-end check of the printer screens (run it through test-printer-ui.sh, which starts everything):
#   the real Fleet page in headless Chrome -> Fleet Web -> the pretend printers of printer-sim.py,
#   and for "through a computer at home" -> Fleet Web -> a Fleet Agent -> the pretend printers.
# It finds and adds the six kinds of printer the way a person would (tapping what the page shows),
# sends a file and prints it, watches the progress, the model picture and the camera, pauses, cancels,
# deletes, and checks what the pretend printers were actually told.
# Usage: test-printer-ui.py <Fleet Web address> <control address of the pretend printers> <the same, of the far printer> <folder with sample files> <empty folder for the browser> [folder for screenshots]
import base64, importlib.util, json, math, os, re, secrets, sys, time, urllib.request

BASE, CONTROL, CONTROL2, SAMPLES, PROFILE = sys.argv[1:6]
SHOTS = sys.argv[6] if len(sys.argv) > 6 else ''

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
    """When a wait runs out: say what the page was showing, then stop."""
    try:
        print('      the page showed: screen=%s | sheet=%r | toast=%r | printer screen=%r' % (
            ev("[...document.querySelectorAll('.screen')].filter((x) => !x.hidden).map((x) => x.id).join()"),
            (ev("$('sheet').hidden ? '' : $('panel').textContent") or '')[:240], toast()[:240],
            (ev("$('machine').hidden ? '' : document.querySelector('#m-body .mhead').textContent + ' / ' + document.querySelector('#m-body .pp-state').textContent + ' / ' + document.querySelector('#m-body .pp-msg').textContent") or '')[:240]))
        print('      printers: ' + (ev("devices.filter((x) => x.printer).map((x) => x.printer + (x.via ? ' through a computer' : ' directly')).join(', ')") or ''))
    except Exception as e:
        print('      (could not ask the page: %s)' % e)
    finish()


D['finish'] = gave_up


def control2(path, body=None):
    return control(path, body, CONTROL2)


def control(path, body=None, base=None):
    req = urllib.request.Request((base or CONTROL) + path, data=json.dumps(body).encode() if body is not None else None)
    return json.loads(urllib.request.urlopen(req, timeout=5).read())


def js(s):
    return json.dumps(s)


def click(sel, text='', what=None, timeout=15):
    """Clicks the first visible element matching `sel` whose text contains `text`."""
    expr = "(() => { const b = [...document.querySelectorAll(%s)].find((x) => x.textContent.includes(%s) && x.offsetParent !== null && !x.disabled); if (!b) return false; b.click(); return true; })()" % (js(sel), js(text))
    wait_for(lambda: ev(expr), what or f'"{text}" to tap ({sel})', timeout)


def text_of(sel):
    return ev("(() => { const e = document.querySelector(%s); return e && e.offsetParent !== null ? e.textContent : ''; })()" % js(sel)) or ''


def toast():
    return ev("$('toast').hidden ? '' : $('toast').textContent") or ''


def shot(name):
    if not SHOTS:
        return
    time.sleep(0.5)  # let what is sliding in arrive
    r = c.send('Page.captureScreenshot', {'format': 'png'}, D['S'])
    open(os.path.join(SHOTS, name + '.png'), 'wb').write(base64.b64decode(r['data']))


def far():
    """The printer that only the computer at home can reach."""
    return ev("(() => { const d = devices.find((x) => x.host === '127.0.0.5'); return d ? { id: d.id, name: d.name, via: d.via } : null; })()")


def printer(kind):
    return ev("(() => { const d = devices.find((x) => x.printer === %s && x.host !== '127.0.0.5'); return d ? { id: d.id, name: d.name, via: d.via, key: !!d.printerKey, pid: d.printerId } : null; })()" % js(kind))


def open_printer(kind):
    ev("(() => { $('sheet').hidden = true; if ($('list').hidden) $('m-back').click(); tab = 'printer'; render(); })()")
    click('#cards .card[data-id=%s]' % js(printer(kind)['id']), '', 'the card of the ' + kind + ' printer')
    wait_for(lambda: ev("!$('machine').hidden && cur && cur.printer === %s" % js(kind)), 'the printer screen')


def state():
    return text_of('#m-body .pp-state')


def pick_file(name):
    doc = c.send('DOM.getDocument', {'depth': 0}, D['S'])['root']['nodeId']
    node = c.send('DOM.querySelector', {'nodeId': doc, 'selector': '#p-pick'}, D['S'])['nodeId']
    c.send('DOM.setFileInputFiles', {'files': [os.path.join(SAMPLES, name)], 'nodeId': node}, D['S'])


def pick_files(names):
    doc = c.send('DOM.getDocument', {'depth': 0}, D['S'])['root']['nodeId']
    node = c.send('DOM.querySelector', {'nodeId': doc, 'selector': '#p-pick'}, D['S'])['nodeId']
    c.send('DOM.setFileInputFiles', {'files': [os.path.join(SAMPLES, n) for n in names], 'nodeId': node}, D['S'])


def cam():
    """From where the model is drawn: "turn tilt closeness"."""
    return ev("(() => { const i = document.querySelector('.pv:not(.cam) img'); return i && !i.hidden ? i.dataset.cam : ''; })()") or ''


def fingers(moves):
    """Fingers on the large picture of the model. `moves`: a list of (what, finger, right, down) from its middle."""
    ev("(() => { const pv = document.querySelector('.mc.large .pv'), r = pv.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;"
       " for (const [t, id, dx, dy] of %s) pv.dispatchEvent(new PointerEvent('pointer' + t, { pointerId: id, pointerType: 'touch', clientX: x + dx, clientY: y + dy, bubbles: true, cancelable: true })); })()" % json.dumps(moves))


def layer_in(sel):
    """The layer number in a line like "Layer 8 of 15 ...", or 0."""
    m = re.match(r'Layer (\d+) of', text_of(sel))
    return int(m.group(1)) if m else 0


def view_shown():
    return ev("(() => { const i = document.querySelector('#m-body .pv:not(.cam) img'); return i && !i.hidden ? i.dataset.view : ''; })()")


def big_gcode(path, layers=300, per=260):
    """A file of a few megabytes, so that it travels in several pieces."""
    out, e = ['G28', 'G90', 'M82', 'G92 E0'], 0.0
    for l in range(layers):
        out.append('G1 Z%.2f F600' % (0.2 * (l + 1)))
        for i in range(per + 1):
            a = 2 * math.pi * i / per
            r = 30 + 5 * math.sin(a * 6 + l / 20)
            e += 0.02
            out.append('G1 X%.3f Y%.3f E%.5f' % (100 + r * math.cos(a), 100 + r * math.sin(a), e))
    open(path, 'w').write('\n'.join(out) + '\n')
    return os.path.getsize(path)


def model_shown():
    return ev("(() => { const i = document.querySelector('#m-body .pv:not(.cam) img'); return i && !i.hidden && i.naturalWidth > 100 ? i.src.length : 0; })()")


# ---- start: sign in to the throw-away gateway ----
tid = c.send('Target.createTarget', {'url': BASE + '/'})['targetId']
D['S'] = S = c.send('Target.attachToTarget', {'targetId': tid, 'flatten': True})['sessionId']
c.send('Runtime.enable', session=S)
c.send('Page.enable', session=S)
c.send('DOM.enable', session=S)
c.send('Emulation.setDeviceMetricsOverride', {'width': 400, 'height': 860, 'deviceScaleFactor': 2, 'mobile': True}, S)  # a phone
c.send('Page.navigate', {'url': BASE + '/'}, S)
wait_for(lambda: ev("location.origin === %s && document.readyState === 'complete'" % js(BASE)), 'the sign-in page')
pw = secrets.token_urlsafe(18)  # a throw-away password for this throw-away gateway; kept in memory only
if ev("fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: %s }) }).then((r) => r.status)" % js(pw)) != 200:
    print('FAIL: could not sign in to the test gateway')
    finish()
c.errors.clear()
c.send('Page.navigate', {'url': BASE + '/'}, S)
wait_for(lambda: ev("typeof devices !== 'undefined' && devices.length === 1 && typeof openPrinter === 'function'"), 'the list of machines')
wait_for(lambda: ev("!$('intro').hidden"), 'the welcome pages')
ev("$('i-skip').click(); 1")
wait_for(lambda: ev("!$('list').hidden"), 'the list')

# ---- 1. the Printers tab, empty ----
click('#tabs button', 'Printers')
check('there is a Printers tab, empty at first', text_of('#etitle') == 'No printers yet' and text_of('#ecta') == 'Find my printer', text_of('#etitle'))
shot('01-empty')

# ---- 2. finding printers ----
click('#ecta')
wait_for(lambda: ev("document.querySelectorAll('#panel .prow2').length >= 6"), 'the printers that were found: ' + text_of('#panel'), 30)
found = ev("[...document.querySelectorAll('#panel .prow2')].map((b) => b.textContent)")
check('finds all six kinds of printer on the network', len(found) == 6 and all(any(k in f for f in found) for k in ('Klipper', 'Print server', 'Prusa', 'Elegoo', 'Bambu Lab', 'Creality')), ' | '.join(found))
check('a Bambu Lab printer is listed by the name it announces', any(f.startswith('Sim P1S') and 'Bambu Lab P1S' in f for f in found), ' | '.join(found))
mark = text_of('#panel .pmarks')
check('other makers\' names come with the note that Fleet is independent', 'not made, supported or endorsed' in mark and 'names belong to their owners' in mark, mark[:120])
shot('02-found')

# ---- 3. adding them: one tap, a key only where the printer wants one ----
click('#panel .prow2', 'Klipper')
wait_for(lambda: printer('moonraker') and ev("!$('machine').hidden"), 'the Klipper printer to be added')
check('a Klipper printer is added with one tap and opens', ev("cur.printer") == 'moonraker' and printer('moonraker')['name'] == 'klipper-sim', str(printer('moonraker')))
wait_for(lambda: state() == 'Ready', 'its state: ' + state())
check('and shows that it is ready', text_of('#m-body .mhead .st') == 'Ready' and 'Pick a file' in text_of('#m-body .pp-file'), text_of('#m-body .mhead .st'))

ev("$('m-back').click()")
click('#add')
click('#panel .prow2', 'Print server', timeout=30)
wait_for(lambda: 'Waiting for you to press Allow' in text_of('#panel'), 'the request to press Allow: ' + text_of('#panel'))
check('Print server: asks to press Allow instead of asking for a key', 'Press Allow there' in text_of('#panel .sub'), text_of('#panel .sub'))
shot('03-allow')
time.sleep(2)
check('Print server: waits as long as nobody has pressed it', not printer('octoprint'))
control('/set', {'kind': 'octoprint', 'allow': True})
wait_for(lambda: printer('octoprint') and ev("!$('machine').hidden && cur.printer === 'octoprint'"), 'the print server to be added after Allow')
check('Print server: is added by itself once Allow is pressed, with the key it handed over', printer('octoprint')['key'] is True)
check('Print server: the printer gets the name it has there, not a brand name', printer('octoprint')['name'] == 'Bench printer', printer('octoprint')['name'])
check('Print server: its screen says what it is, without anyone else\'s name', 'Print server' in text_of('#m-body .mhead .s'), text_of('#m-body .mhead .s'))

ev("$('m-back').click()")
click('#add')
click('#panel .prow2', 'Prusa', timeout=30)
wait_for(lambda: 'PrusaLink password' in text_of('#panel h3'), 'the password question')
check('Prusa: asks for the password and says where it is', 'Settings, Network, PrusaLink' in text_of('#panel .sub'), text_of('#panel .sub'))
ev("(() => { const i = document.querySelector('#panel input'); i.value = 'wrong'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: 'did not accept' in toast(), 'a wrong password to be turned down: ' + toast())
check('Prusa: a wrong password is turned down and asked for again', not printer('prusalink') and 'PrusaLink password' in text_of('#panel h3'))
ev("(() => { const i = document.querySelector('#panel input'); i.value = 'sim-key'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: printer('prusalink') and ev("!$('machine').hidden && cur.printer === 'prusalink'"), 'the Prusa printer to be added')
check('Prusa: is added with the right password', printer('prusalink')['key'] is True)

ev("$('m-back').click()")
click('#add')
wait_for(lambda: ev("document.querySelectorAll('#panel .prow2.have').length === 3"), 'the ones already added to be marked')
check('printers that are already there are marked and cannot be added twice', 'already added' in text_of('#panel .prow2.have'))
click('#panel .prow2', 'Elegoo')
wait_for(lambda: printer('sdcp') and ev("!$('machine').hidden && cur.printer === 'sdcp'"), 'the Elegoo printer to be added')
check('an Elegoo printer is added with one tap, with its own number', printer('sdcp')['pid'] == '0001c0ffee000001', str(printer('sdcp')))

ev("$('m-back').click()")
click('#add')
click('#panel .prow2', 'Bambu Lab', timeout=30)
wait_for(lambda: 'Access code' in text_of('#panel h3'), 'the access code question: ' + text_of('#panel') + toast())
check('Bambu Lab: asks for the access code and says where it is', 'on the printer’s screen' in text_of('#panel .sub') and 'LAN Only Mode' in text_of('#panel .sub'), text_of('#panel .sub'))
shot('03b-access-code')
ev("(() => { const i = document.querySelector('#panel input'); i.value = 'wrong'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: 'did not accept the access code' in toast(), 'a wrong access code to be turned down: ' + toast())
check('Bambu Lab: a wrong access code is turned down and asked for again', not printer('bambu') and 'Access code' in text_of('#panel h3'))
ev("(() => { const i = document.querySelector('#panel input'); i.value = ' sim-key '; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: printer('bambu') and ev("!$('machine').hidden && cur.printer === 'bambu'"), 'the Bambu Lab printer to be added: ' + toast())
check('Bambu Lab: is added with the right access code, under its name and serial number', printer('bambu')['key'] is True and printer('bambu')['pid'] == '01P00A0SIM00001' and printer('bambu')['name'] == 'Sim P1S', str(printer('bambu')))
wait_for(lambda: state() == 'Ready', 'its state: ' + state())
check('Bambu Lab: and shows that it is ready', 'Bambu Lab' in text_of('#m-body .mhead .s'), text_of('#m-body .mhead .s'))

ev("$('m-back').click()")
click('#add')
click('#panel .prow2', 'Creality', timeout=30)
wait_for(lambda: printer('creality') and ev("!$('machine').hidden && cur.printer === 'creality'"), 'the Creality printer to be added: ' + toast())
check('a Creality printer is added with one tap, under its own name', printer('creality')['name'] == 'K1C-SIM1' and printer('creality')['key'] is False, str(printer('creality')))
wait_for(lambda: state() == 'Ready', 'its state: ' + state())

ev("$('m-back').click()")
wait_for(lambda: ev("document.querySelectorAll('#cards .card').length === 6"), 'six cards')
wait_for(lambda: text_of('#sum') == '6 of 6 online', 'the six printers to be counted as online: ' + text_of('#sum'), 30)
check('the list shows the six printers and counts them', text_of('#tabs button.on .n') == '6' and text_of('#sum') == '6 of 6 online', text_of('#sum'))
# The name of the print server's maker may only be used free of charge by products that are free; Fleet is sold.
NAME = 'Octo' + 'Print'
check('that maker\'s name is nowhere on the page', NAME not in ev("document.body.textContent"), '')
wait_for(lambda: all(printer(k)['via'] for k in ('moonraker', 'octoprint', 'prusalink', 'sdcp', 'bambu', 'creality')), 'the way through the computer at home to be found', 30)
check('a computer at home that also reaches the printers is found by itself', True)
shot('04-list')

# ---- 4. the printer's storage, sending a file and printing it ----
open_printer('moonraker')
click('#m-body .tabs2 button', 'Files')
wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length >= 3"), 'the files on the printer')
rows = ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)")
check('the printer\'s storage is listed, folders first', rows == ['parts', 'vase.gcode', 'cube.gcode'], str(rows))
check('with the free space', 'free' in text_of('#m-body .crumb'), text_of('#m-body .crumb'))
click('#m-body .flist .fr', 'parts')
wait_for(lambda: ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent).join()") == 'Up,bracket.gcode', 'the folder to open')
check('folders open and lead back up', True)
click('#m-body .flist .fr', 'Up')
wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length") == 3, 'the top folder again')
shot('05-files')

pick_file('small.gcode')
wait_for(lambda: 'Send and print now' in text_of('#panel'), 'the question what to do with the picked file: ' + text_of('#panel'))
check('a picked file can be sent, or sent and printed', 'Just send it' in text_of('#panel') and 'small.gcode' in text_of('#panel h3'), text_of('#panel'))
click('#panel button', 'Send and print now')
wait_for(lambda: 'is starting small.gcode' in toast(), 'the file to arrive: ' + toast() + ' / ' + text_of('#m-body .pup-t'), 40)
wait_for(lambda: state() == 'Printing', 'the print to start: ' + state())
log = control('/log')['moonraker']
check('the file went to the printer and the print was started there', [l.split()[0] for l in log] == ['upload', 'start'] and 'small.gcode' in log[0], str(log))
check('the page moves to the print', ev("!document.querySelector('#m-body .psec').hidden") and 'small.gcode' in text_of('#m-body .pp-file'), text_of('#m-body .pp-file'))

# ---- 5. watching the print ----
control('/set', {'kind': 'moonraker', 'progress': 0.5})
wait_for(lambda: text_of('#m-body .pp-pct') in ('50%', '51%'), 'the progress to show: ' + text_of('#m-body .pp-pct'))
bar = ev("document.querySelector('#m-body .pp-top + .bar-s i').style.width")
check('the progress bar follows the print', bar in ('50%', '51%'), bar)
meta = text_of('#m-body .pp-meta')
wait_for(lambda: 'Layer' in text_of('#m-body .pp-meta'), 'the layer count: ' + text_of('#m-body .pp-meta'), 30)
meta = text_of('#m-body .pp-meta')
check('layer, time so far and time left are shown', 'of 15' in meta and 'so far' in meta and 'left' in meta, meta)
temps = ev("[...document.querySelectorAll('#m-body .pp-temps .stat')].map((s) => s.textContent)")
check('temperatures are shown with their targets', len(temps) == 3 and temps[0] == '215°Nozzle→ 215°' and temps[1] == '60°Bed→ 60°', str(temps))
wait_for(lambda: model_shown() and layer_in('#m-body .pv-cap') == layer_in('#m-body .pp-meta') > 1, 'the picture of the model at the layer being printed', 30)
cap = text_of('#m-body .pv-cap')
check('the model is drawn up to the layer being printed', 'of 15' in cap and 'mm' in cap, cap + ' / ' + text_of('#m-body .pp-meta'))
a, la = model_shown(), layer_in('#m-body .pv-cap')
control('/set', {'kind': 'moonraker', 'progress': 0.8})
wait_for(lambda: layer_in('#m-body .pv-cap') == layer_in('#m-body .pp-meta') > la + 2 and model_shown() != a, 'the picture to follow the print', 30)
check('and grows as the print goes on', True, text_of('#m-body .pv-cap'))
check('the model is shown in 3D first', view_shown() == '3d', view_shown())
click('#m-body .pv-foot .seg button', 'Layer')
wait_for(lambda: view_shown() == 'top', 'the view from above', 2)
check('the layer being printed can be looked at from above, at once', ev("document.querySelector('#m-body .pv-foot .seg button.on').textContent") == 'Layer')
click('#m-body .pv-foot .seg button', '3D')
wait_for(lambda: view_shown() == '3d', 'the 3D view again', 2)
check('and switching back shows the 3D view again at once', True)
wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv.cam img'); return i && !i.hidden && i.naturalWidth; })()") == 320, 'the camera picture: ' + text_of('#m-body .pv.cam .pv-msg'), 30)
first = ev("document.querySelector('#m-body .pv.cam img').src.length + document.querySelector('#m-body .pv.cam img').src.slice(-40)")
wait_for(lambda: ev("document.querySelector('#m-body .pv.cam img').src.length + document.querySelector('#m-body .pv.cam img').src.slice(-40)") != first, 'the camera picture to change')
check('the printer\'s camera is shown and keeps moving', True)
shot('06-printing')
ev("document.querySelector('#m-body').scrollTop = 600; 1")
shot('07-printing-lower')
ev("document.querySelector('#m-body').scrollTop = 0; 1")

# ---- 6. pausing, going on, cancelling ----
click('#m-body .pp-btns button', 'Pause')
wait_for(lambda: state() == 'Paused', 'the pause: ' + state())
check('Pause pauses, and offers to go on', 'Resume' in text_of('#m-body .pp-btns'))
click('#m-body .pp-btns button', 'Resume')
wait_for(lambda: state() == 'Printing', 'the print to go on: ' + state())
click('#m-body .pp-btns button', 'Cancel print')
wait_for(lambda: 'Cancel this print?' in text_of('#panel h3'), 'the question before cancelling')
check('cancelling asks first', control('/state')['moonraker']['state'] == 'printing')
click('#panel button', 'Cancel the print')
wait_for(lambda: state() == 'Cancelled', 'the print to stop: ' + state())
check('and then stops the print', control('/log')['moonraker'][-3:] == ['pause', 'resume', 'cancel'], str(control('/log')['moonraker']))

# ---- 7. a file's menu: look at the model, print, delete ----
click('#m-body .tabs2 button', 'Files')
click('#m-body .flist .fr', 'vase.gcode')
wait_for(lambda: 'Look at the model' in text_of('#panel'), 'the file\'s menu')
click('#panel button', 'Look at the model')
wait_for(lambda: '220 layers' in text_of('#m-body .pv-cap'), 'the preview: ' + text_of('#m-body .pv-cap') + text_of('#m-body .pv-msg'), 40)
check('a file can be looked at before printing it', text_of('#m-body .mc h3 span') != '' and 'vase.gcode' in text_of('#m-body .pv-cap'), text_of('#m-body .pv-cap'))
shot('08-preview')
check('the picture of a file comes with its own Print button', text_of('#m-body .pv-print') == 'Print this file' and cam() == '45 30 1', text_of('#m-body .pv-print') + ' ' + cam())
# from all sides: the picture opens large, and there it can be turned, brought closer and moved
click('#m-body .pv-big', '', 'the button that opens the model large')
wait_for(lambda: ev("!!document.querySelector('body > .mc.large') && !document.querySelector('#m-body .pv:not(.cam)')"), 'the large view of the model')
check('the model opens large, and says how it is moved', 'turns it' in text_of('.mc.large .pv-hint') and text_of('.mc.large .pv-close') == 'Close' and ev("document.querySelector('.mc.large').getBoundingClientRect().height") >= 850, text_of('.mc.large .pv-hint'))
fingers([('down', 7, 0, 0)] + [('move', 7, 15 * i, 5 * i) for i in range(1, 9)] + [('up', 7, 120, 40)])
wait_for(lambda: cam() == '99 44 1', 'the model seen from where the finger turned it: ' + cam(), 20)
check('one finger turns and tilts it', ev("document.querySelector('.mc.large .pv img').naturalWidth") > 300 and not ev("document.querySelector('.mc.large .pv-reset').hidden"), cam())
fingers([('down', 1, -40, 0), ('down', 2, 40, 0), ('move', 1, -80, 0), ('move', 2, 80, 0), ('up', 1, -80, 0), ('up', 2, 80, 0)])
wait_for(lambda: cam() == '99 44 2', 'the model brought closer: ' + cam(), 20)
check('two fingers bring it closer', True, cam())
shot('08b-model-large')
click('.mc.large .pv-reset')
wait_for(lambda: cam() == '45 30 1', 'the usual view again: ' + cam(), 20)
check('"Reset the view" puts it back', ev("document.querySelector('.mc.large .pv-reset').hidden"))
ev("goBack()")
check('Back closes the large view and leaves the printer\'s screen as it was', ev("!document.querySelector('.mc.large') && !!document.querySelector('#m-body .pv:not(.cam)') && screenNow === 'machine' && pvClose === null"))
# printing from the picture
click('#m-body .pv-big', '', 'the button that opens the model large')
click('.mc.large .pv-print', 'Print this file')
wait_for(lambda: 'Print vase.gcode?' in text_of('#panel h3'), 'the question before printing: ' + text_of('#panel'))
check('printing from the picture asks first, on top of the large view', ev("!!document.querySelector('.mc.large')") and control('/state')['moonraker']['state'] != 'printing')
click('#panel button', 'Start printing')
wait_for(lambda: state() == 'Printing' and control('/log')['moonraker'][-1] == 'start vase.gcode', 'the print started from the picture: ' + state() + ' ' + str(control('/log')['moonraker'][-2:]), 30)
check('and then prints that file, closes the large view and shows the print', ev("!document.querySelector('.mc.large')") and text_of('#m-body .pp-file') == 'vase.gcode', text_of('#m-body .pp-file'))
check('while it prints, the Print button of a picture is not there to be pressed', ev("document.querySelector('#m-body .pv-print').hidden"))
click('#m-body .pp-btns button', 'Cancel print')
click('#panel button', 'Cancel the print')
wait_for(lambda: state() == 'Cancelled', 'the print to stop: ' + state())
click('#m-body .tabs2 button', 'Files')
BIG = big_gcode(os.path.join(SAMPLES, 'big.gcode'))
pick_file('big.gcode')
click('#panel button', 'Just send it')
seen = set()
wait_for(lambda: seen.add(text_of('#m-body .pup-t').split(' · ')[0]) or 'Sent big.gcode' in toast(), 'the big file to arrive: ' + toast(), 90)
check('a file of %.1f MB arrives whole, with its progress shown on the way' % (BIG / 1e6), control('/log')['moonraker'][-1] == 'upload big.gcode %d' % BIG and 'Reading big.gcode' in seen, control('/log')['moonraker'][-1] + ' ' + str(sorted(seen)))
wait_for(lambda: ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)[1]") == 'big.gcode', 'the new file in the list')
check('and shows up in the list, newest first', True)
# several files at once
for name in ('part-a.gcode', 'part-b.gcode', 'part-c.gcode'):
    open(os.path.join(SAMPLES, name), 'wb').write(open(os.path.join(SAMPLES, 'small.gcode'), 'rb').read() + b'; ' + name.encode() + b'\n')
open(os.path.join(SAMPLES, 'nothing.gcode'), 'wb').close()
ev("$('toast').hidden = true")
pick_files(['part-a.gcode', 'nothing.gcode', 'part-b.gcode', 'part-c.gcode'])
wait_for(lambda: 'Send 3 files' in text_of('#panel h3'), 'the question before several files are sent: ' + text_of('#panel') + toast())
check('several files can be picked at once; an empty one is left out and said so', 'part-a.gcode, part-b.gcode, part-c.gcode' in text_of('#panel .sub') and '1 empty, left out' in text_of('#panel .sub'), text_of('#panel .sub'))
click('#panel button', 'Send them')
seen = set()
wait_for(lambda: seen.add(text_of('#m-body .pup-t')[:8]) or 'Sent 3 files' in toast(), 'the three files to arrive: ' + toast(), 60)
sent = control('/log')['moonraker'][-3:]
check('they go to the printer one after the other, each counted on the way', [l.split()[:2] for l in sent] == [['upload', 'part-a.gcode'], ['upload', 'part-b.gcode'], ['upload', 'part-c.gcode']] and {'1 of 3 ·', '2 of 3 ·', '3 of 3 ·'} <= seen, str(sent) + ' ' + str(sorted(seen)))
wait_for(lambda: all(n in (ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)") or []) for n in ('part-a.gcode', 'part-b.gcode', 'part-c.gcode')), 'the three files in the list')
check('and all of them are in the list afterwards, with nothing started', control('/state')['moonraker']['state'] != 'printing')
click('#m-body .flist .fr', 'small.gcode')
click('#panel button', 'Delete')
wait_for(lambda: 'Delete small.gcode?' in text_of('#panel h3'), 'the question before deleting')
click('#panel button', 'Delete from the printer')
wait_for(lambda: 'small.gcode' not in control('/state')['moonraker']['files'], 'the file to go')
wait_for(lambda: sorted(ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)")) == ['big.gcode', 'cube.gcode', 'part-a.gcode', 'part-b.gcode', 'part-c.gcode', 'parts', 'vase.gcode'], 'the list to follow')
check('a file is deleted after asking, and the list follows', True)
click('#m-body .flist .fr', 'cube.gcode')
click('#panel button', 'Print')
wait_for(lambda: 'Print cube.gcode?' in text_of('#panel h3'), 'the question before printing')
click('#panel button', 'Start printing')
wait_for(lambda: state() == 'Printing' and 'cube.gcode' in text_of('#m-body .pp-file'), 'the stored file to print: ' + state())
check('a file already on the printer is printed after asking', True)

# ---- 8. the list while printing ----
control('/set', {'kind': 'moonraker', 'progress': 0.25})
ev("$('m-back').click()")
wait_for(lambda: (ev("(() => { const c = document.querySelector('#cards .card[data-id=%s]'); const b = c && c.querySelector('.bar-s i'); return b ? b.style.width : ''; })()" % js(printer('moonraker')['id'])) or '') in ('25%', '26%'), 'the card to follow the print')
card = ev("(() => { const c = document.querySelector('#cards .card[data-id=%s]'); return c.querySelector('.s').textContent + '|' + c.querySelector('.bar-s i').style.width + '|' + c.querySelector('.st').textContent; })()" % js(printer('moonraker')['id']))
check('the list shows the print: percent, time left, file, a bar', card.startswith(('25%', '26%')) and 'left' in card and 'cube.gcode' in card and card.endswith('Printing'), card)
shot('09-list-printing')

# ---- 9. the other kinds, the same way ----
for kind, label in (('octoprint', 'Print server'), ('prusalink', 'Prusa'), ('bambu', 'Bambu Lab'), ('creality', 'Creality'), ('sdcp', 'Elegoo')):
    open_printer(kind)
    click('#m-body .tabs2 button', 'Files')
    wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length >= 3"), label + ': its files')
    pick_file('small.gcode.3mf' if kind == 'bambu' else 'small.gcode')
    click('#panel button', 'Send and print now')
    wait_for(lambda: state() in ('Printing', 'Heating up'), label + ': the print to start: ' + state() + ' / ' + toast(), 40)
    control('/set', {'kind': kind, 'progress': 0.6})
    wait_for(lambda: text_of('#m-body .pp-pct') in ('60%', '61%'), label + ': the progress: ' + text_of('#m-body .pp-pct'))
    wait_for(lambda: model_shown() and layer_in('#m-body .pv-cap') >= 8, label + ': the model picture at the layer being printed', 30)
    cap = text_of('#m-body .pv-cap')
    log = control('/log')[kind]
    check(label + ': a file is sent, printed, followed and drawn', [l.split()[0] for l in log][-2:] == ['upload', 'start'] and 'of 15' in cap, cap + ' ' + str(log))
    if kind != 'prusalink':
        wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv.cam img'); return i && !i.hidden && i.naturalWidth; })()") == 320, label + ': the camera: ' + text_of('#m-body .pv.cam .pv-msg'), 30)
        check(label + ': the camera is shown', True)
    else:
        wait_for(lambda: 'no camera' in text_of('#m-body .pv.cam .pv-msg'), label + ': the note that there is no camera: ' + text_of('#m-body .pv.cam .pv-msg'), 30)
        check(label + ': without a camera it says so', True, text_of('#m-body .pv.cam .pv-msg')[:60])
    click('#m-body .pp-btns button', 'Cancel print')
    click('#panel button', 'Cancel the print')
    wait_for(lambda: state() in ('Cancelled', 'Stopped', 'Ready'), label + ': the print to stop: ' + state())
    check(label + ': the print is cancelled', control('/state')[kind]['state'] == 'cancelled', control('/state')[kind]['state'])
shot('10-elegoo')

# ---- 9b. Bambu Lab: a stored file, and a printer that only lets other apps watch ----
open_printer('bambu')
click('#m-body .tabs2 button', 'Files')
wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length >= 3"), 'Bambu Lab: its files')
pick_file('small.gcode')
click('#panel button', 'Send and print now')
wait_for(lambda: 'sliced 3MF' in toast(), 'Bambu Lab: the word that it prints sliced 3MF files: ' + toast())
check('Bambu Lab: a bare G-code file is not sent to print, and the page says what to send instead', 'small.gcode' not in control('/state')['bambu']['files'], toast()[:90])
click('#m-body .flist .fr', 'cube.gcode.3mf')
wait_for(lambda: 'Look at the model' in text_of('#panel'), 'Bambu Lab: what can be done with a stored file: ' + text_of('#panel'))
click('#panel button', 'Look at the model')
wait_for(lambda: 'cube.gcode.3mf' in text_of('#m-body .pv-cap') and 'layers' in text_of('#m-body .pv-cap'), 'Bambu Lab: the model of a stored file: ' + text_of('#m-body .pv-cap') + text_of('#m-body .pv-msg'), 40)
wait_for(model_shown, 'Bambu Lab: the picture of it', 20)
check('Bambu Lab: the model inside a stored sliced file is drawn', '60 layers' in text_of('#m-body .pv-cap'), text_of('#m-body .pv-cap'))
shot('10c-bambu-model')
click('#m-body .mc h3 button', 'Back to the print')
click('#m-body .tabs2 button', 'Files')
click('#m-body .flist .fr', 'cube.gcode.3mf')
click('#panel button', 'Print')
wait_for(lambda: 'Print cube.gcode.3mf?' in text_of('#panel h3'), 'the question before printing')
check('Bambu Lab: before a print starts, the page says which filament it will take', 'first slot' in text_of('#panel .sub'), text_of('#panel .sub'))
click('#panel button', 'Start printing')
wait_for(lambda: state() == 'Printing' and 'cube.gcode.3mf' in text_of('#m-body .pp-file'), 'Bambu Lab: the stored file to print: ' + state() + ' / ' + toast())
wait_for(lambda: 'Pause' in text_of('#m-body .pp-btns'), 'Bambu Lab: the buttons')
control('/set', {'kind': 'bambu', 'watch': True})
wait_for(lambda: 'Developer Mode' in text_of('#m-body .pp-msg'), 'Bambu Lab: the note that the printer only lets Fleet watch: ' + text_of('#m-body .pp-msg'), 30)
check('Bambu Lab: a printer that only lets other apps watch says so, and how to change it', state() == 'Printing' and 'LAN Only Mode' in text_of('#m-body .pp-msg'), text_of('#m-body .pp-msg'))
check('Bambu Lab: and offers no buttons that it would refuse', text_of('#m-body .pp-btns').strip() == '', text_of('#m-body .pp-btns'))
shot('10d-bambu-watch-only')
control('/set', {'kind': 'bambu', 'watch': False})
wait_for(lambda: 'Cancel print' in text_of('#m-body .pp-btns') and text_of('#m-body .pp-msg') == '', 'Bambu Lab: the buttons to come back: ' + text_of('#m-body .pp-btns'), 30)
click('#m-body .pp-btns button', 'Cancel print')
click('#panel button', 'Cancel the print')
wait_for(lambda: state() == 'Stopped', 'Bambu Lab: the print to stop: ' + state())
check('Bambu Lab: once the printer allows it again, the print is cancelled', control('/state')['bambu']['state'] == 'cancelled', control('/state')['bambu']['state'])

# ---- 9c. Creality: the printer asks every few seconds whether anyone is there, and hangs up on silence ----
open_printer('creality')
wait_for(lambda: state() == 'Stopped', 'Creality: its state: ' + state())
time.sleep(13)
check('Creality: Fleet answers the printer\'s "is anyone there", so the printer never hangs up on it', 'unanswered' not in control('/log')['creality'] and state() == 'Stopped', str(control('/log')['creality'][-4:]))
click('#m-body .tabs2 button', 'Files')
wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length >= 3"), 'Creality: its files')
rows = ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)")
check('Creality: its files are listed in one go, the newest first', rows == ['small.gcode', 'vase.gcode', 'cube.gcode', 'parts/bracket.gcode'], str(rows))

# ---- 10. a printer this device cannot reach itself: found and used through a computer that can ----
ev("$('m-back').click()")
pc = ev("devices.find((x) => x.name === 'Workshop PC').id")
click('#add')
wait_for(lambda: ev("document.querySelectorAll('#panel .prow2.have').length === 6"), 'what is found from here', 30)
check('a printer on another network is not found from here', 'cabin-printer' not in text_of('#panel'))
click('#panel button', 'Look from one of my computers')
click('#panel button', 'Workshop PC')
wait_for(lambda: ev("document.querySelectorAll('#panel .prow2').length >= 7"), 'what the computer found', 30)
check('but a computer on that network finds it', 'cabin-printer' in text_of('#panel') and ev("document.querySelectorAll('#panel .prow2.have').length") == 6, text_of('#panel')[:160])
click('#panel .prow2', 'cabin-printer')
wait_for(lambda: far() and ev("!$('machine').hidden && cur.host === '127.0.0.5'") and 'through Workshop PC' in text_of('#m-body .mhead .s'), 'the far printer to be added')
wait_for(lambda: state() == 'Ready', 'its state: ' + state())
check('it is added to go through that computer, and the page says so', far()['via'] == pc, str(far()))
click('#m-body .tabs2 button', 'Files')
wait_for(lambda: ev("document.querySelectorAll('#m-body .flist .fr').length >= 3"), 'its files')
rows = ev("[...document.querySelectorAll('#m-body .flist .fr .fn')].map((x) => x.textContent)")
check('its storage is listed through the computer', rows == ['parts', 'vase.gcode', 'cube.gcode'], str(rows))
pick_file('big.gcode')
click('#panel button', 'Send and print now')
wait_for(lambda: 'is starting big.gcode' in toast(), 'the file to arrive through the computer', 90)
wait_for(lambda: state() == 'Printing', 'the print to start: ' + state())
check('a file of %.1f MB is sent through the computer, whole, and printed' % (BIG / 1e6), control2('/log')['moonraker'] == ['upload big.gcode %d' % BIG, 'start big.gcode'], str(control2('/log')['moonraker']))
control2('/set', {'kind': 'moonraker', 'progress': 0.5})
wait_for(lambda: text_of('#m-body .pp-pct') in ('50%', '51%'), 'the progress through the computer: ' + text_of('#m-body .pp-pct'))
wait_for(lambda: model_shown() and layer_in('#m-body .pv-cap') == layer_in('#m-body .pp-meta') > 1, 'the model picture through the computer', 40)
check('progress, layers and the model picture come through the computer', 'of 300' in text_of('#m-body .pv-cap'), text_of('#m-body .pv-cap'))
wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv.cam img'); return i && !i.hidden && i.naturalWidth; })()") == 320, 'the printer camera through the computer', 30)
check('and so does the printer\'s camera', 'through Workshop PC' in text_of('#m-body .mhead .s'), text_of('#m-body .mhead .s'))
shot('10b-through-a-computer')
ev("(async () => { const d = devices.find((x) => x.id === cur.id); await invoke('save_device', { device: { ...d, cam: 'test', camVia: d.via } }); await load(); openPrinter(devices.find((x) => x.id === d.id)); return 1; })()")
wait_for(lambda: ev("(() => { const i = document.querySelector('#m-body .pv.cam img'); return i && !i.hidden && i.naturalWidth; })()") == 640, 'the camera plugged into the computer: ' + text_of('#m-body .pv.cam .pv-msg'), 40)
check('a camera on that computer is shown instead of the printer\'s', True)
click('#m-body .mc h3 button', 'Turn off')
wait_for(lambda: 'camera is off' in text_of('#m-body .pv.cam .pv-msg'), 'the camera to turn off')
check('the camera can be turned off', True)
click('#m-body .mc h3 button', 'Turn on')
click('#m-body .pp-btns button', 'Pause')
wait_for(lambda: state() == 'Paused', 'the pause through the computer: ' + state())
click('#m-body .pp-btns button', 'Resume')
wait_for(lambda: state() == 'Printing', 'the print to go on: ' + state())
click('#m-body .pp-btns button', 'Cancel print')
click('#panel button', 'Cancel the print')
wait_for(lambda: state() == 'Cancelled', 'the print to stop: ' + state())
check('pausing, going on and cancelling work through the computer', control2('/log')['moonraker'][-3:] == ['pause', 'resume', 'cancel'], str(control2('/log')['moonraker']))

# ---- 11. settings, a key that stopped working, removing ----
open_printer('moonraker')
ev("$('m-edit').click()")
wait_for(lambda: ev("document.querySelectorAll('#panel .pf').length >= 5"), 'the printer\'s settings')
opts = ev("[...document.querySelectorAll('#panel .pf select')].map((s) => [...s.options].map((o) => o.textContent))")
check('settings offer the camera source and the computer to go through', any('own camera' in o for o in opts[0]) and opts[1] == ['Nothing', 'Workshop PC'], str(opts))
shot('11-settings')
ev("(() => { const i = document.querySelector('#panel .pf input'); i.value = 'Printer in the shed'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: text_of('#m-title') == 'Printer in the shed', 'the new name')
check('a printer can be renamed', printer('moonraker')['name'] == 'Printer in the shed')

control('/set', {'kind': 'octoprint', 'key': 'changed'})
open_printer('octoprint')
wait_for(lambda: state() == 'Key needed', 'the key problem to show: ' + state())
check('a key that stopped working is said so, with a way to get a new one', 'Ask the print server for a key' in text_of('#m-body .pp-btns') and 'did not accept the key' in text_of('#m-body .pp-msg') and NAME not in text_of('#m-body'), text_of('#m-body .pp-msg'))
control('/set', {'kind': 'octoprint', 'allow': True})
click('#m-body .pp-btns button', 'Ask the print server for a key')
wait_for(lambda: state() not in ('Key needed', '', 'Offline') and text_of('#m-body .mhead .st') not in ('…', 'Key needed'), 'the new key to work: ' + state(), 30)
check('and one tap gets a new key', True, state())

control('/set', {'kind': 'prusalink', 'state': 'attention'})
open_printer('prusalink')
wait_for(lambda: state() == 'Needs attention', 'the printer asking for attention: ' + state())
check('a printer that needs someone at it says so', 'Look at its screen' in text_of('#m-body .pp-msg'), text_of('#m-body .pp-msg'))

ev("$('m-edit').click()")
click('#panel button', 'Remove this printer')
click('#panel button', 'Remove')
wait_for(lambda: not printer('prusalink') and ev("!$('list').hidden"), 'the printer to go')
check('a printer can be removed', text_of('#tabs button.on .n') == '6', text_of('#tabs button.on .n'))

# ---- 12. things going wrong ----
control('/set', {'kind': 'moonraker', 'klippy': 'shutdown'})
open_printer('moonraker')
wait_for(lambda: 'Klipper' in state(), 'the stopped firmware to show: ' + state())
check('a Klipper printer whose firmware has stopped says so', text_of('#m-body .pp-msg') != '' and text_of('#m-body .mhead .st') != 'Ready', state() + ' / ' + text_of('#m-body .pp-msg')[:80])
control('/set', {'kind': 'moonraker', 'klippy': 'ready'})
wait_for(lambda: state() in ('Printing', 'Ready', 'Cancelled'), 'it to come back: ' + state())

ev("(async () => { const d = devices.find((x) => x.printer === 'sdcp'); await invoke('save_device', { device: { ...d, host: '127.0.0.9' } }); await load(); return 1; })()")
open_printer('sdcp')
wait_for(lambda: state() == 'Offline' and 'Try again' in text_of('#m-body .pp-btns'), 'the printer to show as offline: ' + state())
msg = text_of('#m-body .pp-msg')
check('a printer that is switched off says so, and that the computer at home cannot reach it either', 'Cannot reach the printer' in msg and 'Workshop PC cannot reach it either' in msg, msg)
wait_for(lambda: 'Cannot reach' in ev("document.querySelector('#m-body .flist').textContent"), 'its storage to say so too')
ev("$('m-back').click()")
wait_for(lambda: ev("(() => { const c = document.querySelector('#cards .card[data-id=%s] .st'); return c ? c.textContent : ''; })()" % js(printer('sdcp')['id'])) == 'Offline', 'the card to say Offline')
check('and the list shows it as offline', True)
shot('13-offline')
ev("(async () => { const d = devices.find((x) => x.printer === 'sdcp'); await invoke('save_device', { device: { ...d, host: '127.0.0.4' } }); await load(); return 1; })()")
open_printer('sdcp')
wait_for(lambda: state() in ('Ready', 'Stopped'), 'it to come back: ' + state())
check('it comes back by itself once it answers again', True, state())

# ---- 13. adding a printer by typing its address ----
control('/set', {'kind': 'prusalink', 'state': 'standby'})
ev("$('m-back').click()")
click('#add')
click('#panel .prow2', 'Prusa', timeout=30)
wait_for(lambda: 'PrusaLink password' in text_of('#panel h3'), 'the password question')
click('#panel button.cancel')
time.sleep(1.5)
check('cancelling the key question adds nothing', not printer('prusalink') and ev("!$('list').hidden && $('sheet').hidden"))
click('#add')
click('#panel button', 'Enter the address by hand', timeout=30)
wait_for(lambda: 'Printer address' in text_of('#panel h3'), 'the address question')
ev("(() => { const i = document.querySelector('#panel input'); i.value = '127.0.0.9'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: 'No printer answered at 127.0.0.9' in toast(), 'the wrong address to be turned down: ' + toast())
check('an address with no printer behind it is turned down with a reason', not printer('prusalink'), toast()[:70])
click('#add')
click('#panel button', 'Enter the address by hand', timeout=30)
wait_for(lambda: 'Printer address' in text_of('#panel h3'), 'the address question')
ev("(() => { const i = document.querySelector('#panel input'); i.value = '127.0.0.3:48080'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: 'PrusaLink password' in text_of('#panel h3'), 'the password question after the address: ' + text_of('#panel') + toast())
ev("(() => { const i = document.querySelector('#panel input'); i.value = 'sim-key'; document.querySelector('#panel button.go').click(); return 1; })()")
wait_for(lambda: printer('prusalink') and ev("!$('machine').hidden && cur.printer === 'prusalink'"), 'the printer to be added by its address')
wait_for(lambda: state() in ('Ready', 'Stopped'), 'its state: ' + state())
check('a printer can be added by typing its address', printer('prusalink')['key'] is True, state())

# ---- 14. a wide window ----
c.send('Emulation.setDeviceMetricsOverride', {'width': 1280, 'height': 860, 'deviceScaleFactor': 1, 'mobile': False}, S)
open_printer('moonraker')
wait_for(model_shown, 'the model picture in the wide window', 30)
shot('12-wide')
check('nothing went wrong in the page along the way', not c.errors, '; '.join(c.errors[:3]))
finish()
