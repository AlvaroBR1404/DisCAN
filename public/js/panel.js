import { AudioAgentClient } from './audio-agent.js';
import { QUALITY_PRESETS, WebRTCManager } from './webrtc.js';

const el = {
  viewport: document.getElementById('viewport'),
  localVideo: document.getElementById('localVideo'),
  idleOverlay: document.getElementById('idleOverlay'),
  ecoOverlay: document.getElementById('ecoOverlay'),
  resumePreviewBtn: document.getElementById('resumePreviewBtn'),

  nameInput: document.getElementById('nameInput'),
  roomInput: document.getElementById('roomInput'),
  applyRoomBtn: document.getElementById('applyRoomBtn'),
  heroShareBtn: document.getElementById('heroShareBtn'),
  heroCopyLinkBtn: document.getElementById('heroCopyLinkBtn'),
  heroTunnelText: document.getElementById('heroTunnelText'),

  livePill: document.getElementById('livePill'),
  roomLabelBtn: document.getElementById('roomLabelBtn'),
  hudRoomName: document.getElementById('hudRoomName'),
  discordShieldPill: document.getElementById('discordShieldPill'),
  copyTunnelBtn: document.getElementById('copyTunnelBtn'),
  tunnelStatusLabel: document.getElementById('tunnelStatusLabel'),

  turnBtn: document.getElementById('turnBtn'),
  turnDot: document.getElementById('turnDot'),
  membersToggleBtn: document.getElementById('membersToggleBtn'),
  memberCountLabel: document.getElementById('memberCountLabel'),
  membersPopover: document.getElementById('membersPopover'),
  watchingCountTag: document.getElementById('watchingCountTag'),
  membersList: document.getElementById('membersList'),

  audioPopover: document.getElementById('audioPopover'),
  agentStateTag: document.getElementById('agentStateTag'),
  audioOpts: Array.from(document.querySelectorAll('.audio-opt')),
  processPickerRow: document.getElementById('processPickerRow'),
  processSelect: document.getElementById('processSelect'),
  refreshProcessBtn: document.getElementById('refreshProcessBtn'),

  selectScreenBtn: document.getElementById('selectScreenBtn'),
  selectScreenLabel: document.getElementById('selectScreenLabel'),
  discordMuteBtn: document.getElementById('discordMuteBtn'),
  discordMuteLabel: document.getElementById('discordMuteLabel'),
  audioMenuBtn: document.getElementById('audioMenuBtn'),
  streamMuteBtn: document.getElementById('streamMuteBtn'),
  streamMuteLabel: document.getElementById('streamMuteLabel'),
  meterBar: document.getElementById('meterBar'),
  qualitySelect: document.getElementById('qualitySelect'),
  hintSelect: document.getElementById('hintSelect'),
  ecoToggleBtn: document.getElementById('ecoToggleBtn'),
  stopStreamBtn: document.getElementById('stopStreamBtn'),

  turnModal: document.getElementById('turnModal'),
  turnForm: document.getElementById('turnForm'),
  turnProvider: document.getElementById('turnProvider'),
  cfFields: document.getElementById('cfFields'),
  cfKeyId: document.getElementById('cfKeyId'),
  cfToken: document.getElementById('cfToken'),
  stdFields: document.getElementById('stdFields'),
  turnUrls: document.getElementById('turnUrls'),
  turnUser: document.getElementById('turnUser'),
  turnPass: document.getElementById('turnPass'),
  turnMsg: document.getElementById('turnMsg'),
  closeTurnBtn: document.getElementById('closeTurnBtn'),

  toastArea: document.getElementById('toastArea'),
};

const state = {
  ws: null,
  selfId: null,
  name: localStorage.getItem('discam_name') || 'Alvaro',
  roomId: localStorage.getItem('discam_room') || 'sala-principal',
  peers: new Map(),
  isStreaming: false,
  localStream: null,
  browserAudioTrack: null,
  audioMode: 'exclude-discord', // exclude-discord | include-process | browser | off
  selectedPid: 0,
  streamMuted: false,
  ecoMode: false,
  tunnelBaseUrl: '',
  viewerCount: 0,
  idleTimer: null,
};

function toast(msg, kind = '') {
  const div = document.createElement('div');
  div.className = `toast ${kind}`;
  div.textContent = msg;
  el.toastArea.appendChild(div);
  setTimeout(() => div.remove(), 3400);
}

