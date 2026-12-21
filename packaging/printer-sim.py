#!/usr/bin/env python3
"""Pretend 3D printers, for testing Fleet's printer support without a printer.

Four kinds, each on its own port, each "printing" a file over a set time:

  --moonraker PORT   a Klipper printer (Moonraker)
  --octoprint PORT   OctoPrint
  --prusalink PORT   a Prusa printer (PrusaLink, signs in with HTTP Digest or a key)
  --sdcp PORT        an Elegoo printer (SDCP: WebSocket, UDP discovery on 127.0.0.1:3000, uploads in pieces)

  --control PORT     for tests: GET /log (what the printers were told), POST /set (change a printer)
  --duration SECS    how long a print takes (default 60)
  --samples DIR      also write the sample G-code files there (to have something to upload)

These follow the printers' published interfaces as Fleet understands them. They prove that Fleet does
what it means to do; they cannot prove that a real printer agrees. Only standard Python is needed
(and ffmpeg, if the pretend cameras should show a picture).
"""
import argparse, base64, hashlib, json, math, os, socket, struct, subprocess, sys, tempfile, threading, time, traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs, unquote


# ---------------------------------------------------------------- sample models

def _loop(pts, e_per_mm, out):
    """Travel to the first point, then print round the loop."""
    out.append('G1 X%.3f Y%.3f F9000' % pts[0])
    for a, b in zip(pts, pts[1:] + pts[:1]):
        out.append('G1 X%.3f Y%.3f E%.5f' % (b[0], b[1], math.dist(a, b) * e_per_mm))


def sample_cube(size=30.0, height=12.0, cx=110.0, cy=110.0):
    """A box with two walls and criss-cross infill, solid at the bottom and top."""
    out = ['; a box, made for testing', 'M83', 'G28', 'M104 S210', 'M140 S60', 'G92 E0']
    layers = int(height / 0.2)
    for i in range(layers):
        z = 0.2 * (i + 1)
        out.append(';LAYER_CHANGE')
        out.append('G1 Z%.2f F600' % z)
        for inset in (0.0, 0.45):
            h = size / 2 - inset
            _loop([(cx - h, cy - h), (cx + h, cy - h), (cx + h, cy + h), (cx - h, cy + h)], 0.033, out)
        solid = i < 4 or i >= layers - 4
        step, h, k = (0.45 if solid else 3.0), size / 2 - 0.9, 0
        d = -2 * h + step
        while d < 2 * h:
            # a line x + y = d (or x - y = d on odd layers), clipped to the square
            lo, hi = max(-h, d - h), min(h, d + h)
            a, b = ((lo, d - lo), (hi, d - hi)) if i % 2 == 0 else ((lo, lo - d), (hi, hi - d))
            if k % 2:
                a, b = b, a
            out.append('G1 X%.3f Y%.3f F9000' % (cx + a[0], cy + a[1]))
            out.append('G1 X%.3f Y%.3f E%.5f' % (cx + b[0], cy + b[1], math.dist(a, b) * 0.033))
            d += step
            k += 1
    out += ['G1 Z%.2f' % (height + 10), 'M104 S0', 'M140 S0', 'M84']
    return ('\n'.join(out) + '\n').encode()


def sample_vase(height=44.0, cx=110.0, cy=110.0):
    """A twisting, bulging vase with one wall."""
    out = ['; a vase, made for testing', 'M83', 'G28', 'G92 E0']
    for i in range(int(height / 0.2)):
        z = 0.2 * (i + 1)
        out.append(';LAYER_CHANGE')
        out.append('G1 Z%.2f F600' % z)
        r, twist = 17 + 6 * math.sin(z / 7.0), z / 30.0
        pts = []
        for s in range(96):
            a = 2 * math.pi * s / 96
            rr = r * (1 + 0.1 * math.cos(6 * (a + twist)))
            pts.append((cx + rr * math.cos(a), cy + rr * math.sin(a)))
        _loop(pts, 0.04, out)
        if i < 4:  # a floor
            for k in range(1, int(r / 0.5)):
                _loop([(cx + (p[0] - cx) * (1 - k * 0.5 / r), cy + (p[1] - cy) * (1 - k * 0.5 / r)) for p in pts[::4]], 0.04, out)
    out += ['G1 Z%.2f' % (height + 10), 'M84']
    return ('\n'.join(out) + '\n').encode()


def layers_in(data):
    # a resin file is not text; pretend it has 400 layers
    return data.count(b';LAYER_CHANGE') or 400


# ---------------------------------------------------------------- one pretend printer

