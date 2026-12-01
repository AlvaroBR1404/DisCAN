import { AudioAgentClient } from './audio-agent.js';
import { PipManager } from './pip.js';
import { QUALITY_PRESETS, WebRTCManager } from './webrtc.js';

// ===================== Device Detection =====================
const isIOS = PipManager.isIOS();
const isMobile = isIOS || /Android|iPhone|iPad|iPod|Mobile/i.test(navigator.userAgent || '');
const canCaptureScreen = Boolean(navigator.mediaDevices && navigator.mediaDevices.getDisplayMedia);

// ===================== DOM References =====================
const el = {
  joinModal: document.getElementById('joinModal'),
  joinForm: document.getElementById('joinForm'),
  nicknameInput: document.getElementById('nicknameInput'),
  roomInput: document.getElementById('roomInput'),
  randomRoomBtn: document.getElementById('randomRoomBtn'),
  iosJoinTip: document.getElementById('iosJoinTip'),

  sidebar: document.getElementById('sidebar'),
  sidebarBackdrop: document.getElementById('sidebarBackdrop'),
  mobileMenuBtn: document.getElementById('mobileMenuBtn'),
  sidebarRoomName: document.getElementById('sidebarRoomName'),
  copyInviteBtn: document.getElementById('copyInviteBtn'),
  railCopyLinkBtn: document.getElementById('railCopyLinkBtn'),
  railSwitchRoomBtn: document.getElementById('railSwitchRoomBtn'),
  topCopyLinkBtn: document.getElementById('topCopyLinkBtn'),
  heroCopyBtn: document.getElementById('heroCopyBtn'),
  editRoomBtn: document.getElementById('editRoomBtn'),

  streamsList: document.getElementById('streamsList'),
  liveCountBadge: document.getElementById('liveCountBadge'),
  peersList: document.getElementById('peersList'),
  peerCountBadge: document.getElementById('peerCountBadge'),
  selfAvatar: document.getElementById('selfAvatar'),
  selfNameDisplay: document.getElementById('selfNameDisplay'),
  connectionStateText: document.getElementById('connectionStateText'),

  audioAgentSection: document.getElementById('audioAgentSection'),
  agentStatusDot: document.getElementById('agentStatusDot'),
  agentStatusTitle: document.getElementById('agentStatusTitle'),
  discordStatusPill: document.getElementById('discordStatusPill'),
  agentStatusDesc: document.getElementById('agentStatusDesc'),
  modeChips: Array.from(document.querySelectorAll('.mode-chip')),
  appPickerWrap: document.getElementById('appPickerWrap'),
  appSelect: document.getElementById('appSelect'),
  refreshAppsBtn: document.getElementById('refreshAppsBtn'),

  turnConfigSection: document.getElementById('turnConfigSection'),
  turnStatusDot: document.getElementById('turnStatusDot'),
  turnStatusTitle: document.getElementById('turnStatusTitle'),
  openTurnModalBtn: document.getElementById('openTurnModalBtn'),
  turnModal: document.getElementById('turnModal'),
  turnForm: document.getElementById('turnForm'),
  turnProviderSelect: document.getElementById('turnProviderSelect'),
  cfTurnFields: document.getElementById('cfTurnFields'),
  cfKeyIdInput: document.getElementById('cfKeyIdInput'),
  cfApiTokenInput: document.getElementById('cfApiTokenInput'),
  stdTurnFields: document.getElementById('stdTurnFields'),
  turnUrlsInput: document.getElementById('turnUrlsInput'),
  turnUserInput: document.getElementById('turnUserInput'),
  turnPassInput: document.getElementById('turnPassInput'),
  turnTestResult: document.getElementById('turnTestResult'),
  closeTurnModalBtn: document.getElementById('closeTurnModalBtn'),

  stageLiveBadge: document.getElementById('stageLiveBadge'),
  stageTitle: document.getElementById('stageTitle'),
  stageDiscordBadge: document.getElementById('stageDiscordBadge'),
  stageStats: document.getElementById('stageStats'),
  viewerCountPill: document.getElementById('viewerCountPill'),

  videoContainer: document.getElementById('videoContainer'),
  emptyStage: document.getElementById('emptyStage'),
  emptyStageTitle: document.getElementById('emptyStageTitle'),
  emptyStageSubtitle: document.getElementById('emptyStageSubtitle'),
  heroShareBtn: document.getElementById('heroShareBtn'),
  remoteVideo: document.getElementById('remoteVideo'),
  localPreviewVideo: document.getElementById('localPreviewVideo'),
  unmuteOverlay: document.getElementById('unmuteOverlay'),
  unmuteOverlayBtn: document.getElementById('unmuteOverlayBtn'),
  connectingOverlay: document.getElementById('connectingOverlay'),
  connectingText: document.getElementById('connectingText'),
  retryWatchBtn: document.getElementById('retryWatchBtn'),
  previewBanner: document.getElementById('previewBanner'),
  audioMeterFill: document.getElementById('audioMeterFill'),

  broadcasterControls: document.getElementById('broadcasterControls'),
  shareToggleBtn: document.getElementById('shareToggleBtn'),
  shareToggleLabel: document.getElementById('shareToggleLabel'),
  switchSourceBtn: document.getElementById('switchSourceBtn'),
  quickDiscordMuteBtn: document.getElementById('quickDiscordMuteBtn'),
  quickDiscordMuteLabel: document.getElementById('quickDiscordMuteLabel'),
  muteStreamAudioBtn: document.getElementById('muteStreamAudioBtn'),
  muteStreamAudioIcon: document.getElementById('muteStreamAudioIcon'),
  muteStreamAudioLabel: document.getElementById('muteStreamAudioLabel'),
  qualitySelect: document.getElementById('qualitySelect'),
  contentHintSelect: document.getElementById('contentHintSelect'),

  viewerControls: document.getElementById('viewerControls'),
  pipBtn: document.getElementById('pipBtn'),
  pipBtnLabel: document.getElementById('pipBtnLabel'),
  fullscreenBtn: document.getElementById('fullscreenBtn'),
  viewerMuteBtn: document.getElementById('viewerMuteBtn'),
  viewerMuteIcon: document.getElementById('viewerMuteIcon'),
  volumeSlider: document.getElementById('volumeSlider'),
  boostBtn: document.getElementById('boostBtn'),
  fitModeBtn: document.getElementById('fitModeBtn'),
  fitModeLabel: document.getElementById('fitModeLabel'),
  leaveWatchBtn: document.getElementById('leaveWatchBtn'),

  toastContainer: document.getElementById('toastContainer'),
};

