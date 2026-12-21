#!/usr/bin/env python3
"""Runs everything Fleet can do with a printer against the pretend printers in printer-sim.py:
status, storage, sending a file, starting, pausing, cancelling, deleting, the model picture, the
camera, keys and passwords, and what is said when something is wrong.

  test-printers.py <path to the "printer" example program> [scratch folder]

Started by test-printers.sh, which builds the program first.
"""
import json, os, subprocess, sys, tempfile, time, urllib.request

TOOL = sys.argv[1]
TMP = sys.argv[2] if len(sys.argv) > 2 else tempfile.mkdtemp(prefix='fleet-printers-')
HERE = os.path.dirname(os.path.abspath(__file__))
PORTS = {'moonraker': 47125, 'octoprint': 45000, 'prusalink': 48080, 'sdcp': 3030}
CONTROL = 47999
BOARD = '0001c0ffee000001'
fails, count = [], 0


def check(what, ok, detail=''):
    global count
    count += 1
    print('  %s %s%s' % ('ok  ' if ok else 'FAIL', what, '' if ok else '   <- ' + str(detail)[:300]))
    if not ok:
        fails.append(what)


def cfg(kind, **more):
    c = {'printer': kind, 'host': '127.0.0.1', 'printerPort': PORTS[kind]}
    if kind in ('octoprint', 'prusalink'):
        c['printerKey'] = 'sim-key'
    if kind == 'sdcp':
        c['printerId'] = BOARD
    c.update(more)
    return c


def run(c, *args, ok=True):
    """Returns the answer as JSON, or the error text when `ok` is False."""
    env = dict(os.environ, TMPDIR=TMP)
    r = subprocess.run([TOOL, json.dumps(c)] + [a if isinstance(a, str) else json.dumps(a) for a in args], capture_output=True, text=True, timeout=120, env=env)
    if r.returncode != 0:
        if ok:
            raise RuntimeError('%s failed: %s' % (' '.join(str(a) for a in args), r.stderr.strip()))
        return r.stderr.strip()
    if not ok:
        return ''
    return json.loads(r.stdout)


def control(path, body=None):
    req = urllib.request.Request('http://127.0.0.1:%d%s' % (CONTROL, path), data=json.dumps(body).encode() if body is not None else None)
    return json.loads(urllib.request.urlopen(req, timeout=5).read())


class Sim:
    def __init__(self, *extra):
        self.p = subprocess.Popen([sys.executable, os.path.join(HERE, 'printer-sim.py'), '--control', str(CONTROL), '--samples', os.path.join(TMP, 'samples'), '--duration', '600'] + ['--%s=%d' % kv for kv in PORTS.items()] + list(extra), stdout=subprocess.PIPE, text=True)
        assert self.p.stdout.readline().strip() == 'ready', 'the pretend printers did not start'

    def stop(self):
        self.p.terminate()
        self.p.wait()


def names(listing):
    return [i['n'] for i in listing['items']]


def wait_state(c, want, secs=8):
    end = time.time() + secs
    while True:
        st = run(c, 'status')
        if st['state'] == want or time.time() > end:
            return st
        time.sleep(0.2)


