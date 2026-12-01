/**
 * DisCAM WebRTC Manager
 * Handles 1-to-many screen broadcasting and low-latency viewing.
 * - Loads STUN + TURN relay servers from /api/ice-config (supports 4G/5G/CGNAT & symmetric NAT)
 * - Queues ICE candidates until remoteDescription is set (prevents dropped candidates)
 * - Prioritizes H.264 hardware-accelerated video for iPhone 8 (iOS 16 Safari) compatibility
 * - Monitors both iceConnectionState and connectionState (Safari iOS 16 compatible)
 */

const DEFAULT_ICE_SERVERS = [
  { urls: 'stun:stun.l.google.com:19302' },
  { urls: 'stun:stun1.l.google.com:19302' },
  { urls: 'stun:stun.cloudflare.com:3478' },
  { urls: 'stun:openrelay.metered.ca:80' },
  {
    urls: [
      'turn:openrelay.metered.ca:80',
      'turn:openrelay.metered.ca:443',
      'turn:openrelay.metered.ca:443?transport=tcp',
    ],
    username: 'openrelayproject',
    credential: 'openrelayproject',
  },
];

export const QUALITY_PRESETS = {
  '480p24': { width: 854, height: 480, fps: 24, maxBitrate: 950_000, relayBitrate: 800_000, label: '480p · 24 FPS' },
  '480p30': { width: 854, height: 480, fps: 30, maxBitrate: 1_200_000, relayBitrate: 1_000_000, label: '480p · 30 FPS' },
  '720p24': { width: 1280, height: 720, fps: 24, maxBitrate: 1_650_000, relayBitrate: 1_350_000, label: '720p · 24 FPS' },
  '720p30': { width: 1280, height: 720, fps: 30, maxBitrate: 2_000_000, relayBitrate: 1_600_000, label: '720p · 30 FPS' },
  '720p60': { width: 1280, height: 720, fps: 60, maxBitrate: 3_500_000, relayBitrate: 2_600_000, label: '720p · 60 FPS' },
  '1080p30': { width: 1920, height: 1080, fps: 30, maxBitrate: 3_800_000, relayBitrate: 2_800_000, label: '1080p · 30 FPS' },
  '1080p60': { width: 1920, height: 1080, fps: 60, maxBitrate: 5_800_000, relayBitrate: 3_600_000, label: '1080p · 60 FPS' },
  source: { width: 2560, height: 1440, fps: 60, maxBitrate: 7_500_000, relayBitrate: 4_500_000, label: 'Original · 60 FPS' },
};

/**
 * Reorders codec preferences so H.264 comes first (hardware decoding on iPhone 8 / Safari iOS)
 * while keeping RTX / RED / ULPFEC intact so SDP negotiation never breaks.
 */
function prioritizeH264(transceiver, forReceiver = false) {
  if (!transceiver || typeof transceiver.setCodecPreferences !== 'function') return;
  const capSource = forReceiver
    ? (typeof RTCRtpReceiver !== 'undefined' ? RTCRtpReceiver : null)
    : (typeof RTCRtpSender !== 'undefined' ? RTCRtpSender : null);
  if (!capSource || typeof capSource.getCapabilities !== 'function') return;

  const caps = capSource.getCapabilities('video');
  if (!caps || !Array.isArray(caps.codecs)) return;

  const h264Baseline = [];
  const h264Other = [];
  const rest = [];

  for (const codec of caps.codecs) {
    const mime = (codec.mimeType || '').toLowerCase();
    if (mime === 'video/h264') {
      const fmtp = (codec.sdpFmtpLine || '').toLowerCase();
      if (fmtp.includes('42e0') || fmtp.includes('4200')) {
        h264Baseline.push(codec);
      } else {
        h264Other.push(codec);
      }
    } else {
      rest.push(codec);
    }
  }

  // Only apply custom order if H.264 actually exists in capabilities (never strip H.264!)
  if (h264Baseline.length === 0 && h264Other.length === 0) return;

  const ordered = [...h264Baseline, ...h264Other, ...rest];
  if (ordered.length > 0) {
    try {
      transceiver.setCodecPreferences(ordered);
    } catch {
      // Safe fallback to browser default codec order
    }
  }
}

