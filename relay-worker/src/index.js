// Fleet relay: pipes WebSockets between a Fleet Agent and the Fleet app so remote access needs no setup.
//
//   agent control  wss://relay/a/<id>            the agent keeps this open and waits
//   app            wss://relay/c/<id>            the relay tells the agent a session id for it
//   agent data     wss://relay/a/<id>/<session>  the agent answers with this; the relay pipes it to the app
//
// <id> is a hash of the pairing key, so only holders of the key can address a machine. The app and the agent run
// an end-to-end encrypted handshake (Noise, keyed with the pairing key) over the pipe, so this relay only ever sees
// ciphertext and could not read or alter anything even if it wanted to. It stores nothing.

const PATH = /^\/(a|c)\/([0-9a-f]{32})(?:\/([0-9a-f]{16}))?$/;
const MAX_MESSAGE = 4 * 1024 * 1024; // bytes; the largest legitimate message is a screen picture or a file chunk
const MAX_PENDING = 2 * 1024 * 1024; // bytes an app may send before the agent's data socket arrives

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (url.pathname === '/' || url.pathname === '/health') {
      return new Response('Fleet relay is running.\n', { headers: { 'content-type': 'text/plain' } });
    }
    const m = url.pathname.match(PATH);
    if (!m || (m[1] === 'c' && m[3])) return new Response('Not found', { status: 404 });
    if (req.headers.get('Upgrade') !== 'websocket') return new Response('Expected a WebSocket', { status: 426 });
    return env.ROOM.get(env.ROOM.idFromName(m[2])).fetch(req);
  },
};

const hex = (n) => Array.from(crypto.getRandomValues(new Uint8Array(n)), (b) => b.toString(16).padStart(2, '0')).join('');
const goodCode = (c) => (c >= 1000 && c < 5000 && c !== 1004 && c !== 1005 && c !== 1006 && c !== 1015 ? c : 1000);

// One room per machine id.
export class Room {
  constructor(state) {
    this.state = state;
    this.pending = new Map(); // session -> messages the app sent before the agent connected
    state.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  async fetch(req) {
    const m = new URL(req.url).pathname.match(PATH);
    const pair = new WebSocketPair();
    const [client, server] = [pair[0], pair[1]];
    const ctl = () => this.state.getWebSockets('ctl');

    if (m[1] === 'a' && !m[3]) {
      for (const w of ctl()) {
        try { w.close(1000, 'replaced by a newer connection'); } catch {}
      }
      this.state.acceptWebSocket(server, ['ctl']);
    } else if (m[1] === 'a') {
      this.state.acceptWebSocket(server, ['d:' + m[3]]);
      for (const msg of this.pending.get(m[3])?.msgs || []) server.send(msg);
      this.pending.delete(m[3]);
    } else {
      const sid = hex(8);
      const agent = ctl()[0];
      this.state.acceptWebSocket(server, ['c:' + sid]);
      if (!agent) {
        server.close(1013, 'That machine is offline');
      } else {
        agent.send(JSON.stringify({ s: sid }));
      }
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  webSocketMessage(ws, msg) {
    const tag = this.state.getTags(ws)[0] || '';
    if (tag === 'ctl') return;
    const size = typeof msg === 'string' ? msg.length : msg.byteLength;
    if (size > MAX_MESSAGE) return ws.close(1009, 'Message too big');
    const sid = tag.slice(2);
    const fromApp = tag[0] === 'c';
    const peer = this.state.getWebSockets((fromApp ? 'd:' : 'c:') + sid)[0];
    if (peer) return peer.send(msg);
    if (fromApp) {
      const q = this.pending.get(sid) || { msgs: [], bytes: 0 };
      q.bytes += size;
      if (q.bytes > MAX_PENDING) return ws.close(1009, 'Too much data before the machine answered');
      q.msgs.push(msg);
      this.pending.set(sid, q);
    }
  }

  drop(ws, code) {
    const tag = this.state.getTags(ws)[0] || '';
    if (tag === 'ctl') return;
    const sid = tag.slice(2);
    this.pending.delete(sid);
    const peer = this.state.getWebSockets((tag[0] === 'c' ? 'd:' : 'c:') + sid)[0];
    if (peer) {
      try { peer.close(goodCode(code), 'The other side closed'); } catch {}
    }
  }

  webSocketClose(ws, code) { this.drop(ws, code); }
  webSocketError(ws) { this.drop(ws, 1011); }
}
