import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { WebSocketServer } from './ws-server.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const PUBLIC_DIR = path.join(__dirname, '..', 'public');
const TURN_CONFIG_PATH = path.join(__dirname, '..', 'turn-config.json');
const PORT = Number(process.env.PORT || 3000);
const HOST = process.env.HOST || '0.0.0.0';

function loadSavedTurnConfig() {
  try {
    if (fs.existsSync(TURN_CONFIG_PATH)) {
      const parsed = JSON.parse(fs.readFileSync(TURN_CONFIG_PATH, 'utf8'));
      if (parsed && typeof parsed === 'object') return parsed;
    }
  } catch {}
  return { provider: 'standard', urls: '', username: '', credential: '', cfKeyId: '', cfApiToken: '' };
}

let cfTurnCache = { iceServers: null, expiresAt: 0, cacheKey: '' };

function saveTurnConfig(cfg) {
  const clean = {
    provider: cfg?.provider === 'cloudflare' ? 'cloudflare' : 'standard',
    urls: String(cfg?.urls || '').trim(),
    username: String(cfg?.username || '').trim(),
    credential: String(cfg?.credential || '').trim(),
    cfKeyId: String(cfg?.cfKeyId || '').trim(),
    cfApiToken: String(cfg?.cfApiToken || '').trim(),
  };
  cfTurnCache = { iceServers: null, expiresAt: 0, cacheKey: '' };
  fs.writeFileSync(TURN_CONFIG_PATH, JSON.stringify(clean, null, 2), 'utf8');
  return clean;
}

function isTurnConfigured(saved) {
  if (process.env.TURN_URL) return true;
  if (saved.provider === 'cloudflare') {
    return Boolean(saved.cfKeyId && saved.cfApiToken);
  }
  return Boolean(saved.urls && saved.username && saved.credential);
}

async function buildIceServers() {
  const iceServers = [
    { urls: 'stun:stun.cloudflare.com:3478' },
    { urls: 'stun:stun.l.google.com:19302' },
  ];

  // 1) Env vars (highest priority)
  if (process.env.TURN_URL) {
    iceServers.push({
      urls: process.env.TURN_URL.split(',').map((u) => u.trim()).filter(Boolean),
      username: process.env.TURN_USERNAME || undefined,
      credential: process.env.TURN_CREDENTIAL || undefined,
    });
  }

  // 2) Saved turn-config.json
  const saved = loadSavedTurnConfig();

  if (saved.provider === 'cloudflare' && saved.cfKeyId && saved.cfApiToken) {
    const cacheKey = `${saved.cfKeyId}:${saved.cfApiToken.slice(-6)}`;
    if (cfTurnCache.iceServers && cfTurnCache.cacheKey === cacheKey && Date.now() < cfTurnCache.expiresAt) {
      return cfTurnCache.iceServers;
    }
    try {
      const resp = await fetch(
        `https://rtc.live.cloudflare.com/v1/turn/keys/${encodeURIComponent(saved.cfKeyId)}/credentials/generate-ice-servers`,
        {
          method: 'POST',
          headers: {
            Authorization: `Bearer ${saved.cfApiToken}`,
            'Content-Type': 'application/json',
          },
          body: JSON.stringify({ ttl: 43200 }),
        }
      );
      if (resp.ok) {
        const data = await resp.json();
        if (Array.isArray(data.iceServers) && data.iceServers.length > 0) {
          // Put UDP URLs strictly ahead of TCP so WebRTC avoids TCP head-of-line stutter!
          const optimized = data.iceServers.map((srv) => {
            if (!Array.isArray(srv.urls)) return srv;
            const udp = srv.urls.filter((u) => u.includes('transport=udp') || u.startsWith('stun:'));
            const tcp = srv.urls.filter((u) => !udp.includes(u));
            return { ...srv, urls: [...udp, ...tcp] };
          });
          cfTurnCache = {
            iceServers: optimized,
            cacheKey,
            expiresAt: Date.now() + 6 * 3600 * 1000, // cache 6h
          };
          return optimized;
        }
      } else {
        console.warn('  [TURN] Falha ao gerar credenciais Cloudflare TURN:', resp.status);
      }
    } catch (err) {
      console.warn('  [TURN] Erro de rede Cloudflare TURN:', err.message);
    }
  }

  if (saved.urls && saved.username && saved.credential) {
    const rawList = saved.urls.split(/[\n,]+/).map((u) => u.trim()).filter(Boolean);
    const udpUrls = [];
    const tcpUrls = [];
    for (let u of rawList) {
      if (!/^(stun|stuns|turn|turns):/i.test(u)) {
        u = `turn:${u}`;
      }
      if (/^turn:[^?]+$/i.test(u)) {
        udpUrls.push(`${u}?transport=udp`);
        tcpUrls.push(`${u}?transport=tcp`);
      } else if (u.includes('transport=tcp') || u.startsWith('turns:')) {
        tcpUrls.push(u);
      } else {
        udpUrls.push(u);
      }
    }
    // Put UDP strictly first as a dedicated entry so ICE strongly prefers UDP over TCP!
    if (udpUrls.length > 0) {
      iceServers.push({
        urls: Array.from(new Set(udpUrls)),
        username: saved.username,
        credential: saved.credential,
      });
    }
    if (tcpUrls.length > 0) {
      iceServers.push({
        urls: Array.from(new Set(tcpUrls)),
        username: saved.username,
        credential: saved.credential,
      });
    }
  }

  return iceServers;
}

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.webp': 'image/webp',
};