function escapeHtml(s) {
  return String(s || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

function avatarBg(seed) {
  const colors = ['#5865f2', '#23a559', '#eb459e', '#f0b232', '#00a8fc'];
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + seed.charCodeAt(i)) | 0;
  return colors[Math.abs(h) % colors.length];
}

// ===================== Connect directly to Rust WASAPI Engine =====================
const defaultAudioUrl = `ws://${window.location.host}/ws-audio`;
const audioAgent = new AudioAgentClient(
  {
    onStatusChange: (st) => {
      el.agentStateTag.textContent = st.connected
        ? st.discordDetected
          ? 'Discord Filtrado'
          : 'WASAPI Pronto'
        : 'Offline';
      el.agentStateTag.className = `tiny-tag ${st.connected ? 'green' : ''}`;
      syncDiscordUI();
    },
    onAppsUpdated: (apps) => {
      const prev = Number(el.processSelect.value || state.selectedPid || 0);
      el.processSelect.innerHTML = '';
      if (!apps.length) {
        const opt = document.createElement('option');
        opt.value = '0';
        opt.textContent = 'Nenhuma janela encontrada';
        el.processSelect.appendChild(opt);
        return;
      }
      for (const a of apps) {
        const opt = document.createElement('option');
        opt.value = String(a.pid);
        opt.textContent = a.title ? `${a.name} — ${a.title}` : a.name;
        if (a.pid === prev) opt.selected = true;
        el.processSelect.appendChild(opt);
      }
      state.selectedPid = Number(el.processSelect.value || 0);
    },
    onLevel: (lvl) => {
      const pct = Math.min(100, Math.round(Math.sqrt(lvl) * 140));
      el.meterBar.style.width = `${pct}%`;
    },
  },
  defaultAudioUrl
);

async function selectBestAudioEndpoint() {
  try {
    const r = await fetch('/api/health', { cache: 'no-store' });
    const data = await r.json();
    if (data.engine !== 'discam-rust-1.1') {
      audioAgent.wsUrl = `ws://${window.location.hostname || '127.0.0.1'}:47821/ws`;
    }
  } catch {}
  audioAgent.startAutoConnect();
}

// ===================== WebRTC Broadcaster =====================
const rtc = new WebRTCManager(
  (targetId, role, data) => {
    sendWs({ type: 'signal', targetId, role, data });
  },
  {
    onViewerCountChange: (count) => {
      state.viewerCount = count;
      el.watchingCountTag.textContent = `${count} assistindo`;
    },
  }
);

// ===================== Signaling =====================
function sendWs(payload) {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    state.ws.send(JSON.stringify(payload));
  }
}

function connectSignaling() {
  if (state.ws) {
    try { state.ws.close(); } catch {}
  }
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(`${proto}//${window.location.host}/ws`);
  state.ws = ws;

  ws.onopen = () => {
    sendWs({
      type: 'join',
      roomId: state.roomId,
      name: state.name,
      device: 'desktop',
    });
  };

  ws.onmessage = (ev) => {
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }

    switch (msg.type) {
      case 'welcome':
        state.selfId = msg.peerId;
        break;
      case 'room-state':
        state.selfId = msg.selfId;
        state.roomId = msg.roomId;
        state.peers.clear();
        for (const p of msg.peers) state.peers.set(p.id, p);
        el.hudRoomName.textContent = state.roomId;
        renderMembers();
        break;
      case 'peer-joined':
        state.peers.set(msg.peer.id, msg.peer);
        renderMembers();
        toast(`${msg.peer.name} entrou na sala`, 'ok');
        break;
      case 'peer-left':
        state.peers.delete(msg.peerId);
        rtc.removeViewer(msg.peerId);
        renderMembers();
        break;
      case 'stream-started':
      case 'stream-meta-updated': {
        const p = state.peers.get(msg.streamerId);
        if (p) {
          p.isStreaming = true;
          p.streamMeta = msg.meta;
          renderMembers();
        }
        break;
      }
      case 'stream-stopped': {
        const p = state.peers.get(msg.streamerId);
        if (p) {
          p.isStreaming = false;
          p.streamMeta = null;
          renderMembers();
        }
        break;
      }
      case 'viewer-request':
        if (state.isStreaming) {
          rtc.handleViewerRequest(msg.viewerId, msg.viewerDevice);
        }
        break;
      case 'viewer-left':
        rtc.removeViewer(msg.viewerId);
        break;
      case 'signal':
        rtc.handleSignal(msg.fromId, msg.role, msg.data);
        break;
    }
  };

  ws.onclose = () => {
    setTimeout(connectSignaling, 2000);
  };
}