def everything(kind, resin=False):
    c = cfg(kind)
    sample = lambda n: os.path.join(TMP, 'samples', n)
    print('\n%s%s' % (kind, ' (resin)' if resin else ''))
    st = run(c, 'status')
    check('says it is idle', st['online'] and st['state'] == 'idle' and st['kind'] == kind, st)
    check('reports temperatures by name', [t['name'] for t in st['temps']][:1] == (['UV light'] if resin else ['Nozzle']), st['temps'])

    # storage
    root = run(c, 'files', {'path': ''})
    if resin:
        check('lists its storage', names(root) == ['tower.ctb', 'rook.goo'], names(root))
    else:
        check('lists its storage, folders first, newest file first', names(root) == ['parts', 'vase.gcode', 'cube.gcode'], names(root))
        check('the top folder has no way up', root['parent'] is None, root)
        sub = run(c, 'files', {'path': root['items'][0]['p']})
        check('opens a folder', names(sub) == ['bracket.gcode'] and sub['parent'] is not None, sub)
        up = run(c, 'files', {'path': sub['parent']})
        check('and goes back up', names(up) == names(root), (sub['parent'], names(up)))
        check('says what can be printed', all(i.get('k') for i in root['items'] if not i['d']), root['items'])

    # sending a file
    up_name = 'small.gcode'
    if resin:
        open(sample('ring.ctb'), 'wb').write(os.urandom(300_000))
        up_name = 'ring.ctb'
    done = run(c, 'send', sample(up_name), '', root['path'])
    after = run(c, 'files', {'path': root['path']})
    check('takes a file', up_name in names(after) and done['phase'] == 'done', (done, names(after)))
    sent = next(i for i in after['items'] if i['n'] == up_name)
    check('the file arrived whole', sent['s'] == os.path.getsize(sample(up_name)), sent)
    check('a second copy replaces the first', names(run(c, 'files', {'path': root['path']})).count(up_name) == 1 and run(c, 'send', sample(up_name), '', root['path'])['phase'] == 'done')

    # printing it
    run(c, 'start', {'path': sent['p']})
    st = wait_state(c, 'printing')
    check('starts a print from storage', st['state'] == 'printing' and st['file'] == up_name, st)
    control('/set', {'kind': kind, 'progress': 0.5})
    st = run(c, 'status')
    check('shows how far it is', 0.49 < st['progress'] < 0.56 and st['elapsed'] >= 295 and 280 <= st['left'] <= 305, {k: st[k] for k in ('progress', 'elapsed', 'left')})
    check('says which file', st['path'] != '' and st['file'] == up_name, st)
    busy = run(c, 'start', {'path': sent['p']}, ok=False)
    check('refuses a second print with a reason', busy != '' and 'error:' in busy, busy)
    gone = run(c, 'delete', {'path': sent['p']}, ok=False)
    check('refuses to delete the file being printed' if kind != 'sdcp' else 'answers a delete during the print', kind == 'sdcp' or gone != '', gone)

    # the picture of the model
    if resin:
        v = run(c, 'picture', os.path.join(TMP, 'x.jpg'), {'file': st['path'], 'progress': 0.5})
        check('says why a resin print has no model picture', v['state'] == 'none' and 'Resin' in v['why'], v)
        check('counts layers instead', st['layers'] > 0 and st['layer'] > 0, st)
    else:
        out = os.path.join(TMP, kind + '.jpg')
        v = run(c, 'picture', out, {'file': st['path'], 'pos': st['filePos'], 'progress': st['progress'], 'w': 480, 'h': 480})
        jpg = open(out, 'rb').read() if os.path.exists(out) else b''
        check('draws the model being printed', v.get('state') == 'ready' and jpg[:2] == b'\xff\xd8' and len(jpg) > 5000, v)
        check('knows the layer from the progress', v.get('layers') == 15 and 6 <= v.get('layer', 0) <= 10, v)
        v2 = run(c, 'picture', out, {'file': st['path'], 'whole': True, 'top': True})
        check('draws one layer from above', v2.get('state') == 'ready' and v2.get('layer') == 15, v2)

    # pausing, going on, stopping
    run(c, 'pause')
    check('pauses', wait_state(c, 'paused')['state'] == 'paused')
    run(c, 'resume')
    check('goes on', wait_state(c, 'printing')['state'] == 'printing')
    run(c, 'cancel')
    st = wait_state(c, 'cancelled' if kind != 'octoprint' else 'idle')
    check('stops', st['state'] in ('cancelled', 'idle'), st)
    again = run(c, 'pause', ok=False)
    check('says so when there is nothing to pause', again != '', again)

    # send and print in one go, then let it finish
    done = run(c, 'send', sample(up_name), 'print', root['path'])
    st = wait_state(c, 'printing')
    check('sends a file and prints it at once', st['state'] == 'printing' and st['file'] == up_name, (done, st))
    control('/set', {'kind': kind, 'progress': 1.0})
    st = wait_state(c, 'finished')
    check('says when the print is finished', st['state'] == 'finished' and st['progress'] == 1.0, st)

    # tidying up
    run(c, 'delete', {'path': sent['p']})
    check('deletes a file', up_name not in names(run(c, 'files', {'path': root['path']})))
    missing = run(c, 'start', {'path': sent['p']}, ok=False)
    check('says so when a file is not there', missing != '', missing)
    if not resin and kind != 'sdcp':
        run(c, 'delete', {'path': root['items'][0]['p'] + '/'})
        check('deletes a folder', 'parts' not in names(run(c, 'files', {'path': root['path']})))

    # the camera
    if resin:
        e = run(c, 'camera', os.path.join(TMP, 'cam.jpg'), ok=False)
        check('says why this camera cannot be shown', 'USB camera' in e, e)
    elif kind == 'prusalink':
        e = run(c, 'camera', os.path.join(TMP, 'cam.jpg'), ok=False)
        check('says there is no camera when there is none', 'no camera' in e, e)
    else:
        out = os.path.join(TMP, kind + '-cam.jpg')
        v = run(c, 'camera', out)
        pic = open(out, 'rb').read() if os.path.exists(out) else b''
        check('shows the camera', v.get('mime') == 'image/jpeg' and pic[:2] == b'\xff\xd8' and pic[-2:] == b'\xff\xd9', v)
        control('/set', {'kind': kind, 'camera': False})
        e = run(dict(c, host='localhost'), 'camera', out, ok=False)
        check('says so when the camera is gone', e != '' and 'amera' in e, e)
        control('/set', {'kind': kind, 'camera': True})

    # what the printer was actually told
    log = control('/log')[kind]
    want = ['upload', 'upload', 'start', 'pause', 'resume', 'cancel', 'upload', 'start', 'delete']
    got = [l.split()[0] for l in log]
    check('the printer was told exactly that, in that order', got[:len(want)] == want, log)

    # when things are wrong
    st = run(dict(c, printerPort=1), 'status')
    check('says "offline" when it cannot be reached', st['online'] is False and st['state'] == 'offline' and 'Cannot reach' in st['msg'], st)
    e = run(dict(c, printerPort=1), 'files', {'path': ''}, ok=False)
    check('and gives a reason for other requests', 'Cannot reach' in e or 'cannot' in e.lower(), e)
    found = run({}, 'probe', {'host': '127.0.0.1:%d' % PORTS[kind]})
    check('is recognised from its address alone', found['printer'] == kind and (kind != 'sdcp' or found['id'] == BOARD), found)