// ===================== App State =====================
const state = {
  ws: null,
  selfId: null,
  roomId: 'sala-principal',
  name: '',
  peers: new Map(), // peerId -> peer summary
  isStreaming: false,
  watchingId: null,
  localScreenStream: null,
  browserAudioTrack: null,
  streamAudioMuted: false,
  selectedAudioMode: 'exclude-discord', // 'exclude-discord' | 'include-process' | 'system' | 'off'
  selectedAppPid: 0,
  viewerCount: 0,
  fitCover: false,
  boostActive: false,
  boostCtx: null,
  boostGain: null,
  boostSourceNode: null,
  watchRetryTimer: null,
  watchRetryCount: 0,
};

// ===================== Helpers =====================
function showToast(message, type = 'info') {
  const toast = document.createElement('div');
  toast.className = `toast ${type}`;
  toast.textContent = message;
  el.toastContainer.appendChild(toast);
  setTimeout(() => {
    toast.style.opacity = '0';
    toast.style.transition = 'opacity 0.25s';
    setTimeout(() => toast.remove(), 260);
  }, 3600);
}

function avatarColor(seed) {
  const palette = ['#fae8ee', '#f3e5f5', '#e8f4f0', '#f9ebe4', '#eef0fa'];
  let hash = 0;
  for (let i = 0; i < seed.length; i++) {
    hash = (hash * 31 + seed.charCodeAt(i)) | 0;
  }
  return palette[Math.abs(hash) % palette.length];
}

function getRoomFromUrl() {
  const match = window.location.pathname.match(/^\/sala\/([a-zA-Z0-9_-]+)/);
  if (match) return match[1].toLowerCase();
  const params = new URLSearchParams(window.location.search);
  return (params.get('sala') || '').toLowerCase().replace(/[^a-z0-9_-]/g, '');
}

function getInviteUrl() {
  return `${window.location.origin}/sala/${encodeURIComponent(state.roomId)}`;
}

async function copyInviteLink() {
  const url = getInviteUrl();
  try {
    await navigator.clipboard.writeText(url);
    showToast(`Link da sala copiado: ${url}`, 'success');
  } catch {
    prompt('Copie o link da sala para enviar no WhatsApp/Discord:', url);
  }
}

function closeMobileSidebar() {
  el.sidebar.classList.remove('open');
  el.sidebarBackdrop.classList.add('hidden');
}

function openMobileSidebar() {
  el.sidebar.classList.add('open');
  el.sidebarBackdrop.classList.remove('hidden');
}

// ===================== PiP Manager =====================
const pipManager = new PipManager(el.remoteVideo, {
  onStateChange: (inPip) => {
    el.pipBtn.classList.toggle('active', inPip);
    el.pipBtnLabel.textContent = inPip ? 'Sair PiP' : 'PiP';
  },
  onInfo: (msg) => showToast(msg, 'warn'),
});

// ===================== Windows Audio Agent =====================
const audioAgent = new AudioAgentClient({
  onStatusChange: (status) => {
    el.agentStatusDot.classList.toggle('online', status.connected);
    el.agentStatusDot.classList.toggle('offline', !status.connected);

    if (status.connected) {
      el.agentStatusTitle.textContent = 'Agente ativo';
      if (status.discordDetected) {
        el.discordStatusPill.textContent = 'Discord filtrado';
        el.discordStatusPill.className = 'mini-pill green';
        el.agentStatusDesc.textContent = 'Vozes do Discord isoladas automaticamente.';
      } else {
        el.discordStatusPill.textContent = 'Pronto';
        el.discordStatusPill.className = 'mini-pill amber';
        el.agentStatusDesc.textContent = 'O Discord será filtrado assim que abrir.';
      }
    } else {
      el.agentStatusTitle.textContent = 'Agente offline';
      el.discordStatusPill.textContent = 'Navegador';
      el.discordStatusPill.className = 'mini-pill neutral';
      el.agentStatusDesc.innerHTML = 'Use <code>localhost:3000</code> com o agente aberto.';
    }

    updateDiscordMuteButtonUI();
  },

  onAppsUpdated: (apps) => {
    const current = Number(el.appSelect.value || state.selectedAppPid || 0);
    el.appSelect.innerHTML = '';
    if (!apps.length) {
      const opt = document.createElement('option');
      opt.value = '0';
      opt.textContent = 'Nenhum app/jogo aberto encontrado';
      el.appSelect.appendChild(opt);
      return;
    }
    for (const app of apps) {
      const opt = document.createElement('option');
      opt.value = String(app.pid);
      opt.textContent = app.title ? `${app.name} — ${app.title}` : app.name;
      if (app.pid === current) opt.selected = true;
      el.appSelect.appendChild(opt);
    }
    state.selectedAppPid = Number(el.appSelect.value || 0);
  },

  onLevel: (level) => {
    const pct = Math.min(100, Math.round(Math.sqrt(level) * 140));
    el.audioMeterFill.style.width = `${pct}%`;
  },

  onCaptureState: (info) => {
    if (info.error) {
      showToast(`Áudio Windows: ${info.error}`, 'warn');
    }
    if (state.isStreaming) {
      sendStreamMetaUpdate();
    }
  },
});

// ===================== WebRTC Manager =====================
function tryPlayRemoteVideo() {
  if (!el.remoteVideo.srcObject) return;
  el.remoteVideo.muted = false;
  el.remoteVideo
    .play()
    .then(() => {
      el.unmuteOverlay.classList.add('hidden');
      updateViewerMuteUI();
    })
    .catch(() => {
      el.remoteVideo.muted = true;
      el.remoteVideo.play().catch(() => {});
      el.unmuteOverlay.classList.remove('hidden');
      updateViewerMuteUI();
    });
}