function renderMembers() {
  const list = Array.from(state.peers.values());
  el.memberCountLabel.textContent = String(list.length);
  el.membersList.innerHTML = '';

  for (const p of list) {
    const isSelf = p.id === state.selfId;
    const dev = p.device === 'ios' ? 'iPhone' : p.device === 'mobile' ? 'Celular' : 'PC';
    const row = document.createElement('div');
    row.className = 'member-item';
    row.innerHTML = `
      <div class="member-left">
        <div class="m-avatar" style="background:${avatarBg(p.name)}">${escapeHtml((p.name || '?')[0].toUpperCase())}</div>
        <span class="m-name">${escapeHtml(p.name)}${isSelf ? ' (Você)' : ''}</span>
      </div>
      <span class="m-badge ${p.isStreaming ? 'live' : ''}">${p.isStreaming ? 'AO VIVO' : dev}</span>
    `;
    el.membersList.appendChild(row);
  }
}

// ===================== Screen Sharing + Discord Audio Filter =====================
function currentAudioMeta() {
  if (state.audioMode === 'off' || state.streamMuted) {
    return { discordMuted: true, audioSource: 'off', hasAudio: false };
  }
  if (state.audioMode === 'browser') {
    const surf = state.localStream?.getVideoTracks()[0]?.getSettings?.()?.displaySurface;
    return { discordMuted: surf === 'browser', audioSource: 'browser', hasAudio: Boolean(state.browserAudioTrack) };
  }
  if (audioAgent.connected) {
    return { discordMuted: true, audioSource: state.audioMode, hasAudio: true };
  }
  return { discordMuted: false, audioSource: 'browser', hasAudio: Boolean(state.browserAudioTrack) };
}

function broadcastMetaUpdate() {
  if (!state.isStreaming) return;
  const preset = QUALITY_PRESETS[el.qualitySelect.value] || QUALITY_PRESETS['720p60'];
  sendWs({
    type: 'stream-meta-updated',
    meta: {
      label: 'Tela',
      resolution: `${preset.height}p`,
      fps: preset.fps,
      ...currentAudioMeta(),
    },
  });
  syncDiscordUI();
}

async function startOrSwitchScreen() {
  const presetKey = el.qualitySelect.value;
  const preset = QUALITY_PRESETS[presetKey] || QUALITY_PRESETS['720p60'];
  const allowAudio = state.audioMode !== 'off';

  let display;
  try {
    display = await navigator.mediaDevices.getDisplayMedia({
      video: {
        width: { ideal: preset.width, max: preset.width },
        height: { ideal: preset.height, max: preset.height },
        frameRate: { ideal: preset.fps, max: preset.fps },
        cursor: 'always',
      },
      audio: allowAudio
        ? {
            echoCancellation: false,
            noiseSuppression: false,
            autoGainControl: false,
            systemAudio: 'include',
          }
        : false,
    });
  } catch {
    return;
  }

  if (state.localStream) {
    for (const t of state.localStream.getTracks()) t.stop();
  }

  const videoTrack = display.getVideoTracks()[0];
  const surface = videoTrack?.getSettings?.()?.displaySurface || '';
  if (videoTrack) {
    try { videoTrack.contentHint = el.hintSelect.value; } catch {}
    videoTrack.onended = () => stopShare();
  }

  state.browserAudioTrack = display.getAudioTracks()[0] || null;
  state.streamMuted = false;

  const out = new MediaStream();
  if (videoTrack) out.addTrack(videoTrack);

  const preferTabAudio =
    state.audioMode === 'browser' ||
    (surface === 'browser' && Boolean(state.browserAudioTrack) && state.audioMode !== 'include-process');

  const useRustWasapi =
    allowAudio &&
    !preferTabAudio &&
    audioAgent.connected &&
    (state.audioMode === 'exclude-discord' || state.audioMode === 'include-process');

  if (useRustWasapi) {
    if (state.browserAudioTrack) {
      state.browserAudioTrack.stop();
      state.browserAudioTrack = null;
    }
    const agentTrack = await audioAgent.startCapture(state.audioMode, state.selectedPid);
    if (agentTrack) out.addTrack(agentTrack);
  } else if (allowAudio && state.browserAudioTrack) {
    audioAgent.stopCapture();
    out.addTrack(state.browserAudioTrack);
  }

  state.localStream = out;
  state.isStreaming = true;
  await rtc.reloadIceConfig();
  rtc.setLocalStream(out, presetKey);

  // Show 100% full-bleed preview (unless GPU Economy mode is toggled on)
  el.idleOverlay.classList.add('hidden');
  applyPreviewVisibility();

  el.livePill.classList.remove('hidden');
  el.selectScreenLabel.textContent = 'Trocar Tela';
  el.ecoToggleBtn.classList.remove('hidden');
  el.stopStreamBtn.classList.remove('hidden');
  syncDiscordUI();

  sendWs({
    type: 'stream-started',
    meta: {
      label: 'Tela',
      resolution: `${preset.height}p`,
      fps: preset.fps,
      ...currentAudioMeta(),
    },
  });

  for (const [viewerId, entry] of Array.from(rtc.viewerConns.entries())) {
    rtc.handleViewerRequest(viewerId, entry.device);
  }

  toast('Transmissão iniciada em 100% da janela!', 'ok');
}