def main():
    sim = Sim()
    try:
        for kind in PORTS:
            everything(kind)

        print('\nkeys and passwords')
        st = run(cfg('octoprint', printerKey='wrong'), 'status')
        check('OctoPrint: a wrong key is reported as such', st.get('needsKey') is True, st)
        st = run(cfg('prusalink', printerKey='wrong'), 'status')
        check('PrusaLink: a wrong password is reported as such', st.get('needsKey') is True, st)
        o = cfg('octoprint', printerKey='')
        t = run(o, 'auth_begin')
        check('OctoPrint: asks for a key by itself', len(t.get('token', '')) > 8, t)
        check('OctoPrint: waits for "Allow"', run(o, 'auth_poll', {'token': t['token']})['state'] == 'waiting')
        control('/set', {'kind': 'octoprint', 'allow': True})
        got = run(o, 'auth_poll', {'token': t['token']})
        check('OctoPrint: gets the key once allowed', got['state'] == 'ok' and got['key'] == 'sim-key', got)
        check('OctoPrint: the key works', run(cfg('octoprint', printerKey=got.get('key', '')), 'status')['online'] is True)
        control('/set', {'kind': 'octoprint', 'deny': True})
        t2 = run(o, 'auth_begin')
        check('OctoPrint: notices "Deny"', run(o, 'auth_poll', {'token': t2['token']})['state'] == 'denied')
        control('/set', {'kind': 'moonraker', 'key': 'klipper-key'})
        st = run(cfg('moonraker'), 'status')
        check('Klipper: says when it wants a key', st.get('needsKey') is True and 'API key' in st['msg'], st)
        check('Klipper: works with the key', run(cfg('moonraker', printerKey='klipper-key'), 'status')['state'] in ('idle', 'finished'))
        control('/set', {'kind': 'moonraker', 'key': ''})
        control('/set', {'kind': 'moonraker', 'klippy': 'shutdown'})
        st = run(cfg('moonraker'), 'status')
        check('Klipper: says when Klipper itself has stopped', st['state'] == 'error' and 'Klipper' in st['msg'], st)
        control('/set', {'kind': 'moonraker', 'klippy': 'ready'})
        control('/set', {'kind': 'octoprint', 'connected': False})
        st = run(cfg('octoprint'), 'status')
        check('OctoPrint: says when the printer is not connected to it', st['state'] == 'offline' and st['online'] is True and 'not connected' in st['msg'], st)
        control('/set', {'kind': 'octoprint', 'connected': True})
        control('/set', {'kind': 'prusalink', 'state': 'attention'})
        st = run(cfg('prusalink'), 'status')
        check('PrusaLink: says when the printer wants attention', st['state'] == 'error' and st['stateText'] == 'Needs attention', st)
        st = run(cfg('sdcp', printerId=''), 'status')
        check('Elegoo: finds out which printer it is when that was not saved', st['online'] is True and st['model'] == 'Centauri Carbon', st)
        st = run(cfg('sdcp', printerId='ffff000000000000'), 'status', ok=False)
        check('Elegoo: a printer that is not the saved one is not mistaken for it', st != '', st)
        e = run({'printer': 'moonraker', 'host': '127.0.0.1/../x'}, 'status', ok=False)
        check('an address with tricks in it is refused', 'not a valid' in e, e)
        e = run({'printer': 'bambu', 'host': '127.0.0.1'}, 'status', ok=False)
        check('an unknown kind of printer is refused', 'does not know' in e, e)
    finally:
        sim.stop()

    # PrusaLink that takes its password only the older way, and a camera on it
    sim = Sim('--digest-only', '--prusa-raw')
    try:
        print('\nprusalink, password by Digest only, files handed out the way a Raspberry Pi does')
        c = cfg('prusalink')
        check('signs in', run(c, 'status')['state'] == 'idle')
        done = run(c, 'send', os.path.join(TMP, 'samples', 'cube.gcode'), 'print', '')
        st = wait_state(c, 'printing')
        check('sends a file and prints it', done['phase'] == 'done' and st['file'] == 'cube.gcode', (done, st))
        v = run(c, 'picture', os.path.join(TMP, 'prusa-raw.jpg'), {'file': 'usb/cube.gcode', 'whole': True})
        check('draws a stored file from where this printer hands files out', v.get('state') == 'ready' and v.get('layers', 0) > 1, v)
        check('a wrong password is still reported', run(cfg('prusalink', printerKey='nope'), 'status').get('needsKey') is True)
        check('"name:password" picks the name', run(cfg('prusalink', printerKey='maker:sim-key'), 'status')['online'] is True)
        out = os.path.join(TMP, 'prusa-cam.png')
        control('/set', {'kind': 'prusalink', 'camera': True})
        v = run(c, 'camera', out)
        check('shows the camera of a PrusaLink that has one', v.get('mime') == 'image/png' and open(out, 'rb').read()[:4] == b'\x89PNG', v)
    finally:
        sim.stop()

    # an Elegoo resin printer, and one that wants bare file names
    sim = Sim('--resin', '--bare-names')
    try:
        everything('sdcp', resin=True)
    finally:
        sim.stop()

    print('\n%d checks, %d failed' % (count, len(fails)))
    for f in fails:
        print('  FAILED: ' + f)
    sys.exit(1 if fails else 0)


if __name__ == '__main__':
    main()