class Printer:
    def __init__(self, kind, duration, key=''):
        self.kind, self.duration, self.key = kind, duration, key
        self.lock = threading.RLock()
        now = int(time.time())
        self.files = {'cube.gcode': sample_cube(), 'vase.gcode': sample_vase(), 'parts/bracket.gcode': sample_cube(20, 6)}
        self.times = {'cube.gcode': now - 3600, 'vase.gcode': now - 60, 'parts/bracket.gcode': now - 86400}
        self.dirs = {'parts'}
        self.path, self.state, self.acc, self.t0, self.job_id = '', 'standby', 0.0, 0.0, 0
        self.log, self.klippy, self.connected, self.allow, self.deny, self.camera = [], 'ready', True, False, False, True
        self.tokens, self.partial = {}, {}

    def note(self, *words):
        with self.lock:
            self.log.append(' '.join(str(w) for w in words))

    # the print
    def elapsed(self):
        return self.acc + (time.time() - self.t0 if self.state == 'printing' else 0)

    def progress(self):
        with self.lock:
            if not self.path:
                return 0.0
            p = min(1.0, self.elapsed() / self.duration)
            if p >= 1.0 and self.state == 'printing':
                self.acc, self.state = self.duration, 'complete'
            return p

    def size(self):
        return len(self.files.get(self.path, b''))

    def busy(self):
        self.progress()
        return self.state in ('printing', 'paused')

    def start(self, path):
        with self.lock:
            if path not in self.files:
                return 'missing'
            if self.busy():
                return 'busy'
            self.path, self.state, self.acc, self.t0, self.job_id = path, 'printing', 0.0, time.time(), self.job_id + 1
            self.note('start', path)
            return ''

    def job(self, what):
        with self.lock:
            self.progress()
            if what == 'pause' and self.state == 'printing':
                self.acc, self.state = self.elapsed(), 'paused'
            elif what == 'resume' and self.state == 'paused':
                self.t0, self.state = time.time(), 'printing'
            elif what == 'cancel' and self.state in ('printing', 'paused'):
                self.acc, self.state = self.elapsed(), 'cancelled'
            else:
                return False
            self.note(what)
            return True

    def set(self, d):
        with self.lock:
            if 'progress' in d:
                self.acc, self.t0 = d['progress'] * self.duration, time.time()
            for k in ('state', 'klippy', 'connected', 'allow', 'deny', 'camera', 'key', 'duration'):
                if k in d:
                    setattr(self, k, d[k])

    # the storage
    def ls(self, d):
        d = d.strip('/')
        pre = d + '/' if d else ''
        dirs = sorted(x[len(pre):] for x in self.dirs if x.startswith(pre) and '/' not in x[len(pre):] and x != d)
        files = sorted(x[len(pre):] for x in self.files if x.startswith(pre) and '/' not in x[len(pre):])
        return dirs, files

    def put(self, path, data):
        with self.lock:
            path = path.strip('/')
            self.files[path], self.times[path] = data, int(time.time())
            parts = path.split('/')[:-1]
            for i in range(len(parts)):
                self.dirs.add('/'.join(parts[:i + 1]))
            self.note('upload', path, len(data))

    def remove(self, path):
        with self.lock:
            path = path.strip('/')
            if path in self.files:
                if self.busy() and self.path == path:
                    return 'busy'
                del self.files[path]
            elif path in self.dirs:
                self.dirs = {d for d in self.dirs if d != path and not d.startswith(path + '/')}
                self.files = {f: b for f, b in self.files.items() if not f.startswith(path + '/')}
            else:
                return 'missing'
            self.note('delete', path)
            return ''

    def temps(self):
        hot = self.busy()
        wobble = math.sin(time.time() / 3) * 0.4
        return (215 + wobble if hot else 24.5, 215 if hot else 0, 60 + wobble / 2 if hot else 23.8, 60 if hot else 0)


FRAMES, PNG = [], [b'']


def make_frames():
    d = tempfile.mkdtemp(prefix='printer-sim-')
    try:
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-f', 'lavfi', '-i', 'testsrc=size=320x240:rate=4', '-frames:v', '8', '-q:v', '6', d + '/f%02d.jpg'], check=True, timeout=30)
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-f', 'lavfi', '-i', 'testsrc=size=160x120:rate=1', '-frames:v', '1', d + '/one.png'], check=True, timeout=30)
        for n in sorted(os.listdir(d)):
            data = open(os.path.join(d, n), 'rb').read()
            if n.endswith('.jpg'):
                FRAMES.append(data)
            else:
                PNG[0] = data
    except Exception as e:
        print('no camera pictures (ffmpeg: %s)' % e, file=sys.stderr)


def frame():
    return FRAMES[int(time.time() * 4) % len(FRAMES)] if FRAMES else b''


# ---------------------------------------------------------------- HTTP plumbing

class H(BaseHTTPRequestHandler):
    P = None

    def log_message(self, *a):
        pass

    def body(self):
        n = int(self.headers.get('Content-Length') or 0)
        return self.rfile.read(n) if n else b''

    def out(self, code, data=b'', ctype='application/json', headers=()):
        if isinstance(data, (dict, list)):
            data = json.dumps(data).encode()
        self.send_response(code)
        if data or code not in (204, 304):
            self.send_header('Content-Type', ctype)
        self.send_header('Content-Length', str(len(data)))
        for k, v in headers:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def parts(self):
        """A multipart form: {name: text} and {name: (filename, bytes)} for files."""
        ctype = self.headers.get('Content-Type', '')
        b = ctype.split('boundary=')[-1].strip('"').encode()
        out = {}
        for part in self.body().split(b'--' + b):
            if b'\r\n\r\n' not in part:
                continue
            head, data = part.split(b'\r\n\r\n', 1)
            data = data[:-2] if data.endswith(b'\r\n') else data
            head = head.decode('utf-8', 'replace')
            name = head.split('name="')[1].split('"')[0]
            if 'filename="' in head:
                out[name] = (head.split('filename="')[1].split('"')[0], data)
            else:
                out[name] = data.decode()
        return out

    def json(self):
        try:
            return json.loads(self.body() or b'{}')
        except ValueError:
            return {}

    def stream(self):
        self.send_response(200)
        self.send_header('Content-Type', 'multipart/x-mixed-replace; boundary=frame')
        self.end_headers()
        try:
            while True:
                f = frame()
                self.wfile.write(b'--frame\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n' % len(f) + f + b'\r\n')
                self.wfile.flush()
                time.sleep(0.2)
        except OSError:
            pass

    def webcam(self):
        if not FRAMES or not self.P.camera:
            return self.out(404, b'no camera', 'text/plain')
        if 'stream' in self.path:
            return self.stream()
        return self.out(200, frame(), 'image/jpeg')

    def go(self, m):
        self.u = urlparse(self.path)
        self.q = parse_qs(self.u.query, keep_blank_values=True)
        self.p = unquote(self.u.path)
        try:
            self.route(m)
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as e:
            traceback.print_exc()
            try:
                self.out(500, {'error': str(e)})
            except OSError:
                pass

    def do_GET(self): self.go('GET')
    def do_POST(self): self.go('POST')
    def do_PUT(self): self.go('PUT')
    def do_DELETE(self): self.go('DELETE')

    def here(self):
        return 'http://%s:%d' % self.server.server_address[:2]