function stopShare() {
  if (!state.isStreaming) return;
  state.isStreaming = false;

  audioAgent.stopCapture();
  rtc.stopBroadcasting();

  if (state.localStream) {
    for (const t of state.localStream.getTracks()) t.stop();
    state.localStream = null;
  }
  state.browserAudioTrack = null;

  el.localVideo.srcObject = null;
  el.localVideo.classList.add('hidden');
  el.ecoOverlay.classList.add('hidden');
  el.idleOverlay.classList.remove('hidden');
  el.livePill.classList.add('hidden');
  el.selectScreenLabel.textContent = 'Selecionar Tela';
  el.ecoToggleBtn.classList.add('hidden');
  el.stopStreamBtn.classList.add('hidden');
  el.viewport.classList.remove('hud-idle');

  sendWs({ type: 'stream-stopped' });
}

function applyPreviewVisibility() {
  if (!state.isStreaming) return;
  if (state.ecoMode) {
    el.localVideo.pause();
    el.localVideo.srcObject = null;
    el.localVideo.classList.add('hidden');
    el.ecoOverlay.classList.remove('hidden');
    el.ecoToggleBtn.classList.add('green-active');
  } else {
    el.ecoOverlay.classList.add('hidden');
    el.localVideo.classList.remove('hidden');
    el.localVideo.srcObject = state.localStream;
    el.localVideo.play().catch(() => {});
    el.ecoToggleBtn.classList.remove('green-active');
  }
}

async function setAudioMode(mode) {
  state.audioMode = mode;
  for (const opt of el.audioOpts) {
    opt.classList.toggle('active', opt.dataset.mode === mode);
  }
  el.processPickerRow.classList.toggle('hidden', mode !== 'include-process');
  if (mode === 'include-process' && audioAgent.connected) {
    audioAgent.refreshApps();
  }
  syncDiscordUI();

  if (state.isStreaming) {
    if (mode === 'off') {
      audioAgent.stopCapture();
      await rtc.replaceAudioTrack(null);
    } else if (mode === 'browser') {
      audioAgent.stopCapture();
      if (state.browserAudioTrack && state.browserAudioTrack.readyState === 'live') {
        await rtc.replaceAudioTrack(state.browserAudioTrack);
      } else {
        toast('Clique em Trocar Tela e marque "Compartilhar áudio"', 'warn');
      }
    } else if (audioAgent.connected) {
      const track = await audioAgent.startCapture(mode, state.selectedPid);
      if (track) await rtc.replaceAudioTrack(track);
    }
    broadcastMetaUpdate();
  }
}