// rooms: Map<roomId, Map<peerId, Peer>>
const rooms = new Map();

function sanitizeRoomId(raw) {
  const cleaned = String(raw || '')
    .toLowerCase()
    .replace(/[^a-z0-9_-]/g, '')
    .slice(0, 32);
  return cleaned || 'sala-principal';
}

function sanitizeName(raw) {
  const cleaned = String(raw || '').trim().replace(/\s+/g, ' ').slice(0, 28);
  return cleaned || 'Convidado';
}

function getRoomPeersSummary(room) {
  const list = [];
  for (const peer of room.values()) {
    list.push({
      id: peer.id,
      name: peer.name,
      device: peer.device,
      isStreaming: peer.isStreaming,
      streamMeta: peer.streamMeta,
      joinedAt: peer.joinedAt,
    });
  }
  return list;
}

function broadcastRoom(room, payload, excludeId = null) {
  const json = JSON.stringify(payload);
  for (const peer of room.values()) {
    if (peer.id !== excludeId) {
      peer.ws.send(json);
    }
  }
}

function sendJson(ws, payload) {
  ws.send(JSON.stringify(payload));
}

function serveStaticFile(req, res) {
  const reqUrl = new URL(req.url || '/', `http://${req.headers.host || 'localhost'}`);
  let pathname = decodeURIComponent(reqUrl.pathname);

  // Health, ICE config & room info endpoints
  if (pathname === '/api/health') {
    res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
    res.end(JSON.stringify({ ok: true, rooms: rooms.size, uptime: process.uptime() }));
    return;
  }

  if (pathname === '/api/ice-config') {
    const saved = loadSavedTurnConfig();
    const hasCustomTurn = isTurnConfigured(saved);
    buildIceServers()
      .then((iceServers) => {
        res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(JSON.stringify({ iceServers, hasCustomTurn }));
      })
      .catch(() => {
        res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(JSON.stringify({ iceServers: [{ urls: 'stun:stun.cloudflare.com:3478' }], hasCustomTurn: false }));
      });
    return;
  }

  if (pathname === '/api/turn-config') {
    if (req.method === 'GET') {
      const saved = loadSavedTurnConfig();
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(JSON.stringify({
        provider: saved.provider || 'standard',
        urls: saved.urls || '',
        username: saved.username || '',
        cfKeyId: saved.cfKeyId || '',
        hasCredential: Boolean(saved.credential || saved.cfApiToken),
        configured: isTurnConfigured(saved),
      }));
      return;
    }

    if (req.method === 'POST') {
      let body = '';
      req.on('data', (chunk) => {
        body += chunk;
        if (body.length > 16384) req.destroy();
      });
      req.on('end', () => {
        try {
          const parsed = JSON.parse(body || '{}');
          const saved = saveTurnConfig(parsed);
          console.log(`  [TURN] Configuração TURN atualizada (${saved.provider})`);
          res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
          res.end(JSON.stringify({ ok: true, configured: isTurnConfigured(saved) }));
        } catch {
          res.writeHead(400, { 'Content-Type': 'application/json; charset=utf-8' });
          res.end(JSON.stringify({ ok: false, error: 'JSON inválido' }));
        }
      });
      return;
    }
  }

  if (pathname === '/api/rooms') {
    const summary = [];
    for (const [id, room] of rooms.entries()) {
      let liveCount = 0;
      for (const peer of room.values()) {
        if (peer.isStreaming) liveCount++;
      }
      summary.push({ id, users: room.size, liveCount });
    }
    res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
    res.end(JSON.stringify({ rooms: summary }));
    return;
  }

  // SPA routes: /panel serves PC streamer HUD; / and /sala/<id> serve viewer web app
  if (pathname === '/panel' || pathname.startsWith('/panel/')) {
    pathname = '/panel.html';
  } else if (pathname === '/' || pathname.startsWith('/sala/')) {
    pathname = '/index.html';
  }

  const safePath = path.normalize(pathname).replace(/^(\.\.(\/|\\|$))+/, '');
  let filePath = path.join(PUBLIC_DIR, safePath);

  if (!filePath.startsWith(PUBLIC_DIR)) {
    res.writeHead(403);
    res.end('Forbidden');
    return;
  }

  fs.stat(filePath, (err, stats) => {
    if (err || !stats.isFile()) {
      filePath = path.join(PUBLIC_DIR, 'index.html');
    }

    const ext = path.extname(filePath).toLowerCase();
    const contentType = MIME_TYPES[ext] || 'application/octet-stream';

    fs.readFile(filePath, (readErr, data) => {
      if (readErr) {
        res.writeHead(404);
        res.end('Not found');
        return;
      }
      res.writeHead(200, {
        'Content-Type': contentType,
        'Cache-Control': 'no-store, no-cache, must-revalidate',
      });
      res.end(data);
    });
  });
}