# ---------------------------------------------------------------- Moonraker

class Moonraker(H):
    name = 'klipper-sim'

    def route(self, m):
        P, p = self.P, self.p
        if p.startswith('/webcam'):
            return self.webcam()
        if P.key and self.headers.get('X-Api-Key') != P.key:
            return self.out(401, {'error': {'code': 401, 'message': 'Unauthorized'}})
        R = lambda v: self.out(200, {'result': v})
        bad = lambda msg, code=400: self.out(code, {'error': {'code': code, 'message': msg}})
        one = lambda k: (self.q.get(k) or [''])[0]
        if p == '/server/info':
            return R({'klippy_connected': P.klippy == 'ready', 'klippy_state': P.klippy, 'moonraker_version': 'v0.9.3-sim'})
        if p == '/api/version':  # Moonraker pretends to be OctoPrint here, for slicers
            return self.out(200, {'server': '1.5.0', 'api': '0.1', 'text': 'OctoPrint (Moonraker v0.9.3-sim)'})
        if p.startswith('/printer/') and P.klippy != 'ready':
            return bad('Klippy Disconnected', 503)
        if p == '/printer/info':
            return R({'state': 'ready', 'hostname': self.name, 'software_version': 'sim'})
        if p == '/printer/objects/list':
            return R({'objects': ['webhooks', 'print_stats', 'virtual_sdcard', 'display_status', 'gcode_move', 'toolhead', 'extruder', 'heater_bed', 'heater_generic chamber', 'extruder_stepper belted', 'temperature_sensor raspberry_pi']})
        if p == '/printer/objects/query':
            pr, (n, nt, b, bt) = P.progress(), P.temps()
            all_ = {
                'webhooks': {'state': 'ready', 'state_message': 'Printer is ready'},
                'print_stats': {'filename': P.path, 'total_duration': P.elapsed() + 5, 'print_duration': P.elapsed(), 'filament_used': pr * 4000, 'state': P.state, 'message': 'Heater extruder not heating at expected rate' if P.state == 'error' else '', 'info': {'total_layer': None, 'current_layer': None}},
                'virtual_sdcard': {'file_path': '/home/pi/printer_data/gcodes/' + P.path if P.path else None, 'progress': pr, 'is_active': P.state == 'printing', 'file_position': int(pr * P.size()), 'file_size': P.size()},
                'display_status': {'progress': pr, 'message': None},
                'extruder': {'temperature': n, 'target': nt, 'power': 0.4},
                'heater_bed': {'temperature': b, 'target': bt, 'power': 0.2},
                'heater_generic chamber': {'temperature': 38.5, 'target': 0.0, 'power': 0.0},
            }
            return R({'eventtime': time.time(), 'status': {k: all_.get(k, {}) for k in self.q}})
        if p == '/server/files/directory' and m == 'GET':
            d = one('path')
            if d != 'gcodes' and not d.startswith('gcodes/'):
                return bad('Invalid root')
            d = d[7:]
            if d and d not in P.dirs:
                return bad("Directory does not exist (%s)" % d, 404)
            dirs, files = P.ls(d)
            j = lambda n: (d + '/' + n) if d else n
            return R({'dirs': [{'dirname': n, 'modified': time.time() - 500, 'size': 4096, 'permissions': 'rw'} for n in dirs] + [{'dirname': '.thumbs', 'modified': 0, 'size': 4096, 'permissions': 'rw'}],
                      'files': [{'filename': n, 'modified': float(P.times.get(j(n), 0)), 'size': len(P.files[j(n)]), 'permissions': 'rw'} for n in files],
                      'disk_usage': {'total': 31 << 30, 'used': 9 << 30, 'free': 22 << 30}, 'root_info': {'name': 'gcodes', 'permissions': 'rw'}})
        if p == '/server/files/directory' and m == 'DELETE':
            r = P.remove(one('path')[7:])
            return R({'item': {'path': one('path')[7:], 'root': 'gcodes'}, 'action': 'delete_dir'}) if not r else bad('Cannot delete: ' + r, 403)
        if p == '/server/files/metadata':
            f = one('filename')
            if f not in P.files:
                return bad('Metadata not available for <%s>' % f, 404)
            return R({'filename': f, 'size': len(P.files[f]), 'estimated_time': P.duration, 'slicer': 'sim', 'layer_height': 0.2})
        if p == '/server/files/upload' and m == 'POST':
            f = self.parts()
            name, data = f['file']
            path = (f.get('path', '').strip('/') + '/' + name).strip('/')
            P.put(path, data)
            started = f.get('print') == 'true' and P.start(path) == ''
            return self.out(201, {'result': {'item': {'path': path, 'root': 'gcodes', 'modified': time.time(), 'size': len(data), 'permissions': 'rw'}, 'print_started': started, 'print_queued': False, 'action': 'create_file'}})
        if p.startswith('/server/files/gcodes/'):
            f = p[len('/server/files/gcodes/'):]
            if m == 'DELETE':
                r = P.remove(f)
                return R({'item': {'path': f, 'root': 'gcodes'}, 'action': 'delete_file'}) if not r else bad('File is loaded, DELETE not permitted' if r == 'busy' else 'File not found', 403 if r == 'busy' else 404)
            if f not in P.files:
                return bad('File not found', 404)
            return self.out(200, P.files[f], 'text/plain')
        if p == '/printer/print/start' and m == 'POST':
            r = P.start(one('filename'))
            return R('ok') if not r else bad('Unable to open file' if r == 'missing' else 'Printer is busy: already printing')
        if p in ('/printer/print/pause', '/printer/print/resume', '/printer/print/cancel') and m == 'POST':
            return R('ok') if P.job(p.rsplit('/', 1)[1]) else bad('Print is not in the right state for that')
        if p == '/server/webcams/list':
            cams = [{'name': 'cam', 'enabled': True, 'service': 'mjpegstreamer', 'stream_url': self.here() + '/webcam/?action=stream', 'snapshot_url': self.here() + '/webcam/?action=snapshot'}] if P.camera else []
            return R({'webcams': cams})
        return bad('Not Found', 404)