function syncDiscordUI() {
  const filtered = state.audioMode === 'exclude-discord' || state.audioMode === 'include-process';
  el.discordMuteBtn.classList.toggle('green-active', filtered);
  el.discordShieldPill.classList.toggle('hidden', !filtered);

  if (state.audioMode === 'exclude-discord') {
    el.discordMuteLabel.textContent = 'Discord Mutado';
    el.discordShieldPill.textContent = 'Discord Mutado';
  } else if (state.audioMode === 'include-process') {
    el.discordMuteLabel.textContent = '1 Janela';
    el.discordShieldPill.textContent = 'Só 1 Jogo';
  } else if (state.audioMode === 'browser') {
    el.discordMuteLabel.textContent = 'Áudio Guia';
  } else {
    el.discordMuteLabel.textContent = 'Sem Áudio';
  }
}

// ===================== Cloudflare Tunnel Link Poller =====================
async function pollTunnelUrl() {
  try {
    const res = await fetch('/api/tunnel', { cache: 'no-store' });
    if (res.ok) {
      const data = await res.json();
      if (data.url) {
        state.tunnelBaseUrl = data.url;
        el.tunnelStatusLabel.textContent = 'Copiar Link HTTPS';
        el.heroTunnelText.textContent = 'Copiar Link HTTPS pra Ela';
        return;
      }
      if (data.status === 'missing') {
        el.tunnelStatusLabel.textContent = 'Link Local';
      }
    }
  } catch {}
  setTimeout(pollTunnelUrl, 2500);
}

async function copyInviteForHer() {
  const base = state.tunnelBaseUrl || window.location.origin;
  const link = `${base}/sala/${encodeURIComponent(state.roomId)}`;
  try {
    await navigator.clipboard.writeText(link);
    toast(`Link copiado: ${link}`, 'ok');
  } catch {
    prompt('Envie este link para ela:', link);
  }
}

// ===================== Auto-Hide Floating HUD on Mouse Idle =====================
function resetIdleHud() {
  el.viewport.classList.remove('hud-idle');
  clearTimeout(state.idleTimer);
  if (state.isStreaming && el.audioPopover.classList.contains('hidden')) {
    state.idleTimer = setTimeout(() => {
      if (state.isStreaming) el.viewport.classList.add('hud-idle');
    }, 3500);
  }
}