function isRemoteVideoPlayingFrames() {
  return (
    Boolean(el.remoteVideo.srcObject) &&
    el.remoteVideo.readyState >= 2 &&
    el.remoteVideo.videoWidth > 0
  );
}

const rtc = new WebRTCManager(
  (targetId, role, data) => {
    sendWs({ type: 'signal', targetId, role, data });
  },
  {
    onRemoteStream: (stream, trackKind) => {
      el.emptyStage.classList.add('hidden');
      el.localPreviewVideo.classList.add('hidden');
      el.previewBanner.classList.add('hidden');
      el.remoteVideo.classList.remove('hidden');

      // Re-bind srcObject if it's a new stream OR if an audio track arrived after video
      // (fixes Chromium/Android bug where late audio tracks produce no sound until srcObject is refreshed)
      if (el.remoteVideo.srcObject !== stream || trackKind === 'audio') {
        el.remoteVideo.srcObject = stream;
      }

      tryPlayRemoteVideo();
    },

    onTrackUnmute: (track, stream) => {
      if (el.remoteVideo.srcObject !== stream) {
        el.remoteVideo.srcObject = stream;
      }
      tryPlayRemoteVideo();
    },

    onViewerDetail: (text) => {
      if (text && !isRemoteVideoPlayingFrames()) {
        el.connectingText.textContent = text;
      }
    },

    onViewerStateChange: (connState) => {
      if (connState === 'connected') {
        clearTimeout(state.watchRetryTimer);
        state.watchRetryCount = 0;
        el.connectingOverlay.classList.add('hidden');
        el.retryWatchBtn.classList.add('hidden');
        tryPlayRemoteVideo();
      } else if (connState === 'connecting') {
        if (!isRemoteVideoPlayingFrames()) {
          el.connectingOverlay.classList.remove('hidden');
        }
      } else if (connState === 'failed' || connState === 'disconnected') {
        if (!isRemoteVideoPlayingFrames()) {
          el.connectingOverlay.classList.remove('hidden');
          el.retryWatchBtn.classList.remove('hidden');
        }
        // Auto-retry once on failure
        if (connState === 'failed' && state.watchingId && state.watchRetryCount < 2) {
          state.watchRetryCount++;
          clearTimeout(state.watchRetryTimer);
          state.watchRetryTimer = setTimeout(() => {
            if (state.watchingId && !isRemoteVideoPlayingFrames()) {
              watchStream(state.watchingId);
            }
          }, 1500);
        }
      }
    },

    onViewerCountChange: (count) => {
      state.viewerCount = count;
      el.viewerCountPill.textContent = `${count} assistindo`;
      el.viewerCountPill.classList.toggle('hidden', !state.isStreaming);
    },

    onStats: (stats) => {
      if (!stats || !stats.height) {
        el.stageStats.classList.add('hidden');
        return;
      }
      const parts = [`${stats.height}p`];
      if (stats.fps) parts.push(`${stats.fps} FPS`);
      if (stats.codec) parts.push(stats.codec);
      if (stats.route) parts.push(stats.route);
      if (stats.rttMs !== null) parts.push(`${stats.rttMs}ms`);
      el.stageStats.textContent = parts.join(' • ');
      el.stageStats.classList.remove('hidden');
    },
  }
);

// ===================== Signaling WebSocket =====================
function sendWs(payload) {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    state.ws.send(JSON.stringify(payload));
  }
}