export class WebRTCManager {
  constructor(sendSignal, callbacks = {}) {
    this.sendSignal = sendSignal;
    this.onRemoteStream = callbacks.onRemoteStream || (() => {});
    this.onTrackUnmute = callbacks.onTrackUnmute || (() => {});
    this.onViewerStateChange = callbacks.onViewerStateChange || (() => {});
    this.onViewerDetail = callbacks.onViewerDetail || (() => {});
    this.onViewerCountChange = callbacks.onViewerCountChange || (() => {});
    this.onStats = callbacks.onStats || (() => {});

    this.iceServers = DEFAULT_ICE_SERVERS;
    this._loadIceConfig();

    // Broadcaster state: Map<viewerId, { pc, videoSender, audioSender, device, pendingCandidates }>
    this.viewerConns = new Map();
    this.localStream = null;
    this.presetKey = '1080p60';

    // Viewer state: single active watched streamer
    this.watchingStreamerId = null;
    this.viewerPc = null;
    this.viewerPendingCandidates = [];
    this._statsTimer = null;
  }

  async reloadIceConfig() {
    await this._loadIceConfig();
    return this.iceServers;
  }

  async _loadIceConfig() {
    try {
      const res = await fetch('/api/ice-config', { cache: 'no-store' });
      if (res.ok) {
        const json = await res.json();
        if (Array.isArray(json.iceServers) && json.iceServers.length > 0) {
          this.iceServers = json.iceServers;
        }
      }
    } catch {
      // Keep default STUN
    }
  }

  async testTurnRelay(timeoutMs = 5000) {
    await this._loadIceConfig();
    return new Promise((resolve) => {
      let foundRelay = false;
      let pc;
      try {
        pc = new RTCPeerConnection({ iceServers: this.iceServers });
      } catch (err) {
        resolve({ ok: false, reason: err.message });
        return;
      }

      const done = (ok, reason) => {
        clearTimeout(timer);
        try { pc.close(); } catch {}
        resolve({ ok, reason });
      };

      const timer = setTimeout(() => {
        done(foundRelay, foundRelay ? 'TURN conectado (relay obtido)!' : 'Nenhum candidato TURN (relay) respondeu.');
      }, timeoutMs);

      pc.onicecandidate = (e) => {
        if (e.candidate && e.candidate.candidate && e.candidate.candidate.includes(' typ relay')) {
          foundRelay = true;
          done(true, 'TURN funcionando! (Candidato relay obtido)');
        }
      };

      pc.createDataChannel('turn-test');
      pc.createOffer()
        .then((o) => pc.setLocalDescription(o))
        .catch((err) => done(false, err.message));
    });
  }

  setLocalStream(stream, presetKey = '720p60') {
    this.localStream = stream;
    this.presetKey = presetKey;
  }

  async updatePreset(presetKey) {
    this.presetKey = presetKey;
    for (const entry of this.viewerConns.values()) {
      await this._applySenderParams(entry.pc, entry.videoSender, entry.device);
    }
  }

  async replaceAudioTrack(newAudioTrack) {
    if (this.localStream) {
      for (const old of this.localStream.getAudioTracks()) {
        this.localStream.removeTrack(old);
      }
      if (newAudioTrack) {
        this.localStream.addTrack(newAudioTrack);
      }
    }

    for (const entry of this.viewerConns.values()) {
      if (entry.audioSender) {
        try {
          await entry.audioSender.replaceTrack(newAudioTrack || null);
          if (entry.audioTransceiver && newAudioTrack && entry.audioTransceiver.direction !== 'sendonly') {
            entry.audioTransceiver.direction = 'sendonly';
          }
        } catch (err) {
          console.warn('Failed to replace audio track:', err);
        }
      }
    }
  }