# ---------------------------------------------------------------- OctoPrint

class OctoPrint(H):
    def entry(self, path, deep=False):
        P = self.P
        name = path.rsplit('/', 1)[-1]
        if path in P.dirs:
            dirs, files = P.ls(path)
            kids = [self.entry(path + '/' + n) for n in dirs + files] if deep else []
            return {'name': name, 'display': name, 'path': path, 'type': 'folder', 'typePath': ['folder'], 'children': kids, 'size': 0}
        return {'name': name, 'display': name, 'path': path, 'type': 'machinecode', 'typePath': ['machinecode', 'gcode'], 'origin': 'local', 'size': len(P.files[path]), 'date': P.times.get(path, 0),
                'refs': {'resource': self.here() + '/api/files/local/' + path, 'download': self.here() + '/downloads/files/local/' + path}}

    def route(self, m):
        P, p = self.P, self.p
        if p.startswith('/webcam'):
            return self.webcam()
        if p == '/plugin/appkeys/probe':
            return self.out(204)
        if p == '/plugin/appkeys/request' and m == 'POST':
            tok = base64.b16encode(os.urandom(12)).decode()
            P.tokens[tok] = 0
            P.note('key-request', self.json().get('app'))
            return self.out(201, {'app_token': tok})
        if p.startswith('/plugin/appkeys/request/'):
            tok = p.rsplit('/', 1)[1]
            if tok not in P.tokens or P.deny:
                return self.out(404, b'', 'text/plain')
            if not P.allow:
                return self.out(202, b'', 'text/plain')
            return self.out(200, {'api_key': P.key})
        if p.startswith('/api/') and self.headers.get('X-Api-Key') != P.key:
            return self.out(403, {'error': 'You don\'t have the permission to access the requested resource. It is either read-protected or not readable by the server.'})
        if p.startswith('/downloads/') and self.headers.get('X-Api-Key') != P.key:
            return self.out(403, b'', 'text/plain')
        pr = P.progress()
        if p == '/api/version':
            return self.out(200, {'api': '0.1', 'server': '1.10.2', 'text': 'OctoPrint 1.10.2'})
        text = 'Offline' if not P.connected else {'printing': 'Printing', 'paused': 'Paused', 'error': 'Error: Printer halted. kill() called!'}.get(P.state, 'Operational')
        if p == '/api/job' and m == 'GET':
            f = {'name': P.path.rsplit('/', 1)[-1], 'display': P.path.rsplit('/', 1)[-1], 'path': P.path, 'origin': 'local', 'size': P.size(), 'date': P.times.get(P.path, 0)} if P.path else {'name': None, 'path': None, 'origin': None, 'size': None, 'date': None}
            done = P.state == 'complete'
            return self.out(200, {'job': {'file': f, 'estimatedPrintTime': P.duration if P.path else None, 'filament': None},
                                  'progress': {'completion': (100.0 if done else pr * 100) if P.path else None, 'filepos': int(pr * P.size()) if P.path else None, 'printTime': int(P.elapsed()) if P.path else None, 'printTimeLeft': int(P.duration - P.elapsed()) if P.busy() else (0 if P.path else None), 'printTimeLeftOrigin': 'linear'},
                                  'state': text})
        if p == '/api/printer':
            if not P.connected:
                return self.out(409, {'error': 'Printer is not operational'})
            n, nt, b, bt = P.temps()
            out = {'temperature': {'tool0': {'actual': n, 'target': nt, 'offset': 0}, 'bed': {'actual': b, 'target': bt, 'offset': 0}},
                   'sd': {'ready': False},
                   'state': {'text': text, 'flags': {'operational': True, 'paused': P.state == 'paused', 'printing': P.state == 'printing', 'pausing': False, 'cancelling': False, 'sdReady': False, 'error': P.state == 'error', 'ready': not P.busy(), 'closedOrError': False}}}
            for k in (self.q.get('exclude') or [''])[0].split(','):
                out.pop(k, None)
            return self.out(200, out)
        if p == '/api/files/local' and m == 'GET':
            dirs, files = P.ls('')
            return self.out(200, {'files': [self.entry(n) for n in dirs + files], 'free': 20 << 30, 'total': 29 << 30})
        if p == '/api/files/local' and m == 'POST':
            f = self.parts()
            name, data = f['file']
            path = (f.get('path', '').strip('/') + '/' + name).strip('/')
            if P.busy() and P.path == path:
                return self.out(409, {'error': 'Trying to overwrite file that is currently being printed: %s' % path})
            P.put(path, data)
            if f.get('print') == 'true':
                if P.start(path):
                    return self.out(409, {'error': 'Printer is already printing, cannot select a new file'})
            return self.out(201, {'files': {'local': {'name': name, 'path': path, 'origin': 'local', 'refs': {}}}, 'done': True})
        if p.startswith('/api/files/local/'):
            path = p[len('/api/files/local/'):].strip('/')
            if path not in P.files and path not in P.dirs:
                return self.out(404, {'error': 'Not found'})
            if m == 'GET':
                return self.out(200, self.entry(path, deep=True))
            if m == 'DELETE':
                r = P.remove(path)
                return self.out(204) if not r else self.out(409, {'error': 'Trying to delete a file that is currently in use: %s' % path})
            d = self.json()
            if d.get('command') == 'select':
                if not P.connected:
                    return self.out(409, {'error': 'Printer is not operational, cannot directly start printing'})
                if d.get('print'):
                    if P.start(path):
                        return self.out(409, {'error': 'Printer is already printing, cannot select a new file'})
                return self.out(204)
            return self.out(400, {'error': 'bad command'})
        if p == '/api/job' and m == 'POST':
            d = self.json()
            what = {'pause': d.get('action', 'toggle'), 'cancel': 'cancel'}.get(d.get('command'), '')
            return self.out(204) if P.job(what) else self.out(409, {'error': 'Printer is not operational or not printing'})
        if p == '/api/printerprofiles':
            return self.out(200, {'profiles': {'_default': {'id': '_default', 'name': 'Bench printer', 'model': 'Bench', 'default': True, 'current': True}}})
        if p == '/api/settings':
            cam = {'webcamEnabled': True, 'streamUrl': self.here() + '/webcam/?action=stream', 'snapshotUrl': 'http://127.0.0.1:1/?action=snapshot', 'flipH': False, 'flipV': False, 'rotate90': False}
            return self.out(200, {'webcam': cam if P.camera else {'webcamEnabled': False, 'streamUrl': '', 'snapshotUrl': ''}})
        if p.startswith('/downloads/files/local/'):
            path = p[len('/downloads/files/local/'):]
            return self.out(200, P.files[path], 'application/octet-stream') if path in P.files else self.out(404, b'', 'text/plain')
        return self.out(404, {'error': 'Not found'})


