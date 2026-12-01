/**
 * DisCAM Local Windows Audio Agent Client
 * Connects to ws://127.0.0.1:47821 (DisCAM.AudioAgent.exe) to receive
 * WASAPI Process Loopback audio (excluding Discord.exe or isolating a specific game/app)
 * and turns it into a clean WebRTC-ready MediaStreamAudioTrack.
 */
const AGENT_WS_URL = 'ws://127.0.0.1:47821/ws';

export class AudioAgentClient {
  constructor(callbacks = {}, customUrl = AGENT_WS_URL) {
    this.wsUrl = customUrl;
    this.onStatusChange = callbacks.onStatusChange || (() => {});
    this.onAppsUpdated = callbacks.onAppsUpdated || (() => {});
    this.onLevel = callbacks.onLevel || (() => {});
    this.onCaptureState = callbacks.onCaptureState || (() => {});

    this.ws = null;
    this.connected = false;
    this.capturing = false;
    this.mode = 'exclude-discord'; // 'exclude-discord' | 'include-process' | 'system' | 'off'
    this.targetPid = 0;
    this.discordDetected = false;
    this.discordProcessName = '';
    this.discordPid = 0;
    this.apps = [];
    this.muted = false;

    this.audioCtx = null;
    this.workletNode = null;
    this.destinationNode = null;
    this._reconnectTimer = null;
    this._shouldReconnect = false;
  }

  startAutoConnect() {
    this._shouldReconnect = true;
    this._connect();
  }

  stopAutoConnect() {
    this._shouldReconnect = false;
    clearTimeout(this._reconnectTimer);
    if (this.ws) {
      try {
        this.ws.close();
      } catch {}
      this.ws = null;
    }
  }

  _connect() {
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }

    try {
      const ws = new WebSocket(this.wsUrl);
      ws.binaryType = 'arraybuffer';
      this.ws = ws;

      ws.onopen = () => {
        this.connected = true;
        this._emitStatus();
        this.refreshApps();
      };

      ws.onmessage = (event) => {
        if (event.data instanceof ArrayBuffer) {
          if (this.workletNode) {
            this.workletNode.port.postMessage(
              { type: 'pcm', buffer: event.data },
              [event.data]
            );
          }
          return;
        }

        let msg;
        try {
          msg = JSON.parse(event.data);
        } catch {
          return;
        }

        if (msg.type === 'status') {
          this.discordDetected = Boolean(msg.discordDetected);
          this.discordProcessName = msg.discordProcessName || '';
          this.discordPid = Number(msg.discordPid || 0);
          this.capturing = Boolean(msg.capturing);
          if (msg.mode) this.mode = msg.mode;
          if (typeof msg.targetPid === 'number') this.targetPid = msg.targetPid;
          this._emitStatus();
          this.onCaptureState({
            capturing: this.capturing,
            mode: this.mode,
            discordDetected: this.discordDetected,
            discordProcessName: this.discordProcessName,
            activeLabel: msg.activeLabel || '',
            error: msg.error || '',
          });
        } else if (msg.type === 'apps') {
          this.apps = Array.isArray(msg.apps) ? msg.apps : [];
          this.discordDetected = Boolean(msg.discordDetected);
          this.discordProcessName = msg.discordProcessName || '';
          this.discordPid = Number(msg.discordPid || 0);
          this.onAppsUpdated(this.apps);
          this._emitStatus();
        }
      };

      ws.onclose = () => {
        const wasConnected = this.connected;
        this.connected = false;
        this.capturing = false;
        this.ws = null;
        if (wasConnected) {
          this._emitStatus();
        }
        if (this._shouldReconnect) {
          clearTimeout(this._reconnectTimer);
          this._reconnectTimer = setTimeout(() => this._connect(), 3500);
        }
      };

      ws.onerror = () => {
        // Handled quietly in onclose
      };
    } catch {
      if (this._shouldReconnect) {
        clearTimeout(this._reconnectTimer);
        this._reconnectTimer = setTimeout(() => this._connect(), 3500);
      }
    }
  }

  _emitStatus() {
    this.onStatusChange({
      connected: this.connected,
      capturing: this.capturing,
      mode: this.mode,
      targetPid: this.targetPid,
      discordDetected: this.discordDetected,
      discordProcessName: this.discordProcessName,
      discordPid: this.discordPid,
    });
  }

  _send(payload) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(payload));
      return true;
    }
    return false;
  }

  refreshApps() {
    this._send({ type: 'list-apps' });
  }

  async ensureAudioTrack() {
    if (!this.audioCtx) {
      const AudioCtx = window.AudioContext || window.webkitAudioContext;
      this.audioCtx = new AudioCtx({ sampleRate: 48000, latencyHint: 'interactive' });
      await this.audioCtx.audioWorklet.addModule('/js/pcm-worklet.js');
      this.workletNode = new AudioWorkletNode(this.audioCtx, 'discam-pcm-processor', {
        numberOfInputs: 0,
        numberOfOutputs: 1,
        outputChannelCount: [2],
      });
      this.workletNode.port.onmessage = (event) => {
        if (event.data?.type === 'level') {
          this.onLevel(event.data.level);
        }
      };
      this.destinationNode = this.audioCtx.createMediaStreamDestination();
      this.workletNode.connect(this.destinationNode);

      // Keep Chromium's hardware audio clock actively pulling the AudioWorklet
      // even when this browser tab is in the background behind a fullscreen game!
      this.keepAliveGain = this.audioCtx.createGain();
      this.keepAliveGain.gain.value = 0;
      this.workletNode.connect(this.keepAliveGain);
      this.keepAliveGain.connect(this.audioCtx.destination);
    }

    if (this.audioCtx.state === 'suspended') {
      await this.audioCtx.resume();
    }

    this.workletNode.port.postMessage({ type: 'mute', value: this.muted });
    return this.destinationNode.stream.getAudioTracks()[0];
  }

  async startCapture(mode = 'exclude-discord', targetPid = 0) {
    this.mode = mode;
    this.targetPid = Number(targetPid || 0);
    if (!this.connected) {
      return null;
    }
    const track = await this.ensureAudioTrack();
    this.workletNode?.port.postMessage({ type: 'clear' });
    this._send({
      type: 'start',
      mode: this.mode,
      targetPid: this.targetPid,
    });
    return track;
  }

  switchMode(mode, targetPid = 0) {
    this.mode = mode;
    this.targetPid = Number(targetPid || 0);
    if (!this.connected) return false;
    this.workletNode?.port.postMessage({ type: 'clear' });
    if (mode === 'off') {
      this._send({ type: 'stop' });
      return true;
    }
    return this._send({
      type: 'start',
      mode: this.mode,
      targetPid: this.targetPid,
    });
  }

  stopCapture() {
    this.capturing = false;
    this._send({ type: 'stop' });
    this.workletNode?.port.postMessage({ type: 'clear' });
    this.onLevel(0);
  }

  setMuted(muted) {
    this.muted = Boolean(muted);
    this.workletNode?.port.postMessage({ type: 'mute', value: this.muted });
  }

  destroyAudioPipeline() {
    this.stopCapture();
    if (this.audioCtx) {
      this.audioCtx.close().catch(() => {});
      this.audioCtx = null;
      this.workletNode = null;
      this.destinationNode = null;
    }
  }
}