  async handleViewerRequest(viewerId, viewerDevice = 'desktop') {
    if (!this.localStream) return;

    this.removeViewer(viewerId);

    const pc = new RTCPeerConnection({
      iceServers: this.iceServers,
      iceCandidatePoolSize: 4,
    });
    const videoTrack = this.localStream.getVideoTracks()[0] || null;
    const audioTrack = this.localStream.getAudioTracks()[0] || null;

    let videoSender = null;
    let audioSender = null;

    if (videoTrack) {
      const vTransceiver = pc.addTransceiver(videoTrack, {
        direction: 'sendonly',
        streams: [this.localStream],
      });
      // Prioritize H.264 specifically for iOS/Safari (iPhone 8 hardware decoding); let Chrome/Android negotiate freely
      if (viewerDevice === 'ios') {
        prioritizeH264(vTransceiver);
      }
      videoSender = vTransceiver.sender;
    }

    // Add audio transceiver cleanly
    const aTransceiver = audioTrack
      ? pc.addTransceiver(audioTrack, { direction: 'sendonly', streams: [this.localStream] })
      : pc.addTransceiver('audio', { direction: 'inactive' });
    audioSender = aTransceiver.sender;

    const entry = {
      pc,
      videoSender,
      audioSender,
      audioTransceiver: aTransceiver,
      device: viewerDevice,
      pendingCandidates: [],
    };
    this.viewerConns.set(viewerId, entry);
    this.onViewerCountChange(this.viewerConns.size);

    pc.onicecandidate = (event) => {
      if (event.candidate && event.candidate.candidate) {
        this.sendSignal(viewerId, 'streamer', {
          candidate: {
            candidate: event.candidate.candidate,
            sdpMid: event.candidate.sdpMid,
            sdpMLineIndex: event.candidate.sdpMLineIndex,
          },
        });
      }
    };

    const handleState = () => {
      const conn = pc.connectionState;
      const ice = pc.iceConnectionState;
      if (conn === 'connected' || ice === 'connected' || ice === 'completed') {
        this._applySenderParams(pc, videoSender, viewerDevice);
      } else if (conn === 'failed' || conn === 'closed' || ice === 'failed') {
        this.removeViewer(viewerId);
      }
    };
    pc.onconnectionstatechange = handleState;
    pc.oniceconnectionstatechange = handleState;

    try {
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      this.sendSignal(viewerId, 'streamer', {
        sdp: {
          type: pc.localDescription.type,
          sdp: pc.localDescription.sdp,
        },
      });
    } catch (err) {
      console.error('Error creating offer for viewer:', err);
      this.removeViewer(viewerId);
    }
  }

  async _applySenderParams(pc, videoSender, viewerDevice) {
    if (!videoSender || typeof videoSender.getParameters !== 'function') return;
    const preset = QUALITY_PRESETS[this.presetKey] || QUALITY_PRESETS['720p60'];

    // Check if connection is going over a TURN relay so we avoid saturating the relay buffer!
    let isRelay = false;
    try {
      const stats = await pc.getStats();
      const localCands = new Map();
      const remoteCands = new Map();
      stats.forEach((r) => {
        if (r.type === 'local-candidate') localCands.set(r.id, r);
        if (r.type === 'remote-candidate') remoteCands.set(r.id, r);
      });
      stats.forEach((r) => {
        if (r.type === 'candidate-pair' && r.state === 'succeeded' && r.nominated) {
          const lc = localCands.get(r.localCandidateId);
          const rc = remoteCands.get(r.remoteCandidateId);
          if (lc?.candidateType === 'relay' || rc?.candidateType === 'relay') {
            isRelay = true;
          }
        }
      });
    } catch {}

    let maxBitrate = isRelay ? preset.relayBitrate : preset.maxBitrate;
    if (viewerDevice === 'ios') {
      maxBitrate = Math.min(maxBitrate, 3_600_000);
    }

    try {
      const params = videoSender.getParameters();
      if (!params.encodings || params.encodings.length === 0) {
        params.encodings = [{}];
      }
      params.encodings[0].maxBitrate = maxBitrate;
      params.encodings[0].maxFramerate = preset.fps;
      params.encodings[0].priority = 'high';
      params.encodings[0].networkPriority = 'high';
      params.degradationPreference = 'balanced';
      await videoSender.setParameters(params);
    } catch {
      // Fallback without priority fields if browser doesn't support them
      try {
        const params = videoSender.getParameters();
        if (params.encodings && params.encodings[0]) {
          params.encodings[0].maxBitrate = maxBitrate;
          params.encodings[0].maxFramerate = preset.fps;
          params.degradationPreference = 'balanced';
          await videoSender.setParameters(params);
        }
      } catch {}
    }
  }