# ---------------------------------------------------------------- PrusaLink

REALM, NONCE = 'Printer API', 'b1946ac92492d2347c6235b4d2611184'


def md5(s):
    return hashlib.md5(s.encode()).hexdigest()


class PrusaLink(H):
    apikey, raw = True, False

    def dl(self, path):
        # PrusaLink on a Raspberry Pi hands files out under /api/files/.../raw, the built-in one under the path itself
        return '/api/files/usb/' + path + '/raw' if self.raw else '/usb/' + path

    def signed_in(self, m):
        P = self.P
        if self.apikey and self.headers.get('X-Api-Key') == P.key:
            return True
        a = self.headers.get('Authorization', '')
        if not a.startswith('Digest '):
            return False
        f = {}
        for part in a[7:].split(','):
            if '=' in part:
                k, v = part.strip().split('=', 1)
                f[k] = v.strip('"')
        if f.get('nonce') != NONCE or f.get('uri') != self.path:
            return False
        ha1, ha2 = md5('maker:%s:%s' % (REALM, P.key)), md5('%s:%s' % (m, f.get('uri', '')))
        want = md5('%s:%s:%s:%s:auth:%s' % (ha1, NONCE, f.get('nc'), f.get('cnonce'), ha2)) if f.get('qop') else md5('%s:%s:%s' % (ha1, NONCE, ha2))
        return f.get('username') == 'maker' and f.get('response') == want

    def child(self, d, n):
        P = self.P
        path = (d + '/' + n).strip('/')
        if path in P.dirs:
            return {'name': n, 'display_name': n, 'type': 'FOLDER', 'read_only': False, 'm_timestamp': 0}
        return {'name': n, 'display_name': n, 'type': 'PRINT_FILE', 'read_only': False, 'size': len(P.files[path]), 'm_timestamp': P.times.get(path, 0),
                'refs': {'download': self.dl(path), 'icon': None, 'thumbnail': None}}

    def route(self, m):
        P, p = self.P, self.p
        if not self.signed_in(m):
            # the question is asked before the request's body is read: the connection has to go
            self.close_connection = True
            return self.out(401, b'', 'text/plain', [('WWW-Authenticate', 'Digest realm="%s", nonce="%s", stale=false' % (REALM, NONCE))])
        pr = P.progress()
        if p == '/api/version':
            return self.out(200, {'api': '2.0.0', 'server': '2.1.2', 'nozzle_diameter': 0.4, 'text': 'PrusaLink', 'hostname': 'prusa-sim', 'capabilities': {'upload-by-put': True}})
        if p == '/api/v1/status':
            n, nt, b, bt = P.temps()
            state = {'printing': 'PRINTING', 'paused': 'PAUSED', 'complete': 'FINISHED', 'cancelled': 'STOPPED', 'error': 'ERROR', 'attention': 'ATTENTION'}.get(P.state, 'IDLE')
            out = {'printer': {'state': state, 'temp_nozzle': n, 'target_nozzle': nt, 'temp_bed': b, 'target_bed': bt, 'axis_z': 5.0, 'flow': 100, 'speed': 100, 'fan_hotend': 3000, 'fan_print': 2000},
                   'storage': {'path': '/usb/', 'name': 'usb', 'read_only': False}}
            if P.busy() or P.state == 'complete':
                out['job'] = {'id': P.job_id, 'progress': round(pr * 100), 'time_remaining': int(P.duration - P.elapsed()), 'time_printing': int(P.elapsed())}
            return self.out(200, out)
        if p == '/api/v1/job' and m == 'GET':
            if not (P.busy() or P.state == 'complete'):
                return self.out(204)
            d, n = (P.path.rsplit('/', 1) + [''])[:2] if '/' in P.path else ('', P.path)
            return self.out(200, {'id': P.job_id, 'state': 'PRINTING', 'progress': round(pr * 100), 'time_remaining': int(P.duration - P.elapsed()), 'time_printing': int(P.elapsed()),
                                  'file': {'name': n, 'display_name': n, 'path': ('/usb/' + d).rstrip('/'), 'display_path': ('/usb/' + d).rstrip('/'), 'size': P.size(), 'm_timestamp': P.times.get(P.path, 0), 'refs': {'download': self.dl(P.path)}}})
        if p.startswith('/api/v1/job/'):
            bits = p.split('/')
            if not P.busy() or bits[4] != str(P.job_id):
                return self.out(404 if bits[4] != str(P.job_id) else 409)
            what = 'cancel' if m == 'DELETE' else bits[5] if len(bits) > 5 and m == 'PUT' else ''
            return self.out(204) if P.job(what) else self.out(409)
        if p == '/api/v1/storage':
            return self.out(200, {'storage_list': [{'name': 'usb', 'type': 'USB', 'path': '/usb/', 'free_space': 6 << 30, 'total_space': 14 << 30, 'available': True, 'read_only': False}]})
        if p == '/api/v1/cameras/snap':
            return self.out(200, PNG[0], 'image/png') if P.camera and PNG[0] else self.out(404)
        if p.startswith('/api/v1/files/usb'):
            path = p[len('/api/v1/files/usb'):].strip('/')
            if m == 'PUT':
                data = self.body()
                if P.busy() and P.path == path:
                    return self.out(409)
                if path in P.files and self.headers.get('Overwrite') != '?1':
                    return self.out(409)
                P.put(path, data)
                if self.headers.get('Print-After-Upload') == '?1' and P.start(path):
                    return self.out(409)
                return self.out(201)
            if path and path not in P.files and path not in P.dirs:
                return self.out(404)
            if m == 'GET':
                if path in P.files:
                    return self.out(200, self.child(path.rsplit('/', 1)[0] if '/' in path else '', path.rsplit('/', 1)[-1]))
                dirs, files = P.ls(path)
                return self.out(200, {'name': path.rsplit('/', 1)[-1] or 'usb', 'type': 'FOLDER', 'ro': False, 'children': [self.child(path, n) for n in dirs + files]})
            if m == 'POST':
                r = P.start(path)
                return self.out(204) if not r else self.out(409 if r == 'busy' else 404)
            if m == 'DELETE':
                r = P.remove(path)
                return self.out(204) if not r else self.out(409)
        if self.raw and p.startswith('/api/files/usb/') and p.endswith('/raw') and m == 'GET':
            path = p[len('/api/files/usb/'):-4]
            return self.out(200, P.files[path], 'application/octet-stream') if path in P.files else self.out(404)
        if not self.raw and p.startswith('/usb/') and m == 'GET':
            path = p[5:]
            return self.out(200, P.files[path], 'application/octet-stream') if path in P.files else self.out(404)
        return self.out(404)