const server = http.createServer(serveStaticFile);
const wss = new WebSocketServer(server, { path: '/ws', heartbeatMs: 25000 });

wss.on('connection', (ws) => {
  const peerId = crypto.randomBytes(6).toString('hex');
  let currentRoomId = null;
  let currentPeer = null;

  sendJson(ws, { type: 'welcome', peerId });

  ws.on('message', (raw) => {
    let msg;
    try {
      msg = JSON.parse(raw);
    } catch {
      return;
    }

    switch (msg.type) {
      case 'join': {
        // Leave old room if switching
        if (currentRoomId && rooms.has(currentRoomId)) {
          leaveRoom();
        }

        const roomId = sanitizeRoomId(msg.roomId);
        const name = sanitizeName(msg.name);
        const device = msg.device === 'ios' || msg.device === 'mobile' ? msg.device : 'desktop';

        if (!rooms.has(roomId)) {
          rooms.set(roomId, new Map());
        }
        const room = rooms.get(roomId);

        currentRoomId = roomId;
        currentPeer = {
          id: peerId,
          name,
          device,
          isStreaming: false,
          streamMeta: null,
          joinedAt: Date.now(),
          ws,
        };
        room.set(peerId, currentPeer);
        console.log(`  [SALA #${roomId}] ${name} (${device}) entrou (${room.size} na sala)`);

        sendJson(ws, {
          type: 'room-state',
          roomId,
          selfId: peerId,
          peers: getRoomPeersSummary(room),
        });

        broadcastRoom(
          room,
          {
            type: 'peer-joined',
            peer: {
              id: currentPeer.id,
              name: currentPeer.name,
              device: currentPeer.device,
              isStreaming: false,
              streamMeta: null,
              joinedAt: currentPeer.joinedAt,
            },
          },
          peerId
        );
        break;
      }

      case 'update-name': {
        if (!currentPeer || !currentRoomId) return;
        const room = rooms.get(currentRoomId);
        if (!room) return;
        currentPeer.name = sanitizeName(msg.name);
        broadcastRoom(room, {
          type: 'peer-updated',
          peerId,
          name: currentPeer.name,
        });
        break;
      }

      case 'stream-started': {
        if (!currentPeer || !currentRoomId) return;
        const room = rooms.get(currentRoomId);
        if (!room) return;
        currentPeer.isStreaming = true;
        currentPeer.streamMeta = {
          label: String(msg.meta?.label || 'Tela compartilhada').slice(0, 64),
          resolution: String(msg.meta?.resolution || '1080p').slice(0, 20),
          fps: Number(msg.meta?.fps || 60),
          discordMuted: Boolean(msg.meta?.discordMuted),
          audioSource: String(msg.meta?.audioSource || 'browser').slice(0, 48),
          hasAudio: Boolean(msg.meta?.hasAudio),
        };
        console.log(`  [LIVE] ${currentPeer.name} iniciou stream (${currentPeer.streamMeta.resolution} ${currentPeer.streamMeta.fps}fps, audio=${currentPeer.streamMeta.audioSource})`);
        broadcastRoom(room, {
          type: 'stream-started',
          streamerId: peerId,
          streamerName: currentPeer.name,
          meta: currentPeer.streamMeta,
        });
        break;
      }

      case 'stream-meta-updated': {
        if (!currentPeer || !currentRoomId || !currentPeer.isStreaming) return;
        const room = rooms.get(currentRoomId);
        if (!room) return;
        currentPeer.streamMeta = {
          ...currentPeer.streamMeta,
          label: String(msg.meta?.label ?? currentPeer.streamMeta?.label ?? 'Tela compartilhada').slice(0, 64),
          resolution: String(msg.meta?.resolution ?? currentPeer.streamMeta?.resolution ?? '1080p').slice(0, 20),
          fps: Number(msg.meta?.fps ?? currentPeer.streamMeta?.fps ?? 60),
          discordMuted: Boolean(msg.meta?.discordMuted),
          audioSource: String(msg.meta?.audioSource ?? currentPeer.streamMeta?.audioSource ?? 'browser').slice(0, 48),
          hasAudio: Boolean(msg.meta?.hasAudio),
        };
        broadcastRoom(room, {
          type: 'stream-meta-updated',
          streamerId: peerId,
          meta: currentPeer.streamMeta,
        });
        break;
      }

      case 'stream-stopped': {
        if (!currentPeer || !currentRoomId) return;
        const room = rooms.get(currentRoomId);
        if (!room) return;
        currentPeer.isStreaming = false;
        currentPeer.streamMeta = null;
        broadcastRoom(room, {
          type: 'stream-stopped',
          streamerId: peerId,
        });
        break;
      }

      case 'watch-request': {
        // Viewer asks a specific streamer to send an SDP offer
        if (!currentPeer || !currentRoomId) return;
        const room = rooms.get(currentRoomId);
        const streamer = room?.get(msg.streamerId);
        if (!streamer || !streamer.isStreaming) return;
        console.log(`  [WATCH] ${currentPeer.name} (${currentPeer.device}) pediu stream de ${streamer.name}`);
        sendJson(streamer.ws, {
          type: 'viewer-request',
          viewerId: peerId,
          viewerName: currentPeer.name,
          viewerDevice: currentPeer.device,
        });
        break;
      }

      case 'watch-stop': {
        if (!currentPeer || !currentRoomId) return;
        const room = rooms.get(currentRoomId);
        const streamer = room?.get(msg.streamerId);
        if (!streamer) return;
        sendJson(streamer.ws, {
          type: 'viewer-left',
          viewerId: peerId,
        });
        break;
      }

      case 'signal': {
        // Relay WebRTC SDP / ICE candidate between peers in the same room
        if (!currentPeer || !currentRoomId || !msg.targetId) return;
        const room = rooms.get(currentRoomId);
        const target = room?.get(msg.targetId);
        if (!target) return;

        if (msg.data?.sdp?.type) {
          console.log(`  [SIGNAL] ${currentPeer.name} -> ${target.name} (${msg.data.sdp.type})`);
        }

        sendJson(target.ws, {
          type: 'signal',
          fromId: peerId,
          role: msg.role, // 'streamer' | 'viewer'
          data: msg.data,
        });

        // Fix Chrome mDNS (*.local) host candidates on same Wi-Fi!
        // Chrome hides the PC's real LAN IP behind a random *.local mDNS address when using getDisplayMedia.
        // Android/iPhone often fail to resolve Windows *.local AND routers block NAT hairpinning.
        // If the streamer is running on this PC, also emit a companion candidate with this PC's real LAN IPv4!
        const candStr = msg.data?.candidate?.candidate;
        if (msg.role === 'streamer' && typeof candStr === 'string' && /\.local\s+\d+\s+typ\s+host\b/i.test(candStr)) {
          const lanIps = getPrivateLanIps();
          for (const ip of lanIps) {
            const rewritten = candStr.replace(/[a-z0-9-]+\.local(?=\s+\d+\s+typ\s+host\b)/i, ip);
            if (rewritten !== candStr) {
              sendJson(target.ws, {
                type: 'signal',
                fromId: peerId,
                role: msg.role,
                data: {
                  candidate: {
                    ...msg.data.candidate,
                    candidate: rewritten,
                  },
                },
              });
            }
          }
        }
        break;
      }

      case 'ping': {
        sendJson(ws, { type: 'pong', ts: msg.ts });
        break;
      }
    }
  });

  function leaveRoom() {
    if (!currentRoomId) return;
    const room = rooms.get(currentRoomId);
    if (room) {
      const wasStreaming = currentPeer?.isStreaming;
      room.delete(peerId);
      if (wasStreaming) {
        broadcastRoom(room, { type: 'stream-stopped', streamerId: peerId });
      }
      broadcastRoom(room, { type: 'peer-left', peerId });
      if (room.size === 0) {
        rooms.delete(currentRoomId);
      }
    }
    currentRoomId = null;
    currentPeer = null;
  }

  ws.on('close', leaveRoom);
  ws.on('error', leaveRoom);
});

