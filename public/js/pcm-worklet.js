/**
 * DisCAM PCM AudioWorkletProcessor
 * Receives interleaved 16-bit signed PCM stereo frames (48 kHz)
 * from the Windows WASAPI Audio Agent and feeds a jitter-safe ring buffer.
 */
class DisCamPcmProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    // 48000 samples/sec * 0.5 sec capacity per channel = 24000 frames
    this.capacity = 24000;
    this.leftBuf = new Float32Array(this.capacity);
    this.rightBuf = new Float32Array(this.capacity);
    this.writeIdx = 0;
    this.readIdx = 0;
    this.available = 0;
    this.muted = false;
    this.gain = 1.0;

    // Anti-drift thresholds (in stereo frames @ 48 kHz)
    // Target ~35ms (1680 frames), max ~120ms (5760 frames)
    this.maxBufferedFrames = 5760;
    this.trimTargetFrames = 1440;

    this._meterCounter = 0;
    this._peakAcc = 0;

    this.port.onmessage = (event) => {
      const msg = event.data;
      if (!msg) return;

      if (msg.type === 'pcm' && msg.buffer) {
        const samples = new Int16Array(msg.buffer);
        const frames = Math.floor(samples.length / 2);

        for (let i = 0; i < frames; i++) {
          const l = samples[i * 2] / 32768.0;
          const r = samples[i * 2 + 1] / 32768.0;

          if (this.available < this.capacity) {
            this.leftBuf[this.writeIdx] = l;
            this.rightBuf[this.writeIdx] = r;
            this.writeIdx = (this.writeIdx + 1) % this.capacity;
            this.available++;
          } else {
            // Buffer full: overwrite oldest
            this.leftBuf[this.writeIdx] = l;
            this.rightBuf[this.writeIdx] = r;
            this.writeIdx = (this.writeIdx + 1) % this.capacity;
            this.readIdx = (this.readIdx + 1) % this.capacity;
          }
        }

        // Keep latency tight by dropping excess backlog if drift builds up
        if (this.available > this.maxBufferedFrames) {
          const drop = this.available - this.trimTargetFrames;
          this.readIdx = (this.readIdx + drop) % this.capacity;
          this.available -= drop;
        }
      } else if (msg.type === 'mute') {
        this.muted = Boolean(msg.value);
      } else if (msg.type === 'gain') {
        this.gain = Math.max(0, Math.min(2.5, Number(msg.value) || 1.0));
      } else if (msg.type === 'clear') {
        this.readIdx = 0;
        this.writeIdx = 0;
        this.available = 0;
      }
    };
  }

  process(_inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length === 0) return true;

    const outL = output[0];
    const outR = output.length > 1 ? output[1] : null;
    const blockLen = outL.length;

    let blockPeak = 0;

    for (let i = 0; i < blockLen; i++) {
      if (this.available > 0) {
        let l = this.leftBuf[this.readIdx];
        let r = this.rightBuf[this.readIdx];
        this.readIdx = (this.readIdx + 1) % this.capacity;
        this.available--;

        if (this.muted) {
          l = 0;
          r = 0;
        } else if (this.gain !== 1.0) {
          l = Math.max(-1, Math.min(1, l * this.gain));
          r = Math.max(-1, Math.min(1, r * this.gain));
        }

        outL[i] = l;
        if (outR) outR[i] = r;

        const amp = Math.max(Math.abs(l), Math.abs(r));
        if (amp > blockPeak) blockPeak = amp;
      } else {
        outL[i] = 0;
        if (outR) outR[i] = 0;
      }
    }

    if (blockPeak > this._peakAcc) this._peakAcc = blockPeak;
    this._meterCounter++;

    // Post RMS/peak meter roughly 15 times per second (~25 blocks of 128 samples @ 48kHz)
    if (this._meterCounter >= 25) {
      this.port.postMessage({ type: 'level', level: this._peakAcc });
      this._peakAcc = 0;
      this._meterCounter = 0;
    }

    return true;
  }
}

registerProcessor('discam-pcm-processor', DisCamPcmProcessor);