# ---------------------------------------------------------------- Elegoo SDCP

GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'


class Sdcp(H):
    board, model, fdm, bare = '0001c0ffee000001', 'Centauri Carbon', True, False

    def ws_send(self, text, op=1):
        data = text.encode() if isinstance(text, str) else text
        n = len(data)
        head = bytes([0x80 | op]) + (bytes([n]) if n < 126 else bytes([126]) + struct.pack('>H', n) if n < 65536 else bytes([127]) + struct.pack('>Q', n))
        with self.wlock:
            self.wfile.write(head + data)
            self.wfile.flush()

    def ws_read(self):
        h = self.rfile.read(2)
        if len(h) < 2:
            return 8, b''
        op, n = h[0] & 15, h[1] & 127
        if n == 126:
            n = struct.unpack('>H', self.rfile.read(2))[0]
        elif n == 127:
            n = struct.unpack('>Q', self.rfile.read(8))[0]
        mask = self.rfile.read(4) if h[1] & 128 else b'\0\0\0\0'
        data = self.rfile.read(n)
        return op, bytes(b ^ mask[i % 4] for i, b in enumerate(data))

    def status(self):
        P = self.P
        pr = P.progress()
        n, nt, b, bt = P.temps()
        total = layers_in(P.files.get(P.path, b'')) if P.path else 0
        code = {'printing': 13 if self.fdm else 3, 'paused': 6, 'complete': 9, 'cancelled': 8, 'error': 14}.get(P.state, 0)
        unit = 1 if self.fdm else 1000
        info = {'Status': code, 'CurrentLayer': int(pr * total), 'TotalLayer': total, 'CurrentTicks': int(P.elapsed() * unit), 'TotalTicks': int(P.duration * unit) if P.path else 0,
                'Filename': P.path, 'ErrorNumber': 0, 'TaskId': 'task-%d' % P.job_id}
        st = {'CurrentStatus': [1] if P.busy() else [0], 'PrintInfo': info}
        if self.fdm:
            info.update({'Progress': int(pr * 100), 'PrintSpeedPct': 100})
            st.update({'TempOfNozzle': n, 'TempTargetNozzle': nt, 'TempOfHotbed': b, 'TempTargetHotbed': bt, 'TempOfBox': 33.0, 'TempTargetBox': 0, 'CurrenCoord': '110.0,110.0,5.0'})
        else:
            st.update({'TempOfUVLED': 36.5, 'TimeLapseStatus': 0})
        return {'Status': st, 'MainboardID': self.board, 'TimeStamp': int(time.time()), 'Topic': 'sdcp/status/' + self.board}

    def websocket(self):
        key = self.headers.get('Sec-WebSocket-Key', '')
        accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
        self.wfile.write(('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: %s\r\n\r\n' % accept).encode())
        self.wfile.flush()
        self.wlock, P = threading.Lock(), self.P
        send = lambda o: self.ws_send(json.dumps(o))
        while True:
            op, data = self.ws_read()
            if op == 8:
                break
            if op == 9:
                self.ws_send(data, 10)
                continue
            if op != 1:
                continue
            if data == b'ping':
                self.ws_send('pong')
                continue
            req = json.loads(data)
            d = req['Data']
            cmd, rid, a = d['Cmd'], d['RequestID'], d.get('Data') or {}
            if d.get('MainboardID') != self.board or req.get('Topic') != 'sdcp/request/' + self.board:
                continue  # not for this printer: a real one says nothing either
            answer = lambda data: send({'Id': 'sim', 'Data': {'Cmd': cmd, 'Data': data, 'RequestID': rid, 'MainboardID': self.board, 'TimeStamp': int(time.time())}, 'Topic': 'sdcp/response/' + self.board})
            if cmd == 0:
                answer({'Ack': 0})
                send(self.status())
            elif cmd == 1:
                answer({'Ack': 0})
                send({'Attributes': {'Name': 'Sim ' + self.model, 'MachineName': self.model, 'BrandName': 'ELEGOO', 'ProtocolVersion': 'V3.0.0', 'FirmwareVersion': 'V1.1.29', 'UsbDiskStatus': 0, 'MainboardID': self.board, 'CameraStatus': 1, 'NumberOfVideoStreamConnected': 0, 'MaximumVideoStreamAllowed': 1},
                      'MainboardID': self.board, 'TimeStamp': int(time.time()), 'Topic': 'sdcp/attributes/' + self.board})
            elif cmd == 128:
                name = a.get('Filename', '')
                ok = (not name.startswith('/')) if self.bare else name.startswith('/local/')
                r = P.start(name.rsplit('/', 1)[-1] if self.bare else name[7:]) if ok else 'missing'
                answer({'Ack': {'': 0, 'busy': 1, 'missing': 2}[r]})
            elif cmd in (129, 130, 131):
                answer({'Ack': 0 if P.job({129: 'pause', 130: 'cancel', 131: 'resume'}[cmd]) else 1})
            elif cmd == 258:
                url = a.get('Url', '')
                if not url.startswith('/local'):
                    answer({'Ack': 1, 'FileList': []})
                    continue
                d0 = url[6:].strip('/')
                dirs, files = P.ls(d0)
                j = lambda n: (d0 + '/' + n).strip('/')
                answer({'Ack': 0, 'FileList': [{'name': '/local/' + j(n), 'usedSize': 0, 'totalSize': 0, 'storageType': 0, 'type': 0} for n in dirs] +
                        [{'name': '/local/' + j(n), 'usedSize': len(P.files[j(n)]), 'totalSize': 8 << 30, 'storageType': 0, 'type': 1, 'FileSize': len(P.files[j(n)]), 'CreateTime': P.times.get(j(n), 0)} for n in files]})
            elif cmd == 259:
                bad = [f for f in a.get('FileList', []) + a.get('FolderList', []) if P.remove(f[7:] if f.startswith('/local/') else f)]
                answer({'Ack': 1 if bad else 0, 'ErrData': bad})
            elif cmd == 386:
                if not P.camera or not FRAMES:
                    answer({'Ack': 2})
                else:
                    answer({'Ack': 0, 'VideoUrl': (self.here()[7:] + '/video') if self.fdm else 'rtsp://127.0.0.1:554/video'})
            else:
                answer({'Ack': 0})

    def route(self, m):
        P, p = self.P, self.p
        if p == '/websocket' and 'websocket' in self.headers.get('Upgrade', '').lower():
            self.close_connection = True
            return self.websocket()
        if p == '/video':
            return self.stream() if FRAMES and P.camera else self.out(404)
        if p == '/uploadFile/upload' and m == 'POST':
            f = self.parts()
            name, data = f['File']
            off, total, uid = int(f['Offset']), int(f['TotalSize']), f['Uuid']
            buf = P.partial.setdefault(uid, bytearray())
            if off != len(buf):
                return self.out(200, {'code': '111111', 'messages': [{'field': 'common_field', 'message': -1}], 'data': {}, 'success': False})
            buf += data
            if len(buf) >= total:
                del P.partial[uid]
                if hashlib.md5(buf).hexdigest() != f['S-File-MD5']:
                    return self.out(200, {'code': '111111', 'messages': [{'field': 'common_field', 'message': -4}], 'data': {}, 'success': False})
                P.put(name, bytes(buf))
            return self.out(200, {'code': '000000', 'messages': None, 'data': {}, 'success': True})
        return self.out(404)