  removeViewer(viewerId) {
    const entry = this.viewerConns.get(viewerId);
    if (!entry) return;
    try {
      entry.pc.close();
    } catch {}
    this.viewerConns.delete(viewerId);
    this.onViewerCountChange(this.viewerConns.size);
  }

  stopBroadcasting() {
    for (const viewerId of Array.from(this.viewerConns.keys())) {
      this.removeViewer(viewerId);
    }
    this.localStream = null;
  }

  // ===================== VIEWER SIDE =====================

  startWatching(streamerId) {
    this.stopWatching();
    this.watchingStreamerId = streamerId;
    this.viewerPendingCandidates = [];
    this.onViewerStateChange('connecting');
    this.onViewerDetail('Pedindo vídeo ao transmissor...');

    // When watching the native Rust broadcaster (`host-pc`), initiate a recvonly Offer from the browser!
    // That way `webrtc-rs` answers with `a=setup:active` (acting as DTLS Client), completely avoiding
    // Chromium 124+ Post-Quantum fragmented DTLS ClientHello failures (`webrtc-rs/webrtc#595`).
    if (streamerId === 'host-pc') {
      this._startViewerOffer(streamerId);
    }
  }

  async _startViewerOffer(streamerId) {
    const pc = new RTCPeerConnection({
      iceServers: this.iceServers,
      iceCandidatePoolSize: 4,
    });
    this.viewerPc = pc;
    const diag = { offer: true, answer: false, ice: 'new', local: { host: 0, srflx: 0, relay: 0 }, remote: { host: 0, srflx: 0, relay: 0 } };
    this._viewerDiag = diag;

    const updateDiag = (prefix = '') => {
      const summary = `ICE: ${diag.ice} | Env(h:${diag.local.host} s:${diag.local.srflx} r:${diag.local.relay}) Rec(h:${diag.remote.host} s:${diag.remote.srflx} r:${diag.remote.relay})`;
      this.onViewerDetail(prefix ? `${prefix}\n${summary}` : summary);
    };

    const vTrans = pc.addTransceiver('video', { direction: 'recvonly' });
    prioritizeH264(vTrans, true);
    pc.addTransceiver('audio', { direction: 'recvonly' });

    const fallbackStream = new MediaStream();

    pc.ontrack = (event) => {
      const track = event.track;
      if (event.receiver && 'playoutDelayHint' in event.receiver) {
        try {
          event.receiver.playoutDelayHint = 0.075;
        } catch {}
      }
      const stream = (event.streams && event.streams[0]) ? event.streams[0] : fallbackStream;
      if (stream === fallbackStream && !fallbackStream.getTracks().some((t) => t.id === track.id)) {
        fallbackStream.addTrack(track);
      }
      track.onunmute = () => {
        this.onTrackUnmute(track, stream);
      };
      this.onRemoteStream(stream, track.kind);
    };

    pc.onicecandidate = (event) => {
      if (event.candidate && event.candidate.candidate) {
        const c = event.candidate.candidate;
        if (c.includes(' typ host')) diag.local.host++;
        else if (c.includes(' typ srflx')) diag.local.srflx++;
        else if (c.includes(' typ relay')) diag.local.relay++;
        updateDiag('Conectando rede...');
        this.sendSignal(streamerId, 'viewer', {
          candidate: {
            candidate: event.candidate.candidate,
            sdpMid: event.candidate.sdpMid,
            sdpMLineIndex: event.candidate.sdpMLineIndex,
          },
        });
      }
    };

    const syncViewerState = () => {
      const ice = pc.iceConnectionState;
      const conn = pc.connectionState;
      diag.ice = ice;

      if (conn === 'connected' || (!conn && (ice === 'connected' || ice === 'completed'))) {
        this.onViewerStateChange('connected');
        this._startStatsLoop(pc);
      } else if (ice === 'failed' || conn === 'failed') {
        clearInterval(this._statsTimer);
        updateDiag('Conexão de rede falhou (NAT/Firewall).');
        this.onViewerStateChange('failed');
      } else if (ice === 'disconnected' || conn === 'disconnected') {
        updateDiag('Conexão instável, reconectando...');
        this.onViewerStateChange('disconnected');
      } else {
        updateDiag('Estabelecendo conexão de vídeo...');
      }
    };

    pc.oniceconnectionstatechange = syncViewerState;
    pc.onconnectionstatechange = syncViewerState;

    try {
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      this.sendSignal(streamerId, 'viewer', {
        sdp: {
          type: pc.localDescription.type,
          sdp: pc.localDescription.sdp,
        },
      });
      updateDiag('Oferta enviada, aguardando transmissor...');
    } catch (err) {
      console.error('Viewer offer error:', err);
      this.onViewerDetail(`Erro SDP: ${err.message || err}`);
      this.onViewerStateChange('failed');
    }
  }