function connectSignaling() {
  if (state.ws) {
    try {
      state.ws.close();
    } catch {}
  }

  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const wsUrl = `${proto}//${window.location.host}/ws`;
  const ws = new WebSocket(wsUrl);
  state.ws = ws;

  el.connectionStateText.textContent = 'Conectando...';

  ws.onopen = () => {
    el.connectionStateText.textContent = 'Conectado';
    sendWs({
      type: 'join',
      roomId: state.roomId,
      name: state.name,
      device: isIOS ? 'ios' : isMobile ? 'mobile' : 'desktop',
    });
  };

  ws.onmessage = (event) => {
    let msg;
    try {
      msg = JSON.parse(event.data);
    } catch {
      return;
    }

    switch (msg.type) {
      case 'welcome':
        state.selfId = msg.peerId;
        break;

      case 'room-state':
        state.selfId = msg.selfId;
        state.roomId = msg.roomId;
        state.peers.clear();
        for (const p of msg.peers) {
          state.peers.set(p.id, p);
        }
        el.sidebarRoomName.textContent = state.roomId;
        window.history.replaceState({}, '', `/sala/${encodeURIComponent(state.roomId)}`);
        renderSidebar();
        autoWatchFirstStreamIfViewer();
        break;

      case 'peer-joined':
        state.peers.set(msg.peer.id, msg.peer);
        renderSidebar();
        break;

      case 'peer-updated': {
        const peer = state.peers.get(msg.peerId);
        if (peer) {
          peer.name = msg.name;
          renderSidebar();
        }
        break;
      }

      case 'peer-left':
        state.peers.delete(msg.peerId);
        rtc.removeViewer(msg.peerId);
        if (state.watchingId === msg.peerId) {
          stopWatchingStream(false);
          showToast('Quem estava transmitindo saiu da sala.');
        }
        renderSidebar();
        break;

      case 'stream-started': {
        const peer = state.peers.get(msg.streamerId);
        if (peer) {
          peer.isStreaming = true;
          peer.streamMeta = msg.meta;
        }
        renderSidebar();
        if (msg.streamerId !== state.selfId) {
          showToast(`${msg.streamerName} começou a compartilhar a tela!`, 'success');
          if (!state.isStreaming && !state.watchingId) {
            watchStream(msg.streamerId);
          }
        }
        break;
      }

      case 'stream-meta-updated': {
        const peer = state.peers.get(msg.streamerId);
        if (peer) {
          peer.streamMeta = msg.meta;
        }
        renderSidebar();
        if (state.watchingId === msg.streamerId) {
          updateStageHeaderForWatching();
        }
        break;
      }

      case 'stream-stopped': {
        const peer = state.peers.get(msg.streamerId);
        if (peer) {
          peer.isStreaming = false;
          peer.streamMeta = null;
        }
        if (state.watchingId === msg.streamerId) {
          stopWatchingStream(false);
          showToast('A transmissão foi encerrada.');
        }
        renderSidebar();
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
    el.connectionStateText.textContent = 'Reconectando...';
    setTimeout(() => {
      if (state.name) connectSignaling();
    }, 2500);
  };
}

// ===================== Rendering Sidebar =====================
function renderSidebar() {
  const peers = Array.from(state.peers.values());
  const streamers = peers.filter((p) => p.isStreaming);

  el.liveCountBadge.textContent = String(streamers.length);
  el.peerCountBadge.textContent = String(peers.length);

  // Render active streams
  el.streamsList.innerHTML = '';
  if (streamers.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'empty-list-msg';
    empty.textContent = 'Nenhuma tela ativa';
    el.streamsList.appendChild(empty);
  } else {
    for (const s of streamers) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `stream-item ${state.watchingId === s.id ? 'watching' : ''}`;
      const meta = s.streamMeta || {};
      const isSelf = s.id === state.selfId;

      btn.innerHTML = `
        <div class="stream-item-top">
          <span class="stream-item-name">${escapeHtml(s.name)}${isSelf ? ' (Você)' : ''}</span>
          <span class="live-badge"><span class="live-dot"></span>AO VIVO</span>
        </div>
        <div class="stream-item-meta">
          <span>${escapeHtml(meta.resolution || '720p')} · ${Number(meta.fps || 60)} FPS</span>
          ${meta.discordMuted ? '<span class="coquette-muted-inline">Sem eco</span>' : ''}
        </div>
      `;

      btn.addEventListener('click', () => {
        if (isSelf) {
          showToast('Você já está vendo a prévia da sua própria tela.');
        } else {
          watchStream(s.id);
        }
        closeMobileSidebar();
      });

      el.streamsList.appendChild(btn);
    }
  }

  // Render participants
  el.peersList.innerHTML = '';
  for (const p of peers) {
    const row = document.createElement('div');
    row.className = 'peer-row';
    const isSelf = p.id === state.selfId;
    const deviceLabel = p.device === 'ios' ? 'iPhone' : p.device === 'mobile' ? 'Celular' : 'PC';
    const initial = (p.name || '?')[0].toUpperCase();
    const bg = avatarColor(p.name || p.id);

    row.innerHTML = `
      <div class="peer-left">
        <div class="avatar" style="background:${bg}">${escapeHtml(initial)}</div>
        <span class="peer-name">${escapeHtml(p.name)}${isSelf ? ' (Você)' : ''}</span>
      </div>
      <span class="peer-tag ${p.isStreaming ? 'live' : ''}">
        ${p.isStreaming ? 'AO VIVO' : deviceLabel}
      </span>
    `;
    el.peersList.appendChild(row);
  }
}

function escapeHtml(str) {
  return String(str || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

// ===================== Broadcasting (PC) =====================
function getAudioMetaInfo() {
  const mode = state.selectedAudioMode;
  const activeAudioTracks = state.localScreenStream ? state.localScreenStream.getAudioTracks().length : 0;
  if (mode === 'off' || state.streamAudioMuted) {
    return { discordMuted: true, audioSource: 'off', hasAudio: false };
  }
  if (mode === 'browser') {
    const surface = state.localScreenStream?.getVideoTracks()[0]?.getSettings?.()?.displaySurface;
    return {
      discordMuted: surface === 'browser',
      audioSource: 'browser',
      hasAudio: activeAudioTracks > 0 || Boolean(state.browserAudioTrack),
    };
  }
  if (audioAgent.connected) {
    return {
      discordMuted: mode === 'exclude-discord' || mode === 'include-process',
      audioSource: mode,
      hasAudio: true,
    };
  }
  return {
    discordMuted: false,
    audioSource: 'browser',
    hasAudio: activeAudioTracks > 0 || Boolean(state.browserAudioTrack),
  };
}

function sendStreamMetaUpdate() {
  const preset = QUALITY_PRESETS[el.qualitySelect.value] || QUALITY_PRESETS['1080p60'];
  const audioInfo = getAudioMetaInfo();
  const videoTrack = state.localScreenStream?.getVideoTracks()[0];

  sendWs({
    type: 'stream-meta-updated',
    meta: {
      label: videoTrack?.label || 'Tela compartilhada',
      resolution: `${preset.height}p`,
      fps: preset.fps,
      ...audioInfo,
    },
  });

  el.stageDiscordBadge.classList.toggle('hidden', !audioInfo.discordMuted || !audioInfo.hasAudio);
}

async function startScreenShare() {
  if (!canCaptureScreen) {
    showToast('Compartilhamento de tela é suportado no navegador do PC (Chrome/Edge/Firefox).', 'warn');
    return;
  }

  // Stop watching someone else if currently watching
  if (state.watchingId) {
    stopWatchingStream(true);
  }

  const presetKey = el.qualitySelect.value;
  const preset = QUALITY_PRESETS[presetKey] || QUALITY_PRESETS['720p60'];
  const allowAudio = state.selectedAudioMode !== 'off';

  let displayStream;
  try {
    displayStream = await navigator.mediaDevices.getDisplayMedia({
      video: {
        width: { ideal: preset.width, max: preset.width },
        height: { ideal: preset.height, max: preset.height },
        frameRate: { ideal: preset.fps, max: preset.fps },
        cursor: 'always',
      },
      // Always keep the browser's audio toggle available when audio is enabled!
      // That way sharing a browser tab (YouTube/Netflix) or sharing without the Windows Agent always has audio.
      audio: allowAudio
        ? {
            echoCancellation: false,
            noiseSuppression: false,
            autoGainControl: false,
            systemAudio: 'include',
          }
        : false,
    });
  } catch (err) {
    if (err.name !== 'NotAllowedError') {
      showToast('Não foi possível capturar a tela.', 'warn');
    }
    return;
  }

  // Stop previous stream cleanly if switching source
  if (state.localScreenStream) {
    for (const t of state.localScreenStream.getTracks()) {
      t.stop();
    }
  }

  const videoTrack = displayStream.getVideoTracks()[0];
  const displaySurface = videoTrack?.getSettings?.()?.displaySurface || '';
  if (videoTrack) {
    try {
      videoTrack.contentHint = el.contentHintSelect.value; // 'motion' or 'detail'
    } catch {}
    videoTrack.onended = () => stopScreenShare();
  }

  state.browserAudioTrack = displayStream.getAudioTracks()[0] || null;
  state.streamAudioMuted = false;

  // Build final outgoing MediaStream (Video + Best Clean Audio)
  const outgoingStream = new MediaStream();
  if (videoTrack) outgoingStream.addTrack(videoTrack);

  // Choose the cleanest audio source:
  // 1) If user shared a Browser Tab with tab audio (or explicitly picked 'browser' mode), browser tab audio is already isolated from Discord!
  // 2) Else if Windows Audio Agent is connected and mode is 'exclude-discord' or 'include-process', use WASAPI Discord-filtered audio!
  // 3) Else fall back to whatever browser audio track the user enabled in the picker!
  const preferTabBrowserAudio =
    state.selectedAudioMode === 'browser' ||
    (displaySurface === 'browser' && Boolean(state.browserAudioTrack) && state.selectedAudioMode !== 'include-process');

  const useAgentAudio =
    allowAudio &&
    !preferTabBrowserAudio &&
    audioAgent.connected &&
    (state.selectedAudioMode === 'exclude-discord' || state.selectedAudioMode === 'include-process');

  if (useAgentAudio) {
    // Stop unused raw browser system audio track so we only send the Discord-filtered WASAPI audio
    if (state.browserAudioTrack) {
      state.browserAudioTrack.stop();
      state.browserAudioTrack = null;
    }
    try {
      const agentTrack = await audioAgent.startCapture(state.selectedAudioMode, state.selectedAppPid);
      if (agentTrack) {
        outgoingStream.addTrack(agentTrack);
      }
    } catch (err) {
      console.error('Failed to start agent audio:', err);
      showToast('Falha ao iniciar áudio do Agente Windows.', 'warn');
    }
  } else if (allowAudio && state.browserAudioTrack) {
    audioAgent.stopCapture();
    outgoingStream.addTrack(state.browserAudioTrack);
  }

  state.localScreenStream = outgoingStream;
  state.isStreaming = true;
  await rtc.reloadIceConfig();
  rtc.setLocalStream(outgoingStream, presetKey);

  // Local preview (always muted!)
  el.localPreviewVideo.srcObject = outgoingStream;
  el.localPreviewVideo.play().catch(() => {});

  // Update UI
  el.emptyStage.classList.add('hidden');
  el.remoteVideo.classList.add('hidden');
  el.localPreviewVideo.classList.remove('hidden');
  el.previewBanner.classList.remove('hidden');
  el.stageLiveBadge.classList.remove('hidden');
  el.stageTitle.textContent = `${state.name}`;
  el.viewerCountPill.classList.remove('hidden');
  el.viewerCountPill.textContent = `${state.viewerCount} assistindo`;

  el.shareToggleBtn.classList.remove('primary');
  el.shareToggleBtn.classList.add('danger');
  el.shareToggleLabel.textContent = 'Encerrar';
  el.switchSourceBtn.classList.remove('hidden');
  el.muteStreamAudioBtn.classList.remove('hidden');
  updateStreamAudioMuteUI();

  const audioInfo = getAudioMetaInfo();
  el.stageDiscordBadge.classList.toggle('hidden', !audioInfo.discordMuted || !audioInfo.hasAudio);

  sendWs({
    type: 'stream-started',
    meta: {
      label: videoTrack?.label || 'Tela compartilhada',
      resolution: `${preset.height}p`,
      fps: preset.fps,
      ...audioInfo,
    },
  });

  // If viewers are already connected (when switching sources), re-offer cleanly
  for (const [viewerId, entry] of Array.from(rtc.viewerConns.entries())) {
    rtc.handleViewerRequest(viewerId, entry.device);
  }

  if (outgoingStream.getAudioTracks().length === 0 && state.selectedAudioMode !== 'off') {
    showToast(
      '⚠️ Nenhum áudio capturado! No PC, abra http://localhost:3000 (para o Agente Windows conectar) ou marque "Compartilhar áudio do sistema" na janela do navegador.',
      'warn'
    );
  } else {
    showToast(
      audioInfo.discordMuted && audioInfo.hasAudio
        ? 'Transmissão iniciada com áudio do Discord bloqueado!'
        : 'Transmissão iniciada com áudio!',
      'success'
    );
  }
}

function stopScreenShare() {
  if (!state.isStreaming) return;
  state.isStreaming = false;

  audioAgent.stopCapture();
  rtc.stopBroadcasting();

  if (state.localScreenStream) {
    for (const t of state.localScreenStream.getTracks()) {
      t.stop();
    }
    state.localScreenStream = null;
  }
  state.browserAudioTrack = null;

  el.localPreviewVideo.srcObject = null;
  el.localPreviewVideo.classList.add('hidden');
  el.previewBanner.classList.add('hidden');
  el.emptyStage.classList.remove('hidden');
  el.stageLiveBadge.classList.add('hidden');
  el.stageDiscordBadge.classList.add('hidden');
  el.viewerCountPill.classList.add('hidden');
  el.stageTitle.textContent = 'DisCAM';

  el.shareToggleBtn.classList.remove('danger');
  el.shareToggleBtn.classList.add('primary');
  el.shareToggleLabel.textContent = 'Compartilhar';
  el.switchSourceBtn.classList.add('hidden');
  el.muteStreamAudioBtn.classList.add('hidden');

  sendWs({ type: 'stream-stopped' });
}

async function setAudioMode(mode) {
  state.selectedAudioMode = mode;

  for (const chip of el.modeChips) {
    chip.classList.toggle('active', chip.dataset.audioMode === mode);
  }
  el.appPickerWrap.classList.toggle('hidden', mode !== 'include-process');
  if (mode === 'include-process' && audioAgent.connected) {
    audioAgent.refreshApps();
  }
  updateDiscordMuteButtonUI();

  // Live hot-switch while streaming!
  if (state.isStreaming) {
    if (mode === 'off') {
      audioAgent.stopCapture();
      await rtc.replaceAudioTrack(null);
      sendStreamMetaUpdate();
      showToast('Áudio da transmissão silenciado');
    } else if (mode === 'browser') {
      audioAgent.stopCapture();
      if (state.browserAudioTrack && state.browserAudioTrack.readyState === 'live') {
        await rtc.replaceAudioTrack(state.browserAudioTrack);
        sendStreamMetaUpdate();
        showToast('Usando áudio do navegador', 'success');
      } else {
        showToast('Clique em Trocar e marque "Compartilhar áudio" na janela do navegador.', 'warn');
      }
    } else if (audioAgent.connected) {
      const track = await audioAgent.startCapture(mode, state.selectedAppPid);
      if (track) await rtc.replaceAudioTrack(track);
      sendStreamMetaUpdate();
      if (mode === 'exclude-discord') {
        showToast('Filtro do Discord ativado', 'success');
      } else if (mode === 'include-process') {
        showToast('Capturando apenas a janela selecionada', 'success');
      }
    } else if (state.browserAudioTrack && state.browserAudioTrack.readyState === 'live') {
      await rtc.replaceAudioTrack(state.browserAudioTrack);
      sendStreamMetaUpdate();
    }
  }
}

function updateDiscordMuteButtonUI() {
  const isDiscordFiltered =
    state.selectedAudioMode === 'exclude-discord' || state.selectedAudioMode === 'include-process';
  el.quickDiscordMuteBtn.classList.toggle('active', isDiscordFiltered);

  if (state.selectedAudioMode === 'exclude-discord') {
    el.quickDiscordMuteLabel.textContent = 'Sem Discord';
  } else if (state.selectedAudioMode === 'include-process') {
    el.quickDiscordMuteLabel.textContent = '1 Janela';
  } else {
    el.quickDiscordMuteLabel.textContent = 'Áudio total';
  }
}

function updateStreamAudioMuteUI() {
  el.muteStreamAudioIcon.textContent = state.streamAudioMuted ? 'OFF' : 'ON';
  el.muteStreamAudioLabel.textContent = 'Áudio';
  el.muteStreamAudioBtn.classList.toggle('danger', state.streamAudioMuted);
}

// ===================== Viewing (iPhone 8 + Desktop) =====================
function autoWatchFirstStreamIfViewer() {
  if (state.isStreaming || state.watchingId) return;
  for (const peer of state.peers.values()) {
    if (peer.isStreaming && peer.id !== state.selfId) {
      watchStream(peer.id);
      return;
    }
  }
}

function watchStream(streamerId) {
  if (state.isStreaming) {
    stopScreenShare();
  }
  if (state.watchingId && state.watchingId !== streamerId) {
    sendWs({ type: 'watch-stop', streamerId: state.watchingId });
  }

  state.watchingId = streamerId;
  clearTimeout(state.watchRetryTimer);
  rtc.reloadIceConfig().finally(() => {
    if (state.watchingId !== streamerId) return;
    rtc.startWatching(streamerId);
    sendWs({ type: 'watch-request', streamerId });
  });

  el.broadcasterControls.classList.add('hidden');
  el.viewerControls.classList.remove('hidden');
  el.emptyStage.classList.add('hidden');
  el.connectingOverlay.classList.remove('hidden');
  el.retryWatchBtn.classList.add('hidden');
  el.connectingText.textContent = 'Pedindo vídeo ao transmissor...';

  // Watchdog: if video frames don't arrive in 7s, show retry button and auto-nudge once
  state.watchRetryTimer = setTimeout(() => {
    if (!state.watchingId || isRemoteVideoPlayingFrames()) return;
    el.retryWatchBtn.classList.remove('hidden');
    if (state.watchRetryCount < 1) {
      state.watchRetryCount++;
      el.connectingText.textContent = 'Demorando para responder — tentando novamente...';
      sendWs({ type: 'watch-request', streamerId: state.watchingId });
    }
  }, 7000);

  updateStageHeaderForWatching();
  renderSidebar();
}

function stopWatchingStream(notifyServer = true) {
  clearTimeout(state.watchRetryTimer);
  state.watchRetryCount = 0;
  if (state.watchingId && notifyServer) {
    sendWs({ type: 'watch-stop', streamerId: state.watchingId });
  }
  state.watchingId = null;
  rtc.stopWatching();

  el.remoteVideo.srcObject = null;
  el.remoteVideo.classList.add('hidden');
  el.connectingOverlay.classList.add('hidden');
  el.retryWatchBtn.classList.add('hidden');
  el.unmuteOverlay.classList.add('hidden');
  el.emptyStage.classList.remove('hidden');
  el.stageLiveBadge.classList.add('hidden');
  el.stageDiscordBadge.classList.add('hidden');
  el.stageStats.classList.add('hidden');
  el.stageTitle.textContent = 'DisCAM';

  el.viewerControls.classList.add('hidden');
  if (canCaptureScreen) {
    el.broadcasterControls.classList.remove('hidden');
  }
  renderSidebar();
}

function updateStageHeaderForWatching() {
  const peer = state.peers.get(state.watchingId);
  if (!peer) return;
  const meta = peer.streamMeta || {};
  el.stageLiveBadge.classList.remove('hidden');
  el.stageTitle.textContent = peer.name;
  el.stageDiscordBadge.classList.toggle('hidden', !meta.discordMuted);
}

function updateViewerMuteUI() {
  const muted = el.remoteVideo.muted || el.remoteVideo.volume === 0;
  el.viewerMuteIcon.innerHTML = muted
    ? '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/></svg>'
    : '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/></svg>';
}

function setAudioBoost(enable) {
  state.boostActive = enable;
  el.boostBtn.classList.toggle('active', enable);

  if (enable) {
    try {
      if (!state.boostCtx) {
        const AudioCtx = window.AudioContext || window.webkitAudioContext;
        state.boostCtx = new AudioCtx();
        state.boostSourceNode = state.boostCtx.createMediaElementSource(el.remoteVideo);
        state.boostGain = state.boostCtx.createGain();
        state.boostSourceNode.connect(state.boostGain);
        state.boostGain.connect(state.boostCtx.destination);
      }
      if (state.boostCtx.state === 'suspended') {
        state.boostCtx.resume();
      }
      state.boostGain.gain.value = 2.0; // +100% extra gain for iPhone in Discord call
      showToast('Boost de volume (+200%) ativado!', 'success');
    } catch {
      state.boostActive = false;
      el.boostBtn.classList.remove('active');
      showToast('Boost não suportado neste navegador.', 'warn');
    }
  } else if (state.boostGain) {
    state.boostGain.gain.value = 1.0;
    showToast('Volume normal restaurado.');
  }
}

// ===================== Event Wiring =====================
function initEvents() {
  // Mobile / iPhone UI adjustments
  if (isIOS) {
    el.iosJoinTip.classList.remove('hidden');
  }
  if (!canCaptureScreen) {
    el.audioAgentSection.classList.add('hidden');
    el.turnConfigSection.classList.add('hidden');
    el.heroShareBtn.classList.add('hidden');
    el.broadcasterControls.classList.add('hidden');
    el.emptyStageTitle.textContent = 'Aguardando transmissão';
    el.emptyStageSubtitle.textContent =
      'A tela aparecerá automaticamente assim que a transmissão começar.';
  }

  // Prefill join modal
  const savedName = localStorage.getItem('discam_name') || '';
  const urlRoom = getRoomFromUrl();
  const savedRoom = localStorage.getItem('discam_room') || 'sala-principal';
  el.nicknameInput.value = savedName;
  el.roomInput.value = urlRoom || savedRoom;

  el.randomRoomBtn.addEventListener('click', () => {
    const code = Math.random().toString(36).slice(2, 8);
    el.roomInput.value = `sala-${code}`;
  });

  el.joinForm.addEventListener('submit', (e) => {
    e.preventDefault();
    const name = el.nicknameInput.value.trim() || 'Convidado';
    const room = el.roomInput.value.trim().toLowerCase().replace(/[^a-z0-9_-]/g, '') || 'sala-principal';
    state.name = name;
    state.roomId = room;

    localStorage.setItem('discam_name', name);
    localStorage.setItem('discam_room', room);

    el.selfNameDisplay.textContent = name;
    el.selfAvatar.textContent = name[0].toUpperCase();
    el.selfAvatar.style.background = avatarColor(name);
    el.sidebarRoomName.textContent = room;

    el.joinModal.classList.add('hidden');

    // Warm up video element inside user gesture so iOS Safari unlocks playback smoothly
    el.remoteVideo.play().catch(() => {});

    connectSignaling();

    if (canCaptureScreen) {
      audioAgent.startAutoConnect();
    }
  });

  // Invite & room switching
  el.copyInviteBtn.addEventListener('click', copyInviteLink);
  el.railCopyLinkBtn.addEventListener('click', copyInviteLink);
  el.topCopyLinkBtn.addEventListener('click', copyInviteLink);
  el.heroCopyBtn.addEventListener('click', copyInviteLink);

  const openRoomModal = () => {
    el.nicknameInput.value = state.name;
    el.roomInput.value = state.roomId;
    el.joinModal.classList.remove('hidden');
    closeMobileSidebar();
  };
  el.railSwitchRoomBtn.addEventListener('click', openRoomModal);
  el.editRoomBtn.addEventListener('click', openRoomModal);

  // Mobile sidebar drawer
  el.mobileMenuBtn.addEventListener('click', openMobileSidebar);
  el.sidebarBackdrop.addEventListener('click', closeMobileSidebar);

  // Audio mode chips
  for (const chip of el.modeChips) {
    chip.addEventListener('click', () => {
      setAudioMode(chip.dataset.audioMode);
    });
  }

  el.refreshAppsBtn.addEventListener('click', () => {
    audioAgent.refreshApps();
    showToast('Lista de aplicativos atualizada.');
  });

  el.appSelect.addEventListener('change', () => {
    state.selectedAppPid = Number(el.appSelect.value || 0);
    if (state.isStreaming && state.selectedAudioMode === 'include-process' && audioAgent.connected) {
      audioAgent.switchMode('include-process', state.selectedAppPid);
      showToast('Áudio trocado para o aplicativo selecionado!', 'success');
    }
  });

  // Broadcaster dock controls
  el.heroShareBtn.addEventListener('click', startScreenShare);
  el.shareToggleBtn.addEventListener('click', () => {
    if (state.isStreaming) stopScreenShare();
    else startScreenShare();
  });
  el.switchSourceBtn.addEventListener('click', startScreenShare);

  el.quickDiscordMuteBtn.addEventListener('click', () => {
    if (state.selectedAudioMode === 'exclude-discord' || state.selectedAudioMode === 'include-process') {
      setAudioMode('browser');
    } else {
      setAudioMode('exclude-discord');
    }
  });

  el.muteStreamAudioBtn.addEventListener('click', () => {
    state.streamAudioMuted = !state.streamAudioMuted;
    audioAgent.setMuted(state.streamAudioMuted);
    if (state.browserAudioTrack) {
      state.browserAudioTrack.enabled = !state.streamAudioMuted;
    }
    updateStreamAudioMuteUI();
    sendStreamMetaUpdate();
  });

  el.qualitySelect.addEventListener('change', async () => {
    const presetKey = el.qualitySelect.value;
    const preset = QUALITY_PRESETS[presetKey] || QUALITY_PRESETS['720p60'];
    if (!state.isStreaming) return;

    const videoTrack = state.localScreenStream?.getVideoTracks()[0];
    if (videoTrack && typeof videoTrack.applyConstraints === 'function') {
      try {
        await videoTrack.applyConstraints({
          width: { ideal: preset.width, max: preset.width },
          height: { ideal: preset.height, max: preset.height },
          frameRate: { ideal: preset.fps, max: preset.fps },
        });
      } catch {}
    }

    await rtc.updatePreset(presetKey);
    sendStreamMetaUpdate();
    showToast(`Qualidade ajustada para ${preset.label}`);
  });

  el.contentHintSelect.addEventListener('change', () => {
    const track = state.localScreenStream?.getVideoTracks()[0];
    if (track) {
      try {
        track.contentHint = el.contentHintSelect.value;
      } catch {}
    }
  });

  // Viewer controls (iPhone 8 + Desktop)
  el.pipBtn.addEventListener('click', () => pipManager.toggle());
  el.fullscreenBtn.addEventListener('click', () => pipManager.enterFullscreen(el.videoContainer));

  el.unmuteOverlayBtn.addEventListener('click', () => {
    el.remoteVideo.muted = false;
    el.remoteVideo.volume = Number(el.volumeSlider.value) / 100;
    el.remoteVideo.play().catch(() => {});
    el.unmuteOverlay.classList.add('hidden');
    updateViewerMuteUI();
  });

  el.viewerMuteBtn.addEventListener('click', () => {
    el.remoteVideo.muted = !el.remoteVideo.muted;
    if (!el.remoteVideo.muted && el.remoteVideo.volume === 0) {
      el.remoteVideo.volume = 1;
      el.volumeSlider.value = '100';
    }
    el.unmuteOverlay.classList.add('hidden');
    updateViewerMuteUI();
  });

  el.volumeSlider.addEventListener('input', () => {
    const vol = Number(el.volumeSlider.value) / 100;
    el.remoteVideo.volume = vol;
    el.remoteVideo.muted = vol === 0;
    el.unmuteOverlay.classList.add('hidden');
    updateViewerMuteUI();
  });

  el.boostBtn.addEventListener('click', () => {
    setAudioBoost(!state.boostActive);
  });

  el.fitModeBtn.addEventListener('click', () => {
    state.fitCover = !state.fitCover;
    el.remoteVideo.classList.toggle('cover', state.fitCover);
    el.fitModeLabel.textContent = state.fitCover ? 'Preencher' : 'Ajustar';
  });

  el.leaveWatchBtn.addEventListener('click', () => stopWatchingStream(true));

  el.retryWatchBtn.addEventListener('click', () => {
    if (state.watchingId) {
      state.watchRetryCount = 0;
      watchStream(state.watchingId);
    }
  });

  // TURN config UI (PC)
  function syncTurnProviderFields() {
    const isCf = el.turnProviderSelect.value === 'cloudflare';
    el.cfTurnFields.classList.toggle('hidden', !isCf);
    el.stdTurnFields.classList.toggle('hidden', isCf);
  }
  el.turnProviderSelect.addEventListener('change', syncTurnProviderFields);

  async function refreshTurnStatus() {
    try {
      const res = await fetch('/api/turn-config', { cache: 'no-store' });
      if (!res.ok) return;
      const cfg = await res.json();
      el.turnStatusDot.classList.toggle('online', Boolean(cfg.configured));
      el.turnStatusDot.classList.toggle('offline', !cfg.configured);
      el.turnStatusTitle.textContent = cfg.configured
        ? cfg.provider === 'cloudflare'
          ? 'TURN Cloudflare SP Ativo'
          : 'TURN Ativo (4G/Externo OK)'
        : 'Sem TURN configurado';
      el.turnProviderSelect.value = cfg.provider || 'standard';
      if (cfg.urls) el.turnUrlsInput.value = cfg.urls;
      if (cfg.username) el.turnUserInput.value = cfg.username;
      if (cfg.cfKeyId) el.cfKeyIdInput.value = cfg.cfKeyId;
      syncTurnProviderFields();
    } catch {}
  }
  refreshTurnStatus();

  el.openTurnModalBtn.addEventListener('click', () => {
    if (!el.turnUrlsInput.value) el.turnUrlsInput.value = 'turn:free.expressturn.com:3478';
    syncTurnProviderFields();
    el.turnTestResult.textContent = '';
    el.turnModal.classList.remove('hidden');
  });

  el.closeTurnModalBtn.addEventListener('click', () => {
    el.turnModal.classList.add('hidden');
  });

  el.turnForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    el.turnTestResult.textContent = 'Salvando e testando conexão TURN...';
    try {
      const res = await fetch('/api/turn-config', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          provider: el.turnProviderSelect.value,
          urls: el.turnUrlsInput.value.trim(),
          username: el.turnUserInput.value.trim(),
          credential: el.turnPassInput.value.trim(),
          cfKeyId: el.cfKeyIdInput.value.trim(),
          cfApiToken: el.cfApiTokenInput.value.trim(),
        }),
      });
      if (!res.ok) throw new Error('Falha ao salvar');
      await refreshTurnStatus();
      const test = await rtc.testTurnRelay(6000);
      if (test.ok) {
        el.turnTestResult.textContent = `✅ ${test.reason}`;
        el.turnTestResult.style.color = '#3b9b6d';
        showToast('Conexão externa ativada com sucesso! ♡', 'success');
      } else {
        el.turnTestResult.textContent = `⚠️ Salvo, mas o teste avisou: ${test.reason}`;
        el.turnTestResult.style.color = '#c76f30';
      }
    } catch (err) {
      el.turnTestResult.textContent = `❌ Erro: ${err.message}`;
      el.turnTestResult.style.color = '#d94162';
    }
  });

  // Hide connecting spinner the instant real video frames appear (crucial for Safari iOS 16!)
  const hideSpinnerOnVideoReady = () => {
    if (el.remoteVideo.videoWidth > 0) {
      clearTimeout(state.watchRetryTimer);
      state.watchRetryCount = 0;
      el.connectingOverlay.classList.add('hidden');
      el.retryWatchBtn.classList.add('hidden');
    }
  };
  el.remoteVideo.addEventListener('loadeddata', hideSpinnerOnVideoReady);
  el.remoteVideo.addEventListener('playing', hideSpinnerOnVideoReady);
  el.remoteVideo.addEventListener('resize', hideSpinnerOnVideoReady);
  // Initialize minimalist speaker SVG
  updateViewerMuteUI();
}

initEvents();
