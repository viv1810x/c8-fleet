#!/usr/bin/env python3
"""Pretend 3D printers, for testing Fleet's printer support without a printer.

Six kinds, each on its own port, each "printing" a file over a set time:

  --moonraker PORT   a Klipper printer (Moonraker)
  --octoprint PORT   OctoPrint
  --prusalink PORT   a Prusa printer (PrusaLink, signs in with HTTP Digest or a key)
  --sdcp PORT        an Elegoo printer (SDCP: WebSocket, UDP discovery on 127.0.0.1:3000, uploads in pieces)
  --bambu PORT       a Bambu Lab printer in its local-network mode (MQTT on PORT, storage on PORT+1, camera on
                     PORT+2, all behind TLS; needs the openssl program to make its certificate)
  --creality PORT    a Creality printer with the maker's own software (WebSocket on PORT, files on PORT+1,
                     camera on PORT+2)

  --control PORT     for tests: GET /log (what the printers were told), POST /set (change a printer)
  --duration SECS    how long a print takes (default 60)
  --samples DIR      also write the sample G-code files there (to have something to upload)

These follow the printers' published interfaces as Fleet understands them. They prove that Fleet does
what it means to do; they cannot prove that a real printer agrees. Only standard Python is needed
(and ffmpeg, if the pretend cameras should show a picture).
"""
import argparse, base64, hashlib, io, json, math, os, socket, ssl, struct, subprocess, sys, tempfile, threading, time, traceback, zipfile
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
        self.tokens, self.partial, self.watch = {}, {}, False
        self.tr, self.stuck = None, False  # on the way from one state to another (until when, shown as what); hung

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
            for k in ('state', 'klippy', 'connected', 'allow', 'deny', 'camera', 'key', 'duration', 'watch'):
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


# ---------------------------------------------------------------- Creality