  stopWatching() {
    clearInterval(this._statsTimer);
    this._statsTimer = null;
    this.viewerPendingCandidates = [];
    if (this.viewerPc) {
      try {
        this.viewerPc.close();
      } catch {}
      this.viewerPc = null;
    }
    this.watchingStreamerId = null;
    this.onStats(null);
  }

  async _flushCandidates(pc, queue) {
    while (queue.length > 0) {
      const cand = queue.shift();
      try {
        await pc.addIceCandidate(new RTCIceCandidate(cand));
      } catch (err) {
        console.warn('Queued ICE candidate error:', err);
      }
    }
  }

  async handleSignal(fromId, role, data) {
    // Broadcaster receives answer / ICE from viewer
    if (role === 'viewer') {
      const entry = this.viewerConns.get(fromId);
      if (!entry) return;
      const pc = entry.pc;

      try {
        if (data.sdp) {
          await pc.setRemoteDescription(new RTCSessionDescription(data.sdp));
          await this._flushCandidates(pc, entry.pendingCandidates);
        } else if (data.candidate) {
          if (pc.remoteDescription && pc.remoteDescription.type) {
            await pc.addIceCandidate(new RTCIceCandidate(data.candidate));
          } else {
            entry.pendingCandidates.push(data.candidate);
          }
        }
      } catch (err) {
        console.warn('Broadcaster signal error:', err);
      }
      return;
    }

    // Viewer receives answer / offer / ICE from streamer
    if (role === 'streamer' && fromId === this.watchingStreamerId) {
      if (data.sdp && data.sdp.type === 'answer') {
        if (this.viewerPc) {
          try {
            await this.viewerPc.setRemoteDescription(new RTCSessionDescription(data.sdp));
            if (this._viewerDiag) this._viewerDiag.answer = true;
            await this._flushCandidates(this.viewerPc, this.viewerPendingCandidates);
          } catch (err) {
            console.error('Viewer setRemoteDescription(answer) error:', err);
            this.onViewerDetail(`Erro SDP: ${err.message || err}`);
            this.onViewerStateChange('failed');
          }
        }
        return;
      }
      if (data.sdp && data.sdp.type === 'offer') {
        if (this.viewerPc) {
          try {
            this.viewerPc.close();
          } catch {}
        }

        const pc = new RTCPeerConnection({
          iceServers: this.iceServers,
          iceCandidatePoolSize: 4,
        });
        this.viewerPc = pc;
        const diag = { offer: true, answer: false, ice: 'new', local: { host: 0, srflx: 0, relay: 0 }, remote: { host: 0, srflx: 0, relay: 0 } };
        this._viewerDiag = diag;

        const updateDiag = (prefix = '') => {
          const summary = `ICE: ${diag.ice} | Env(h:${diag.local.host} s:${diag.local.srflx} r:${diag.local.relay}) Rec(h:${diag.remote.host} s:${diag.remote.srflx} r:${diag.remote.relay})`;
          this.onViewerDetail(prefix ? `${prefix}\n${summary}` : summary);
        };

        const fallbackStream = new MediaStream();
        updateDiag('Oferta recebida, preparando vídeo...');

        pc.ontrack = (event) => {
          const track = event.track;
          // Anti-stutter jitter buffer (~75ms smooth cushion eliminates TURN/4G micro-freezes!)
          if (event.receiver && 'playoutDelayHint' in event.receiver) {
            try {
              event.receiver.playoutDelayHint = 0.075;
            } catch {}
          }

          // Prefer the native synchronized MediaStream from SDP (contains both video & audio tracks upfront,
          // avoiding Chromium bug crbug.com/1045706 where dynamically added audio tracks stay silent!)
          const stream = (event.streams && event.streams[0]) ? event.streams[0] : fallbackStream;
          if (stream === fallbackStream && !fallbackStream.getTracks().some((t) => t.id === track.id)) {
            fallbackStream.addTrack(track);
          }

          track.onunmute = () => {
            this.onTrackUnmute(track, stream);
          };
          this.onRemoteStream(stream, track.kind);
        };

        pc.onicecandidate = (event) => {
          if (event.candidate && event.candidate.candidate) {
            const c = event.candidate.candidate;
            if (c.includes(' typ host')) diag.local.host++;
            else if (c.includes(' typ srflx')) diag.local.srflx++;
            else if (c.includes(' typ relay')) diag.local.relay++;
            updateDiag('Conectando rede...');
            this.sendSignal(fromId, 'viewer', {
              candidate: {
                candidate: event.candidate.candidate,
                sdpMid: event.candidate.sdpMid,
                sdpMLineIndex: event.candidate.sdpMLineIndex,
              },
            });
          }
        };

        const syncViewerState = () => {
          const ice = pc.iceConnectionState;
          const conn = pc.connectionState;
          diag.ice = ice;

          if (ice === 'connected' || ice === 'completed' || conn === 'connected') {
            this.onViewerStateChange('connected');
            this._startStatsLoop(pc);
          } else if (ice === 'failed' || conn === 'failed') {
            clearInterval(this._statsTimer);
            updateDiag('Conexão de rede falhou (NAT/Firewall).');
            this.onViewerStateChange('failed');
          } else if (ice === 'disconnected' || conn === 'disconnected') {
            updateDiag('Conexão instável, reconectando...');
            this.onViewerStateChange('disconnected');
          } else {
            updateDiag('Estabelecendo conexão de vídeo...');
          }
        };

        pc.oniceconnectionstatechange = syncViewerState;
        pc.onconnectionstatechange = syncViewerState;

        try {
          await pc.setRemoteDescription(new RTCSessionDescription(data.sdp));
          for (const c of this.viewerPendingCandidates) {
            const s = c?.candidate || '';
            if (s.includes(' typ host')) diag.remote.host++;
            else if (s.includes(' typ srflx')) diag.remote.srflx++;
            else if (s.includes(' typ relay')) diag.remote.relay++;
          }
          await this._flushCandidates(pc, this.viewerPendingCandidates);
          const answer = await pc.createAnswer();
          // Make browser DTLS passive (`a=setup:passive`) when answering native Rust (`host-pc`),
          // so `webrtc-rs` acts as DTLS Client and avoids Chromium 124+ fragmented PQ ClientHello bug!
          let appliedPassive = false;
          if (fromId === 'host-pc' && answer.sdp && answer.sdp.includes('a=setup:active')) {
            try {
              const passiveSdp = answer.sdp.replace(/a=setup:active/g, 'a=setup:passive');
              await pc.setLocalDescription({ type: answer.type, sdp: passiveSdp });
              appliedPassive = true;
            } catch {
              appliedPassive = false;
            }
          }
          if (!appliedPassive) {
            await pc.setLocalDescription(answer);
          }
          diag.answer = true;
          this.sendSignal(fromId, 'viewer', {
            sdp: {
              type: pc.localDescription.type,
              sdp: pc.localDescription.sdp,
            },
          });
          updateDiag('Resposta enviada, conectando rede...');
        } catch (err) {
          console.error('Viewer answer error:', err);
          this.onViewerDetail(`Erro SDP: ${err.message || err}`);
          this.onViewerStateChange('failed');
        }
      } else if (data.candidate) {
        const s = data.candidate?.candidate || '';
        if (this._viewerDiag) {
          if (s.includes(' typ host')) this._viewerDiag.remote.host++;
          else if (s.includes(' typ srflx')) this._viewerDiag.remote.srflx++;
          else if (s.includes(' typ relay')) this._viewerDiag.remote.relay++;
        }
        if (this.viewerPc && this.viewerPc.remoteDescription && this.viewerPc.remoteDescription.type) {
          try {
            await this.viewerPc.addIceCandidate(new RTCIceCandidate(data.candidate));
          } catch (err) {
            console.warn('Viewer ICE error:', err);
          }
        } else {
          this.viewerPendingCandidates.push(data.candidate);
        }
      }
    }
  }