// ===================== Init Events =====================
function init() {
  el.nameInput.value = state.name;
  el.roomInput.value = state.roomId;
  el.hudRoomName.textContent = state.roomId;

  selectBestAudioEndpoint();
  connectSignaling();
  pollTunnelUrl();

  document.addEventListener('mousemove', resetIdleHud);
  document.addEventListener('keydown', resetIdleHud);

  const saveRoomAndName = () => {
    state.name = el.nameInput.value.trim() || 'Alvaro';
    state.roomId = el.roomInput.value.trim().toLowerCase().replace(/[^a-z0-9_-]/g, '') || 'sala-principal';
    localStorage.setItem('discam_name', state.name);
    localStorage.setItem('discam_room', state.roomId);
    el.hudRoomName.textContent = state.roomId;
    connectSignaling();
    toast(`Conectado na #${state.roomId}`, 'ok');
  };

  el.applyRoomBtn.addEventListener('click', saveRoomAndName);
  el.roomLabelBtn.addEventListener('click', () => {
    const next = prompt('Nome da sala:', state.roomId);
    if (next) {
      el.roomInput.value = next;
      saveRoomAndName();
    }
  });

  el.heroShareBtn.addEventListener('click', startOrSwitchScreen);
  el.selectScreenBtn.addEventListener('click', startOrSwitchScreen);
  el.stopStreamBtn.addEventListener('click', stopShare);

  el.heroCopyLinkBtn.addEventListener('click', copyInviteForHer);
  el.copyTunnelBtn.addEventListener('click', copyInviteForHer);

  el.membersToggleBtn.addEventListener('click', () => {
    const hidden = el.membersPopover.classList.toggle('hidden');
    el.membersToggleBtn.classList.toggle('active', !hidden);
  });

  el.discordMuteBtn.addEventListener('click', () => {
    if (state.audioMode === 'exclude-discord' || state.audioMode === 'include-process') {
      setAudioMode('browser');
    } else {
      setAudioMode('exclude-discord');
    }
  });

  el.audioMenuBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    el.audioPopover.classList.toggle('hidden');
    if (!el.audioPopover.classList.contains('hidden')) {
      audioAgent.refreshApps();
    }
  });

  document.addEventListener('click', (e) => {
    if (!el.audioPopover.contains(e.target) && e.target !== el.audioMenuBtn) {
      el.audioPopover.classList.add('hidden');
    }
  });

  for (const opt of el.audioOpts) {
    opt.addEventListener('click', () => setAudioMode(opt.dataset.mode));
  }

  el.refreshProcessBtn.addEventListener('click', () => audioAgent.refreshApps());
  el.processSelect.addEventListener('change', () => {
    state.selectedPid = Number(el.processSelect.value || 0);
    if (state.isStreaming && state.audioMode === 'include-process' && audioAgent.connected) {
      audioAgent.switchMode('include-process', state.selectedPid);
      toast('Capturando áudio apenas do jogo selecionado!', 'ok');
    }
  });

  el.streamMuteBtn.addEventListener('click', () => {
    state.streamMuted = !state.streamMuted;
    audioAgent.setMuted(state.streamMuted);
    if (state.browserAudioTrack) state.browserAudioTrack.enabled = !state.streamMuted;
    el.streamMuteLabel.textContent = state.streamMuted ? 'Mudo' : 'Som ON';
    el.streamMuteBtn.classList.toggle('danger', state.streamMuted);
    broadcastMetaUpdate();
  });

  el.ecoToggleBtn.addEventListener('click', () => {
    state.ecoMode = !state.ecoMode;
    applyPreviewVisibility();
  });
  el.resumePreviewBtn.addEventListener('click', () => {
    state.ecoMode = false;
    applyPreviewVisibility();
  });

  el.qualitySelect.addEventListener('change', async () => {
    const key = el.qualitySelect.value;
    const preset = QUALITY_PRESETS[key] || QUALITY_PRESETS['720p60'];
    if (!state.isStreaming) return;
    const vt = state.localStream?.getVideoTracks()[0];
    if (vt && vt.applyConstraints) {
      try {
        await vt.applyConstraints({
          width: { ideal: preset.width, max: preset.width },
          height: { ideal: preset.height, max: preset.height },
          frameRate: { ideal: preset.fps, max: preset.fps },
        });
      } catch {}
    }
    await rtc.updatePreset(key);
    broadcastMetaUpdate();
    toast(`Qualidade: ${preset.label}`);
  });

  el.hintSelect.addEventListener('change', () => {
    const vt = state.localStream?.getVideoTracks()[0];
    if (vt) {
      try { vt.contentHint = el.hintSelect.value; } catch {}
    }
  });

  // TURN Modal
  const syncTurnUI = () => {
    const isCf = el.turnProvider.value === 'cloudflare';
    el.cfFields.classList.toggle('hidden', !isCf);
    el.stdFields.classList.toggle('hidden', isCf);
  };
  el.turnProvider.addEventListener('change', syncTurnUI);

  async function loadTurnStatus() {
    try {
      const r = await fetch('/api/turn-config', { cache: 'no-store' });
      if (!r.ok) return;
      const cfg = await r.json();
      el.turnDot.className = `dot ${cfg.configured ? 'online' : 'offline'}`;
      el.turnProvider.value = cfg.provider || 'standard';
      if (cfg.urls) el.turnUrls.value = cfg.urls;
      if (cfg.username) el.turnUser.value = cfg.username;
      if (cfg.cfKeyId) el.cfKeyId.value = cfg.cfKeyId;
      syncTurnUI();
    } catch {}
  }
  loadTurnStatus();

  el.turnBtn.addEventListener('click', () => {
    el.turnMsg.textContent = '';
    syncTurnUI();
    el.turnModal.classList.remove('hidden');
  });
  el.closeTurnBtn.addEventListener('click', () => el.turnModal.classList.add('hidden'));

  el.turnForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    el.turnMsg.textContent = 'Salvando e testando...';
    try {
      await fetch('/api/turn-config', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          provider: el.turnProvider.value,
          urls: el.turnUrls.value.trim(),
          username: el.turnUser.value.trim(),
          credential: el.turnPass.value.trim(),
          cfKeyId: el.cfKeyId.value.trim(),
          cfApiToken: el.cfToken.value.trim(),
        }),
      });
      await loadTurnStatus();
      const test = await rtc.testTurnRelay(6000);
      el.turnMsg.textContent = test.ok ? `OK: ${test.reason}` : `Aviso: ${test.reason}`;
    } catch (err) {
      el.turnMsg.textContent = `Erro: ${err.message}`;
    }
  });
}

init();