class Creality(H):
    """A Creality printer with the maker's own software. Three ports side by side (a real one has 9999, 80
    and 8080): the WebSocket that says how the printer is and takes requests, the web server that takes
    and hands out files, the camera. `newer`: the maker's newer system, as on the Hi and the K2 family."""
    base, newer, clients, model, name, mac = 0, False, None, 'K1C', 'K1C-SIM1', 'FCEE28000001'
    ws_send, ws_read = Sdcp.ws_send, Sdcp.ws_read

    def root(self):
        return '/mnt/UDISK/printer_data/gcodes' if self.newer else '/usr/data/printer_data/gcodes'

    def rel(self, path):
        r = self.root() + '/'
        return path[len(r):] if path.startswith(r) else None

    def between(self):
        P = self.P
        return bool(P.tr and time.time() < P.tr[0])

    def status(self):
        P = self.P
        pr = P.progress()
        n, nt, b, bt = P.temps()
        # on the way from one state to another the newer system says which way; the older one says 0
        st = 0 if P.stuck else (P.tr[1] if self.newer else 0) if self.between() else {'printing': 1, 'paused': 5, 'complete': 2, 'cancelled': 4, 'error': 3}.get(P.state, 4)
        total = layers_in(P.files.get(P.path, b'')) if P.path else 0
        out = {'state': st, 'deviceState': 1 if P.busy() or P.stuck or self.between() else 0, 'printFileName': (self.root() + '/' + P.path) if P.path else '',
               'printProgress': int(pr * 100), 'dProgress': int(pr * 100), 'layer': int(pr * total), 'TotalLayer': total,
               'printJobTime': int(P.elapsed()) if P.path else 0, 'printLeftTime': int(max(0, P.duration - P.elapsed())) if P.busy() else 0, 'printStartTime': int(time.time() - P.elapsed()) if P.busy() else 0,
               'nozzleTemp': '%.6f' % n, 'targetNozzleTemp': nt, 'bedTemp0': '%.6f' % b, 'targetBedTemp0': bt, 'maxNozzleTemp': 320, 'maxBedTemp': 120, 'boxTemp': 0,
               'err': {'errcode': 2000 if P.state == 'error' else 0, 'key': 3 if P.state == 'error' else 0}, 'connect': 1, 'tfCard': 1, 'video': 1, 'lightSw': 1, 'withSelfTest': 0,
               'curPosition': 'X:0.00 Y:0.00 Z:0.00', 'hostname': self.name, 'model': self.model,
               'modelVersion': 'printer hw ver:;printer sw ver:;DWIN hw ver:%s;DWIN sw ver:V1.3.3.5;' % self.model}
        if self.newer:
            out['connectionCount'] = len(self.clients)
        return out

    def listing(self):
        P, root = self.P, self.root()
        last = lambda n: n.rsplit('/', 1)[-1]
        if self.newer:
            return {'retGcodeFileInfo2': [{'custom_types': 1, 'type': 8, 'name': last(n), 'path': root + '/' + n, 'file_size': len(d), 'create_time': P.times.get(n, 0), 'timeCost': 600,
                                           'material': 'PLA', 'thumbnail': '/mnt/UDISK/creality/local_gcode/humbnail/%s.png' % last(n)[:-6]} for n, d in P.files.items()]}
        # the older way: one text, the fields separated by ":" and the files by ";"
        one = lambda n, d: '%s:%s:%d:0.200000:%d:3783:/tmp/creality/local_gcode/humbnail/%s.png;' % ('/'.join([root] + n.split('/')[:-1]), last(n), len(d), P.times.get(n, 0), last(n)[:-6])
        return {'retGcodeFileInfo': {'totalNum': len(P.files), 'fileInfo': ''.join(one(n, d) for n, d in P.files.items())}}

    def everyone(self, o):
        for send in list(self.clients):
            try:
                send(o)
            except OSError:
                pass

    def asked(self, p):
        """What the printer does about a request. It does not answer one: what it did shows in how it is."""
        P, op = self.P, p.get('opGcodeFile', '')
        if op.startswith('printprt:'):
            rel = self.rel(op[9:])
            if rel is not None and not P.start(rel):
                P.tr = (time.time() + 0.6, 9) if self.newer else None
                # the older ones hang up once they have taken a job
                return '' if self.newer else 'close'
        elif op.startswith('deleteprt:'):
            rel = self.rel(op[10:])
            if rel is not None:
                P.remove(rel)
            self.everyone(self.listing())
        elif 'pause' in p or 'stop' in p:
            what = 'cancel' if 'stop' in p else 'pause' if p['pause'] else 'resume'
            if self.between() or P.stuck:
                # asked to stop while on its way from one state to another, a real one has been seen to hang,
                # its buttons dead, until it was switched off and on
                if what == 'cancel' and not P.stuck:
                    P.stuck = True
                    P.note('stuck')
            elif P.job(what):
                P.tr = (time.time() + 0.6, {'pause': 6, 'resume': 8, 'cancel': 7}[what])
        return ''

    def websocket(self):
        key = self.headers.get('Sec-WebSocket-Key', '')
        accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
        self.wfile.write(('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: %s\r\n\r\n' % accept).encode())
        self.wfile.flush()
        self.wlock, P = threading.Lock(), self.P
        send = lambda o: self.ws_send(json.dumps(o))
        told, lock, alive, silent = {}, threading.Lock(), [True], [0]

        def whole():
            with lock:
                told.clear()
                told.update(self.status())
                send(dict(told))

        def tick():
            n = 0
            try:
                while alive[0]:
                    time.sleep(0.3)
                    n += 1
                    with lock:
                        now = self.status()
                        part = {k: v for k, v in now.items() if told.get(k) != v}  # only what changed
                        told.update(now)
                        if part:
                            send(part)
                    if n % 10 == 0:
                        # "is anyone there?" It wants the word "ok" back, and hangs up on one that stays silent
                        if silent[0] >= 3:
                            P.note('unanswered')
                            self.ws_send(b'', 8)
                            break
                        silent[0] += 1
                        send({'ModeCode': 'heart_beat', 'msg': int(time.time())})
            except (OSError, ValueError):
                pass

        self.clients.add(send)
        try:
            if self.newer:
                send({'connectionCount': len(self.clients)})
            whole()
            threading.Thread(target=tick, daemon=True).start()
            while True:
                op, data = self.ws_read()
                if op == 8:
                    break
                if op == 9:
                    self.ws_send(data, 10)
                    continue
                if op != 1:
                    continue
                if data == b'ok':
                    silent[0] = 0
                    continue
                try:
                    req = json.loads(data)
                except ValueError:
                    continue
                m, p = req.get('method'), req.get('params') or {}
                if m == 'get':
                    if 'ReqPrinterPara' in p:
                        whole()
                    if 'reqGcodeFile' in p:
                        send(self.listing())
                elif m == 'set' and self.asked(p) == 'close':
                    self.ws_send(b'', 8)
                    break
        finally:
            alive[0] = False
            self.clients.discard(send)

    def route(self, m):
        P, p, port = self.P, self.p, self.server.server_address[1]
        if port == self.base:
            if 'websocket' in self.headers.get('Upgrade', '').lower():
                self.close_connection = True
                return self.websocket()
            return self.out(404)
        if port == self.base + 2:
            return self.webcam() if p == '/' else self.out(404)
        if p == '/info':
            return self.out(200, {'mac': self.mac, 'model': self.model})
        if p.startswith('/upload/') and m == 'POST':
            P.put(p[8:], self.parts()['file'][1])
            self.out(200, {'code': 200})
            return self.everyone(self.listing())  # (every client gets the new list unasked)
        if p.startswith('/downloads/gcode/') and m == 'GET':
            d = P.files.get(p[17:])
            return self.out(200, d, 'application/octet-stream') if d is not None else self.out(404)
        return self.out(404)