  _startStatsLoop(pc) {
    clearInterval(this._statsTimer);
    let lastBytes = 0;
    let lastTs = 0;

    this._statsTimer = setInterval(async () => {
      if (!pc || (pc.connectionState !== 'connected' && pc.iceConnectionState !== 'connected' && pc.iceConnectionState !== 'completed')) {
        return;
      }
      try {
        const stats = await pc.getStats();
        let width = 0;
        let height = 0;
        let fps = 0;
        let codec = '';
        let rttMs = null;
        let kbps = 0;
        let route = '';
        const codecs = new Map();
        const localCands = new Map();
        const remoteCands = new Map();

        stats.forEach((report) => {
          if (report.type === 'codec') {
            codecs.set(report.id, report.mimeType || '');
          } else if (report.type === 'local-candidate') {
            localCands.set(report.id, report);
          } else if (report.type === 'remote-candidate') {
            remoteCands.set(report.id, report);
          }
        });

        stats.forEach((report) => {
          if (report.type === 'inbound-rtp' && report.kind === 'video') {
            width = report.frameWidth || 0;
            height = report.frameHeight || 0;
            fps = Math.round(report.framesPerSecond || 0);
            const mime = codecs.get(report.codecId) || '';
            codec = mime.replace(/^video\//i, '').toUpperCase();

            if (lastTs > 0 && report.timestamp > lastTs && typeof report.bytesReceived === 'number') {
              const dt = (report.timestamp - lastTs) / 1000;
              const dBytes = report.bytesReceived - lastBytes;
              if (dt > 0 && dBytes >= 0) {
                kbps = Math.round((dBytes * 8) / dt / 1000);
              }
            }
            lastBytes = report.bytesReceived || 0;
            lastTs = report.timestamp || 0;
          } else if (report.type === 'candidate-pair' && report.state === 'succeeded') {
            if (typeof report.currentRoundTripTime === 'number') {
              rttMs = Math.round(report.currentRoundTripTime * 1000);
            }
            const lc = localCands.get(report.localCandidateId);
            const rc = remoteCands.get(report.remoteCandidateId);
            const isRelay = lc?.candidateType === 'relay' || rc?.candidateType === 'relay';
            const proto = (lc?.relayProtocol || lc?.protocol || '').toUpperCase();
            route = isRelay ? `TURN${proto ? '-' + proto : ''}` : 'P2P';
          }
        });

        this.onStats({ width, height, fps, codec, rttMs, kbps, route });
      } catch {
        // Ignore stats errors on Safari
      }
    }, 1500);
  }
}
