#!/usr/bin/env python3
# End-to-end check of typing and pointer input (run it through test-input.sh, which starts everything):
#   the real Fleet page in headless Chrome -> Fleet Web -> an agent built with the pretend screen.
# The pretend screen writes every key and pointer event it is asked to apply to a file; this reads it back.
# Usage: test-input.py <Fleet Web address> <the pretend screen's log> <an empty folder for the browser>
import json, os, queue, secrets, statistics, subprocess, sys, threading, time

BASE, LOG, PROFILE = sys.argv[1], sys.argv[2], sys.argv[3]


class Chrome:
    def __init__(self):
        cmd_r, cmd_w = os.pipe()
        evt_r, evt_w = os.pipe()
        args = [os.environ.get('CHROME', 'google-chrome-stable'), '--headless=new', '--remote-debugging-pipe', f'--user-data-dir={PROFILE}', '--no-first-run',
                '--no-default-browser-check', '--disable-background-networking', '--disable-component-update', '--disable-sync',
                '--disable-extensions', '--mute-audio', '--window-size=1280,800', 'about:blank']
        self.p = subprocess.Popen(['bash', '-c', 'exec "$@" 3<&%d 4>&%d' % (cmd_r, evt_w), 'chrome'] + args, pass_fds=(cmd_r, evt_w),
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.close(cmd_r)
        os.close(evt_w)
        self.w, self.r = cmd_w, evt_r
        self.next, self.waiting, self.lock, self.errors = 1, {}, threading.Lock(), []
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        buf = b''
        while True:
            chunk = os.read(self.r, 1 << 16)
            if not chunk:
                break
            buf += chunk
            while b'\0' in buf:
                raw, buf = buf.split(b'\0', 1)
                m = json.loads(raw)
                if 'id' in m:
                    q = self.waiting.pop(m['id'], None)
                    if q:
                        q.put(m)
                elif m.get('method') == 'Runtime.exceptionThrown':
                    d = m['params']['exceptionDetails']
                    self.errors.append((d.get('exception', {}).get('description') or d.get('text') or '?')[:300])
                elif m.get('method') == 'Runtime.consoleAPICalled' and m['params']['type'] == 'error':
                    self.errors.append('console: ' + ' '.join(str(a.get('value', a.get('description', ''))) for a in m['params']['args'])[:300])

    def send(self, method, params=None, session=None, wait=True):
        with self.lock:
            i = self.next
            self.next += 1
            q = None
            if wait:
                q = queue.Queue()
                self.waiting[i] = q
            m = {'id': i, 'method': method, 'params': params or {}}
            if session:
                m['sessionId'] = session
            os.write(self.w, json.dumps(m).encode() + b'\0')
        if not wait:
            return None
        r = q.get(timeout=40)
        if 'error' in r:
            raise RuntimeError(f'{method}: {r["error"]}')
        return r['result']


c = Chrome()
S = None
results = []


def ev(expr):
    r = c.send('Runtime.evaluate', {'expression': expr, 'awaitPromise': True, 'returnByValue': True}, S)
    if 'exceptionDetails' in r:
        d = r['exceptionDetails']
        raise RuntimeError((d.get('exception', {}).get('description') or d.get('text') or '?')[:300])
    return r['result'].get('value')


def wait_for(cond, what, timeout=20):
    t0 = time.time()
    last = None
    while time.time() - t0 < timeout:
        try:
            v = cond()
            if v:
                return v
        except Exception as e:
            last = e
        time.sleep(0.05)
    print(f'FAIL: timed out waiting for {what} ({last})')
    finish()


def check(name, ok, detail=''):
    results.append(ok)
    print(('ok    ' if ok else 'FAIL  ') + name + (': ' + detail if detail else ''))


def finish():
    for e in c.errors:
        print('page error:', e)
    try:
        c.send('Browser.close', wait=False)
    except Exception:
        pass
    bad = results.count(False)
    print(f'{len(results) - bad} of {len(results)} checks passed' + ('' if not c.errors else f', {len(c.errors)} page error(s)'))
    sys.exit(1 if bad or c.errors or not results else 0)


# ---- the pretend screen's log ----
MODS = set(range(0xffe1, 0xffef)) | {0xff7e, 0xfe03}


def size():
    return os.path.getsize(LOG) if os.path.exists(LOG) else 0


def clear_log():
    open(LOG, 'w').close()


def read_log():
    out = []
    if os.path.exists(LOG):
        for l in open(LOG).read().splitlines():
            p = l.split()
            if len(p) >= 2:
                out.append((int(p[0]), p[1], p[2:]))
    return out


def settle(quiet=0.6, timeout=30):
    """Waits until the agent has stopped applying things."""
    t0 = time.time()
    last, since = -1, time.time()
    while time.time() - t0 < timeout:
        n = size()
        if n != last:
            last, since = n, time.time()
        elif time.time() - since > quiet:
            break
        time.sleep(0.02)
    return read_log()


def typed(events):
    """The text the key events add up to, and anything wrong with how they arrived."""
    keys = [(int(e[2][0], 16), e[2][1]) for e in events if e[1] == 'key']
    text, wrong, k = [], [], 0
    while k < len(keys):
        sym, how = keys[k]
        if sym in MODS:
            k += 1
            continue
        if how != 'down':
            wrong.append(f'release of {sym:#x} without a press')
            k += 1
            continue
        if k + 1 < len(keys) and keys[k + 1] == (sym, 'up'):
            k += 2
        else:
            wrong.append(f'press of {sym:#x} not followed at once by its release')
            k += 1
        if sym == 0xff08:
            if text:
                text.pop()
        elif sym == 0xff0d:
            text.append('\n')
        elif sym == 0xff09:
            text.append('\t')
        elif sym < 0x7f:
            text.append(chr(sym))
        elif sym >= 0x01000000:
            text.append(chr(sym - 0x01000000))
        else:
            text.append(f'<{sym:#x}>')
    return ''.join(text), wrong


def expect_text(name, want):
    got, wrong = typed(settle())
    check(name, got == want and not wrong, f'{got!r}' + ('' if got == want else f' instead of {want!r}') + (' ; ' + '; '.join(wrong[:3]) if wrong else ''))


# ---- driving the page ----
def key(ch, wait=False):
    vk = ord(ch.upper()) if ch.isalnum() else 32 if ch == ' ' else 0
    c.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': ch, 'text': ch, 'unmodifiedText': ch, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk}, S, False)
    c.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': ch, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk}, S, wait)


def named(name, vk, wait=True):
    c.send('Input.dispatchKeyEvent', {'type': 'rawKeyDown', 'key': name, 'code': name, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk}, S, False)
    c.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': name, 'code': name, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk}, S, wait)


def compose(steps, final):
    """What a phone keyboard does for one word: the word so far again and again, then the finished word."""
    for s in steps:
        c.send('Input.imeSetComposition', {'text': s, 'selectionStart': len(s), 'selectionEnd': len(s)}, S)
    c.send('Input.insertText', {'text': final}, S)


def mouse(kind, x, y, wait=False):
    p = {'type': kind, 'x': x, 'y': y, 'button': 'none' if kind == 'mouseMoved' else 'left', 'buttons': 1 if kind == 'mousePressed' else 0, 'clickCount': 0 if kind == 'mouseMoved' else 1}
    c.send('Input.dispatchMouseEvent', p, S, wait)


def open_page(query):
    c.send('Page.navigate', {'url': BASE + '/' + query}, S)
    wait_for(lambda: ev("typeof devices !== 'undefined' && devices.length"), 'the list of machines')
    ev('openViewer(devices[0])')
    wait_for(lambda: ev('vw.shown'), 'the first picture: ' + str(ev("(document.querySelector('#v-msg') || {}).textContent || ''")))
    ev("window.__n = 0; (() => { const f = vw.ch.onmessage; vw.ch.onmessage = (b) => { window.__n++; f(b); }; })(); $('v-text').focus(); 1")


def rate(seconds=3.0):
    a, t0 = ev('window.__n'), time.time()
    time.sleep(seconds)
    return (ev('window.__n') - a) / (time.time() - t0)


# ---- start ----
tid = c.send('Target.createTarget', {'url': BASE + '/'})['targetId']
S = c.send('Target.attachToTarget', {'targetId': tid, 'flatten': True})['sessionId']
c.send('Runtime.enable', session=S)
c.send('Page.enable', session=S)
c.send('Page.navigate', {'url': BASE + '/'}, S)
wait_for(lambda: ev("location.origin === %s && document.readyState === 'complete'" % json.dumps(BASE)), 'the sign-in page')
pw = secrets.token_urlsafe(18)  # a throw-away password for this throw-away gateway; kept in memory only
st = ev("fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: %s }) }).then((r) => r.status)" % json.dumps(pw))
if st != 200:
    print('FAIL: could not sign in to the test gateway, status', st)
    finish()
c.errors.clear()  # the sign-in page's own probing does not count

open_page('?desktop')
check('the agent holds pictures until the page confirms them', ev('vw.acks') is True)
r = rate()
check('pictures arrive while nothing else happens', r >= 12, f'{r:.1f} a second')

# 1. a real keyboard, typed fast; the agent takes its time over every key, so a queue builds up
clear_log()
n0, t0 = ev('window.__n'), time.time()
text = 'The quick brown fox jumps over 13 lazy dogs.'
for ch in text:
    key(ch)
named('Enter', 13)
expect_text('a sentence typed fast arrives once, in order', text + '\n')
dt = time.time() - t0
check('pictures keep arriving while a typing queue is worked off', (ev('window.__n') - n0) / dt >= 10, f'{(ev("window.__n") - n0) / dt:.1f} a second')

# 2. the same key many times, then taking some back
clear_log()
for ch in 'aaaaaaaaaa':
    key(ch)
named('Backspace', 8)
named('Backspace', 8)
expect_text('ten presses of one key, then two Backspaces, leave eight characters', 'aaaaaaaa')

# 3. a phone keyboard putting words together (the whole word so far, each time)
clear_log()
compose(['h', 'he', 'hel', 'hell', 'hello'], 'hello')
c.send('Input.insertText', {'text': ' '}, S)
compose(['t', 'te', 'teh'], 'the')  # and one the keyboard corrects at the end
expect_text('words put together by a phone keyboard are typed once', 'hello the')
check('the hidden typing box is empty again afterwards', wait_for(lambda: ev("$('v-text').value") == '' or None, 'the typing box to empty', 3) is True)

# 4. a phone keyboard that hands over finished characters without key events
clear_log()
for s in ['o', 'k', '!']:
    c.send('Input.insertText', {'text': s}, S)
expect_text('characters handed over one at a time are typed once', 'ok!')

# 5. clicks: the pointer must be where the click is before the button goes down
clear_log()
box = ev("(() => { const r = vw.canvas.getBoundingClientRect(); return { l: r.left, t: r.top, w: r.width, h: r.height }; })()")
spots = [(box['l'] + box['w'] * (0.15 + 0.1 * i), box['t'] + box['h'] * (0.3 + 0.05 * i)) for i in range(8)]
want = [ev('norm({ clientX: %f, clientY: %f })' % s) for s in spots]
for x, y in spots:
    mouse('mouseMoved', x, y)
    mouse('mousePressed', x, y)
    mouse('mouseReleased', x, y)
mouse('mouseMoved', spots[0][0], spots[0][1], True)
evs = settle()
seq, where, bad = [], None, []
for _, kind, a in evs:
    if kind == 'move':
        where = (float(a[0]), float(a[1]))
    elif kind == 'btn':
        seq.append(a[1])
        if a[1] == 'down':
            w = want[seq.count('down') - 1] if seq.count('down') <= len(want) else None
            if not w or not where or abs(where[0] - w['x']) > 0.002 or abs(where[1] - w['y']) > 0.002:
                bad.append(f'click {seq.count("down")} landed at {where}, wanted {w}')
check('eight fast clicks each land where the pointer was put', seq == ['down', 'up'] * 8 and not bad, '; '.join(bad[:2]) or f'{len(seq)} button events')

# 6. how long one click takes from the page to the machine (page -> Fleet Web -> agent, all on this PC)
times = []
x, y = spots[3]
for _ in range(25):
    time.sleep(0.06)
    n = size()
    t0 = time.perf_counter()
    mouse('mousePressed', x, y)
    while size() == n and time.perf_counter() - t0 < 2:
        time.sleep(0.0002)
    times.append((time.perf_counter() - t0) * 1000)
    mouse('mouseReleased', x, y, True)
settle(0.3)
check('a click reaches the machine quickly', statistics.median(times) < 30, f'median {statistics.median(times):.1f} ms, slowest {max(times):.1f} ms of {len(times)}')

# 7. the phone layout: Fleet's own keyboard, by touch
open_page('?phone')
c.send('Emulation.setTouchEmulationEnabled', {'enabled': True, 'maxTouchPoints': 5}, S)
ev("$('v-text').blur(); $('viewer').classList.add('fk'); 1")
time.sleep(0.3)
keys = ev("Object.fromEntries([...document.querySelectorAll('#v-kb .fk-k')].map((b) => { const r = b.getBoundingClientRect(); return [b.textContent, [r.left + r.width / 2, r.top + r.height / 2, r.width]]; }))")


def touch(label, hold):
    x, y, w = keys[label]
    c.send('Input.dispatchTouchEvent', {'type': 'touchStart', 'touchPoints': [{'x': x, 'y': y}]}, S)
    time.sleep(hold)
    c.send('Input.dispatchTouchEvent', {'type': 'touchEnd', 'touchPoints': []}, S)


if not keys or not all(k in keys and keys[k][2] > 0 for k in 'flet'):
    check("Fleet's own keyboard is on screen in the phone layout", False, str(list(keys or {})[:8]))
else:
    clear_log()
    for ch in 'fleet':
        touch(ch, 0.03)
    expect_text("Fleet's own keyboard: each tap is one character", 'fleet')
    clear_log()
    for ch in 'qwertyuiop':
        touch(ch, 0.02)
    touch('⌫', 0.75)  # held: it repeats, as a held Backspace should
    got, wrong = typed(settle())
    taken = 10 - len(got)
    time.sleep(0.8)
    again, _ = typed(read_log())
    check("Fleet's own keyboard: a held Backspace repeats and stops when let go", 3 <= taken <= 9 and again == got and not wrong, f'{taken} taken back, then nothing more' if again == got else f'kept going: {got!r} then {again!r}')

finish()