# ---------------------------------------------------------------- Bambu Lab

def threemf(gcode, plate=1):
    """A sliced 3MF file: a zip with the G-code of one plate inside."""
    b = io.BytesIO()
    with zipfile.ZipFile(b, 'w', zipfile.ZIP_DEFLATED) as z:
        z.writestr('[Content_Types].xml', '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>')
        z.writestr('3D/3dmodel.model', '<model/>')
        z.writestr('Metadata/plate_%d.gcode' % plate, gcode)
        z.writestr('Metadata/plate_%d.png' % plate, b'')
    return b.getvalue()


def unsliced():
    """A 3MF file as a slicer saves a project: the model, but no plate sliced."""
    b = io.BytesIO()
    with zipfile.ZipFile(b, 'w', zipfile.ZIP_DEFLATED) as z:
        z.writestr('[Content_Types].xml', '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>')
        z.writestr('3D/3dmodel.model', '<model/>')
        z.writestr('Metadata/model_settings.config', '<config/>')
    return b.getvalue()


def _der(tag, content):
    n = len(content)
    if n < 128:
        return bytes([tag, n]) + content
    lb = n.to_bytes((n.bit_length() + 7) // 8, 'big')
    return bytes([tag, 0x80 | len(lb)]) + lb + content


def bambu_cert(serial):
    """A certificate like these printers show: of the first kind (no version, no extensions), an RSA key,
    named after the serial number, issued by "BBL CA". Returns (certificate file, key file)."""
    d = tempfile.mkdtemp(prefix='printer-sim-cert-')
    run = lambda *a, **k: subprocess.run(a, check=True, capture_output=True, timeout=60, **k)
    run('openssl', 'genrsa', '-out', d + '/ca.key', '2048')
    run('openssl', 'genrsa', '-out', d + '/leaf.key', '2048')
    spki = run('openssl', 'pkey', '-in', d + '/leaf.key', '-pubout', '-outform', 'DER').stdout
    name = lambda pairs: _der(0x30, b''.join(_der(0x31, _der(0x30, _der(0x06, oid) + _der(0x0C, text.encode()))) for oid, text in pairs))
    alg = _der(0x30, _der(0x06, bytes.fromhex('2a864886f70d01010b')) + _der(0x05, b''))
    tbs = _der(0x30, _der(0x02, os.urandom(8).replace(b'\x00', b'\x01')[:7].rjust(8, b'\x01')) + alg + name([(b'\x55\x04\x0a', 'BBL Technologies Co., Ltd'), (b'\x55\x04\x03', 'BBL CA')]) +
               _der(0x30, _der(0x17, b'250101000000Z') + _der(0x17, b'450101000000Z')) + name([(b'\x55\x04\x03', serial)]) + spki)
    sig = run('openssl', 'dgst', '-sha256', '-sign', d + '/ca.key', input=tbs).stdout
    cert = _der(0x30, tbs + alg + _der(0x03, b'\x00' + sig))
    b64 = base64.b64encode(cert).decode()
    open(d + '/leaf.pem', 'w').write('-----BEGIN CERTIFICATE-----\n' + ''.join(b64[i:i + 64] + '\n' for i in range(0, len(b64), 64)) + '-----END CERTIFICATE-----\n')
    return d + '/leaf.pem', d + '/leaf.key'


class Bambu:
    """One pretend Bambu Lab printer: how it is (MQTT), its storage (FTP) and its camera, on three ports side
    by side (a real one has 8883, 990 and 6000), all behind TLS, all with the access code as the password."""

    def __init__(self, P, host, port, serial, x1=False, ssdp=0, name='Sim P1S', newer=False):
        self.P, self.host, self.port, self.serial, self.x1, self.name, self.newer = P, host, port, serial, x1, name, newer
        self.task, self.gfile = '', ''
        cert, key = bambu_cert(serial)
        self.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ctx.load_cert_chain(cert, key)
        self.ctx.maximum_version = ssl.TLSVersion.TLSv1_2
        for i, fn in enumerate((self.mqtt, self.ftp, self.cam)):
            if i == 2 and x1:
                continue  # that family sends video elsewhere; nothing listens here
            srv = socket.socket()
            srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            srv.bind((host, port + i))
            srv.listen(16)
            threading.Thread(target=self.accept, args=(srv, fn), daemon=True).start()
        if ssdp:
            threading.Thread(target=self.announce, args=(('127.0.0.1', ssdp),), daemon=True).start()

    def accept(self, srv, fn):
        while True:
            c, _ = srv.accept()
            threading.Thread(target=self.guard, args=(c, fn), daemon=True).start()

    def guard(self, c, fn):
        try:
            c.settimeout(120)
            c = self.ctx.wrap_socket(c, server_side=True)
            fn(c)
        except (OSError, EOFError, ValueError):
            pass
        except Exception:
            traceback.print_exc()
        finally:
            try:
                c.close()
            except OSError:
                pass

    def announce(self, to):
        u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        text = ('NOTIFY * HTTP/1.1\r\nHost: 239.255.255.250:1990\r\nServer: UPnP/1.0\r\nLocation: %s:%d\r\nNT: urn:bambulab-com:device:3dprinter:1\r\nNTS: ssdp:alive\r\n'
                'USN: %s\r\nCache-Control: max-age=1800\r\nDevModel.bambu.com: %s\r\nDevName.bambu.com: %s\r\nDevConnect.bambu.com: lan\r\nDevBind.bambu.com: free\r\n\r\n'
                % (self.host, self.port, self.serial, 'BL-P001' if self.x1 else 'C12', self.name)).encode()
        while True:
            try:
                u.sendto(text, to)
            except OSError:
                pass
            time.sleep(0.5)

    def layers(self, path):
        try:
            z = zipfile.ZipFile(io.BytesIO(self.P.files[path]))
            return sum(z.read(n).count(b';LAYER_CHANGE') for n in z.namelist() if n.endswith('.gcode'))
        except (KeyError, zipfile.BadZipFile):
            return 0

    def status(self):
        P = self.P
        pr = P.progress()
        n, nt, b, bt = P.temps()
        st = {'standby': 'IDLE', 'printing': 'RUNNING', 'paused': 'PAUSE', 'complete': 'FINISH', 'cancelled': 'FAILED', 'error': 'FAILED'}.get(P.state, 'IDLE')
        total, active = (self.layers(P.path) if P.path else 0), P.busy()
        return {'command': 'push_status', 'sequence_id': str(int(time.time() * 10) % 100000), 'gcode_state': st,
                'mc_percent': int(pr * 100) if P.path else 0, 'mc_remaining_time': int(round((P.duration - P.elapsed()) / 60)) if active else 0,
                'layer_num': int(pr * total), 'total_layer_num': total, 'stg_cur': 0 if st == 'RUNNING' else 16 if st == 'PAUSE' else 255,
                'nozzle_temper': round(n, 1), 'nozzle_target_temper': nt, 'bed_temper': round(b, 1), 'bed_target_temper': bt, 'chamber_temper': 34 if self.x1 else 5,
                'subtask_name': self.task if P.path else '', 'gcode_file': self.gfile if P.path else '', 'print_error': {'cancelled': 0x0300400C, 'error': 0x05004003}.get(P.state, 0),
                'gcode_start_time': str(int(time.time() - P.elapsed())) if active else '0', 'print_type': 'local' if P.path else 'idle',
                'ipcam': dict({'ipcam_dev': '1', 'ipcam_record': 'enable'}, **({'rtsp_url': 'rtsps://%s:322/streaming/live/1' % self.host} if self.x1 else {})),
                'fun': '3EC1AFFF9CFF' if P.watch is True else '3EC18FFF9CFF', 'ams': {'ams': [], 'version': 3}, 'wifi_signal': '-45dBm', 'sdcard': True, 'hms': []}

    def request(self, msg):
        """What the printer answers to one request: a list of reports."""
        P = self.P
        if (msg.get('pushing') or {}).get('command') == 'pushall':
            return [{'print': self.status()}]
        if (msg.get('info') or {}).get('command') == 'get_version':
            return [{'info': {'command': 'get_version', 'sequence_id': msg['info'].get('sequence_id', '0'), 'module': [
                {'name': 'ota', 'project_name': 'N7' if self.newer else 'C12', 'sw_ver': '01.08.02.00', 'hw_ver': 'OTA', 'sn': self.serial, 'product_name': 'Bambu Lab P2S' if self.newer else 'Bambu Lab X1 Carbon' if self.x1 else 'Bambu Lab P1S'},
                {'name': 'esp32', 'project_name': 'C12', 'sw_ver': '01.11.33.47', 'hw_ver': 'AP04', 'sn': self.serial}]}}]
        pr = msg.get('print')
        if not isinstance(pr, dict):
            return []
        cmd, out = pr.get('command'), dict(pr)
        if cmd not in ('pause', 'resume', 'stop', 'project_file', 'gcode_file'):
            return []
        if P.watch:  # as newer firmware does outside "Developer Mode"
            out.update(result='failed', reason='mqtt message verify failed', err_code=84033543)
            return [{'print': out}]
        ok, why = False, ''
        if cmd in ('pause', 'resume', 'stop'):
            ok = P.job({'stop': 'cancel'}.get(cmd, cmd))
        elif cmd == 'project_file':
            # (this family is told where the file is on its memory card; newer ones, where it was sent to)
            url, card = pr.get('url', ''), 'file:///sdcard/'
            path = url[len(card):] if url.startswith(card) and not self.newer else url[len('ftp:///'):] if url.startswith('ftp:///') and self.newer else None
            data = P.files.get(path)
            if path is None:
                why = 'unsupported url'
            elif data is None:
                why = 'file not found'
            elif pr.get('param') not in zipfile.ZipFile(io.BytesIO(data)).namelist():
                why = 'no such plate in the file'
            else:
                why = P.start(path)
                ok = not why
                if ok:
                    self.task = pr.get('subtask_name', '')
                    self.gfile = '/data/' + pr['param'] if self.x1 else path.rsplit('/', 1)[-1]
        out.update(result='success' if ok else 'fail', reason=why)
        return [{'print': out}]

    def mqtt(self, s):
        P, lock = self.P, threading.Lock()

        def recv(n):
            b = b''
            while len(b) < n:
                d = s.recv(n - len(b))
                if not d:
                    raise EOFError
                b += d
            return b

        def packet():
            first, n, shift = recv(1)[0], 0, 0
            while True:
                b = recv(1)[0]
                n |= (b & 127) << shift
                shift += 7
                if not b & 128:
                    return first, recv(n)

        def send(first, body):
            n, ln = len(body), b''
            while True:
                b, n = n % 128, n // 128
                ln += bytes([b | 128 if n else b])
                if not n:
                    break
            with lock:
                s.sendall(bytes([first]) + ln + body)

        def text(b, i):
            n = struct.unpack('>H', b[i:i + 2])[0]
            return b[i + 2:i + 2 + n].decode('utf-8', 'replace'), i + 2 + n

        first, body = packet()
        if first >> 4 != 1:
            return
        _, i = text(body, 0)
        flags = body[i + 1]
        _, i = text(body, i + 4)
        user = pw = ''
        if flags & 0x80:
            user, i = text(body, i)
        if flags & 0x40:
            pw, i = text(body, i)
        if user != 'bblp' or pw != P.key:
            return send(0x20, b'\x00\x05')
        send(0x20, b'\x00\x00')
        topic = 'device/%s/report' % self.serial
        told = {'on': False, 'last': {}}
        report = lambda o: send(0x30, struct.pack('>H', len(topic)) + topic.encode() + json.dumps(o).encode())

        def tick():
            try:
                while True:
                    time.sleep(0.4)
                    if not told['on']:
                        continue
                    now = self.status()
                    if self.x1:
                        report({'print': now})
                        continue
                    # this family only says what changed since the last time; all of it only when asked
                    part = {k: v for k, v in now.items() if told['last'].get(k) != v or k == 'command'}
                    told['last'] = now
                    if len(part) > 2:
                        report({'print': part})
            except (OSError, ValueError):
                pass
        threading.Thread(target=tick, daemon=True).start()
        while True:
            first, body = packet()
            kind = first >> 4
            if kind == 8:
                want, _ = text(body, 2)
                # (no "+": some of these printers refuse it, and Fleet has to cope)
                ok = want in (topic, '#')
                send(0x90, body[:2] + (b'\x00' if ok else b'\x80'))
                if ok:
                    told['last'], told['on'] = self.status(), True
            elif kind == 3:
                t, i = text(body, 0)
                if first & 6:
                    send(0x40, body[i:i + 2])
                    i += 2
                if t != 'device/%s/request' % self.serial:
                    continue
                try:
                    msg = json.loads(body[i:])
                except ValueError:
                    continue
                for o in self.request(msg):
                    report(o)
                if 'pushing' in msg:
                    told['last'] = self.status()
            elif kind == 12:
                send(0xD0, b'')
            elif kind == 14:
                return

    def listing(self, d):
        P = self.P
        dirs, files = P.ls(d)
        j = lambda n: (d + '/' + n).strip('/')
        stamp = lambda t: time.strftime('%b %d %H:%M', time.gmtime(t))
        out = ['drwxr-xr-x   2 root  root         0 %s %s' % (stamp(time.time() - 86400), n) for n in dirs]
        out += ['-rw-rw-rw-   1 root  root  %8d %s %s' % (len(P.files[j(n)]), stamp(P.times.get(j(n), 0)), n) for n in files]
        return ''.join(l + '\r\n' for l in out)

    def ftp(self, s):
        P = self.P
        say = lambda t: s.sendall((t + '\r\n').encode())

        def line():
            b = b''
            while not b.endswith(b'\n'):
                d = s.recv(1)
                if not d:
                    raise EOFError
                b += d
            return b.decode('utf-8', 'replace').rstrip('\r\n')

        norm = lambda p: p.strip().strip('/')
        say('220 Sim printer storage')
        user, authed, pasv, rest, private = '', False, None, 0, False
        while True:
            cmd, _, arg = line().partition(' ')
            cmd = cmd.upper()
            if cmd == 'USER':
                user = arg
                say('331 Password, please')
            elif cmd == 'PASS':
                authed = user == 'bblp' and arg == P.key
                say('230 Welcome' if authed else '530 Login incorrect')
            elif cmd == 'QUIT':
                return say('221 Bye')
            elif not authed:
                say('530 Please log in')
            elif cmd == 'PBSZ':
                say('200 PBSZ=0')
            elif cmd == 'PROT':
                private = arg.strip().upper() == 'P'
                say('200 Protection level set')
            elif cmd in ('TYPE', 'NOOP'):
                say('200 OK')
            elif cmd == 'PASV':
                if pasv:
                    pasv.close()
                pasv = socket.socket()
                pasv.bind((self.host, 0))
                pasv.listen(1)
                pasv.settimeout(10)
                p = pasv.getsockname()[1]
                say('227 Entering Passive Mode (%s,%d,%d)' % (self.host.replace('.', ','), p >> 8, p & 255))
            elif cmd == 'SIZE':
                d = P.files.get(norm(arg))
                say('213 %d' % len(d) if d is not None else '550 No such file')
            elif cmd == 'REST':
                rest = int(arg)
                say('350 Restarting at %d' % rest)
            elif cmd == 'DELE':
                say('250 Deleted' if norm(arg) in P.files and not P.remove(norm(arg)) else '550 Cannot delete that')
            elif cmd == 'RMD':
                say('250 Removed' if norm(arg) in P.dirs and not P.remove(norm(arg)) else '550 Cannot remove that')
            elif cmd in ('LIST', 'RETR', 'STOR'):
                p, start, rest = norm(arg), rest, 0
                if not pasv:
                    say('425 Use PASV first')
                    continue
                if (cmd == 'LIST' and p and p not in P.dirs) or (cmd == 'RETR' and p not in P.files) or (cmd == 'STOR' and P.busy() and P.path == p):
                    pasv.close()
                    pasv = None
                    say('550 No such file or folder, or it is in use')
                    continue
                say('150 Here it comes')
                c, _ = pasv.accept()
                pasv.close()
                pasv = None
                c.settimeout(60)
                try:
                    if private:
                        c = self.ctx.wrap_socket(c, server_side=True)
                        if not c.session_reused:
                            # as these printers' storage does: the second connection must continue the first one's session
                            c.close()
                            say('522 SSL connection failed: session reuse required')
                            continue
                    if cmd == 'LIST':
                        c.sendall(self.listing(p).encode())
                    elif cmd == 'RETR':
                        c.sendall(P.files[p][start:])
                    else:
                        buf = bytearray()
                        while True:
                            d = c.recv(65536)  # (a connection cut off without a goodbye raises here: the file is not kept)
                            if not d:
                                break
                            buf += d
                        P.put(p, bytes(buf))
                    if private and cmd != 'STOR':
                        try:
                            c = c.unwrap()
                        except (OSError, ValueError):
                            pass
                    c.close()
                    say('226 Done')
                except (OSError, EOFError):
                    c.close()
                    say('426 Connection closed; transfer aborted')
            else:
                say('502 Not implemented')

    def cam(self, s):
        P, head = self.P, b''
        while len(head) < 80:
            d = s.recv(80 - len(head))
            if not d:
                return
            head += d
        size, kind = struct.unpack('<II', head[:8])
        user, pw = head[16:48].rstrip(b'\0').decode('utf-8', 'replace'), head[48:80].rstrip(b'\0').decode('utf-8', 'replace')
        if (size, kind) != (0x40, 0x3000) or user != 'bblp' or pw != P.key:
            return
        while P.camera and FRAMES:
            f = frame()
            s.sendall(struct.pack('<IIII', len(f), 0, 1, 0) + f)
            time.sleep(0.25)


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
    for k in ('moonraker', 'octoprint', 'prusalink', 'sdcp', 'bambu', 'creality', 'control'):
        ap.add_argument('--' + k, type=int, default=0, metavar='PORT')
    ap.add_argument('--duration', type=float, default=60)
    ap.add_argument('--key', default='sim-key', help='the key or password OctoPrint and PrusaLink ask for')
    ap.add_argument('--moonraker-key', default='', help='make the Klipper printer ask for this key')
    ap.add_argument('--digest-only', action='store_true', help='PrusaLink: take the password only by Digest, not as a key')
    ap.add_argument('--resin', action='store_true', help='SDCP: be a resin printer (Saturn) instead of a Centauri Carbon')
    ap.add_argument('--prusa-raw', action='store_true', help='PrusaLink: hand files out the way PrusaLink on a Raspberry Pi does')
    ap.add_argument('--bare-names', action='store_true', help='SDCP: want file names without their folder when starting')
    ap.add_argument('--bambu-x1', action='store_true', help='Bambu Lab: be of the X1 family (whole reports each time, jobs named by their plate, a video camera)')
    ap.add_argument('--bambu-newer', action='store_true', help='Bambu Lab: with --bambu-x1, be one of the models after it (P2S): the same, but told differently where a file is')
    ap.add_argument('--bambu-serial', default='01P00A0SIM00001', help='Bambu Lab: the serial number')
    ap.add_argument('--bambu-ssdp', type=int, default=0, metavar='PORT', help='Bambu Lab: announce the printer to this UDP port on 127.0.0.1 (real ones broadcast to 2021)')
    ap.add_argument('--creality-os', action='store_true', help='Creality: run the maker\'s newer system (the Hi, the K2 family): another list of files, another folder, more states')
    ap.add_argument('--samples', default='', metavar='DIR')
    ap.add_argument('--spread', action='store_true', help='one address each, as on a real network: Klipper 127.0.0.1, OctoPrint 127.0.0.2, Prusa 127.0.0.3, Elegoo 127.0.0.4, Bambu Lab 127.0.0.6, Creality 127.0.0.7')
    ap.add_argument('--host', default='127.0.0.1', help='the address to listen on (without --spread)')
    ap.add_argument('--name', default='klipper-sim', help='what the Klipper printer calls itself')
    a = ap.parse_args()
    at = (lambda n: '127.0.0.%d' % n) if a.spread else (lambda n: a.host)
    make_frames()
    if a.samples:
        os.makedirs(a.samples, exist_ok=True)
        for name, data in (('cube.gcode', sample_cube()), ('vase.gcode', sample_vase()), ('small.gcode', sample_cube(12, 3)),
                           ('small.gcode.3mf', threemf(sample_cube(12, 3))), ('second-plate.gcode.3mf', threemf(sample_cube(12, 3), 2)),
                           ('unsliced.3mf', unsliced())):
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
    if a.bambu:
        Control.printers['bambu'] = P = Printer('bambu', a.duration, a.key)
        # these print zipped files with the G-code inside
        P.files = {n + '.3mf': threemf(d) for n, d in P.files.items()}
        P.times = {n + '.3mf': t for n, t in P.times.items()}
        try:
            Bambu(P, at(6), a.bambu, a.bambu_serial, x1=a.bambu_x1, ssdp=a.bambu_ssdp, name='Sim P2S' if a.bambu_newer else 'Sim X1' if a.bambu_x1 else 'Sim P1S', newer=a.bambu_newer)
        except (OSError, subprocess.SubprocessError) as e:
            print('no Bambu Lab printer (its certificate could not be made: %s)' % e, file=sys.stderr)
    if a.creality:
        Control.printers['creality'] = P = Printer('creality', a.duration, a.key)
        how = dict(base=a.creality, newer=a.creality_os, clients=set())
        if a.creality_os:
            how.update(model='F018', name='Hi-SIM2', mac='FCEE28000002')
        for i in range(3):
            serve(Creality, a.creality + i, P, host=at(7), **how)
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