def udp_discovery(P, cls, host='127.0.0.1'):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind((host, 3000))
    while True:
        data, who = s.recvfrom(1024)
        if data.strip() == b'M99999':
            s.sendto(json.dumps({'Id': 'sim', 'Data': {'Name': 'Sim ' + cls.model, 'MachineName': cls.model, 'BrandName': 'ELEGOO', 'MainboardIP': host, 'MainboardID': cls.board, 'ProtocolVersion': 'V3.0.0', 'FirmwareVersion': 'V1.1.29'}}).encode(), who)


# ---------------------------------------------------------------- for tests

class Control(H):
    printers = {}

    def route(self, m):
        if self.p == '/log':
            return self.out(200, {k: list(P.log) for k, P in self.printers.items()})
        if self.p == '/set' and m == 'POST':
            d = self.json()
            self.printers[d.pop('kind')].set(d)
            return self.out(200, {'ok': True})
        if self.p == '/state':
            return self.out(200, {k: {'state': P.state, 'path': P.path, 'progress': P.progress(), 'files': sorted(P.files)} for k, P in self.printers.items()})
        return self.out(404)


def serve(cls, port, P=None, host='127.0.0.1', **attrs):
    h = type(cls.__name__, (cls,), dict(P=P, **attrs))
    srv = ThreadingHTTPServer((host, port), h)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return h