function getPrivateLanIps() {
  const nets = os.networkInterfaces();
  const ips = [];
  for (const name of Object.keys(nets)) {
    // Skip common virtual/VPN adapters (Radmin, Hamachi, Tailscale, WSL, Docker, VirtualBox)
    if (/radmin|hamachi|vpn|wsl|vethernet|virtual|vmware|vbox|docker|loopback|tailscale|zerotier/i.test(name)) {
      continue;
    }
    for (const net of nets[name] || []) {
      if (net.family === 'IPv4' && !net.internal) {
        // Real RFC1918 private LAN addresses (192.168.x.x, 10.x.x.x, 172.16-31.x.x)
        if (
          net.address.startsWith('192.168.') ||
          net.address.startsWith('10.') ||
          /^172\.(1[6-9]|2\d|3[01])\./.test(net.address)
        ) {
          ips.push(net.address);
        }
      }
    }
  }
  return ips;
}

function getLocalLanIps() {
  const nets = os.networkInterfaces();
  const ips = [];
  for (const name of Object.keys(nets)) {
    for (const net of nets[name] || []) {
      if (net.family === 'IPv4' && !net.internal) {
        ips.push(net.address);
      }
    }
  }
  return ips;
}

server.listen(PORT, HOST, () => {
  console.log('\n==================================================');
  console.log('  DisCAM — Servidor de Compartilhamento de Tela');
  console.log('==================================================');
  console.log(`  Local:   http://localhost:${PORT}`);
  for (const ip of getLocalLanIps()) {
    console.log(`  Rede:    http://${ip}:${PORT}`);
  }
  console.log('  Dica iPhone: Use HTTPS (start-tunnel.bat) para PiP e WebRTC no Safari iOS');
  console.log('==================================================\n');
});