def main():
    ap = argparse.ArgumentParser(description='Pretend 3D printers for testing Fleet.')
    for k in ('moonraker', 'octoprint', 'prusalink', 'sdcp', 'control'):
        ap.add_argument('--' + k, type=int, default=0, metavar='PORT')
    ap.add_argument('--duration', type=float, default=60)
    ap.add_argument('--key', default='sim-key', help='the key or password OctoPrint and PrusaLink ask for')
    ap.add_argument('--moonraker-key', default='', help='make the Klipper printer ask for this key')
    ap.add_argument('--digest-only', action='store_true', help='PrusaLink: take the password only by Digest, not as a key')
    ap.add_argument('--resin', action='store_true', help='SDCP: be a resin printer (Saturn) instead of a Centauri Carbon')
    ap.add_argument('--prusa-raw', action='store_true', help='PrusaLink: hand files out the way PrusaLink on a Raspberry Pi does')
    ap.add_argument('--bare-names', action='store_true', help='SDCP: want file names without their folder when starting')
    ap.add_argument('--samples', default='', metavar='DIR')
    ap.add_argument('--spread', action='store_true', help='one address each, as on a real network: Klipper 127.0.0.1, OctoPrint 127.0.0.2, Prusa 127.0.0.3, Elegoo 127.0.0.4')
    ap.add_argument('--host', default='127.0.0.1', help='the address to listen on (without --spread)')
    ap.add_argument('--name', default='klipper-sim', help='what the Klipper printer calls itself')
    a = ap.parse_args()
    at = (lambda n: '127.0.0.%d' % n) if a.spread else (lambda n: a.host)
    make_frames()
    if a.samples:
        os.makedirs(a.samples, exist_ok=True)
        for name, data in (('cube.gcode', sample_cube()), ('vase.gcode', sample_vase()), ('small.gcode', sample_cube(12, 3))):
            open(os.path.join(a.samples, name), 'wb').write(data)
    if a.moonraker:
        Control.printers['moonraker'] = P = Printer('moonraker', a.duration, a.moonraker_key)
        serve(Moonraker, a.moonraker, P, host=at(1), name=a.name)
    if a.octoprint:
        Control.printers['octoprint'] = P = Printer('octoprint', a.duration, a.key)
        serve(OctoPrint, a.octoprint, P, host=at(2))
    if a.prusalink:
        Control.printers['prusalink'] = P = Printer('prusalink', a.duration, a.key)
        P.camera = False  # most have none; tests switch one on
        serve(PrusaLink, a.prusalink, P, host=at(3), apikey=not a.digest_only, raw=a.prusa_raw)
    if a.sdcp:
        Control.printers['sdcp'] = P = Printer('sdcp', a.duration)
        if a.resin:
            P.files = {'tower.ctb': os.urandom(4096), 'rook.goo': os.urandom(2048)}
            P.times, P.dirs = {'tower.ctb': int(time.time()) - 100, 'rook.goo': int(time.time()) - 5000}, set()
        cls = serve(Sdcp, a.sdcp, P, host=at(4), fdm=not a.resin, model='Saturn 4 Ultra' if a.resin else 'Centauri Carbon', bare=a.bare_names)
        threading.Thread(target=udp_discovery, args=(P, cls, at(4)), daemon=True).start()
    if a.control:
        serve(Control, a.control)
    print('ready', flush=True)
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        pass


if __name__ == '__main__':
    main()
