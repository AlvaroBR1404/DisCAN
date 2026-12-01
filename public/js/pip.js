/**
 * DisCAM Cross-Platform Picture-in-Picture (PiP) Manager
 * Built specifically to support iPhone 8 (Safari iOS 16) as well as Desktop browsers.
 */
export class PipManager {
  constructor(videoEl, callbacks = {}) {
    this.video = videoEl;
    this.onStateChange = callbacks.onStateChange || (() => {});
    this.onInfo = callbacks.onInfo || (() => {});
    this.isInPip = false;

    this._bindEvents();
  }

  static isIOS() {
    const ua = navigator.userAgent || '';
    return /iPhone|iPad|iPod/i.test(ua) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
  }

  getCapabilities() {
    const v = this.video;
    const webkitPip =
      typeof v.webkitSupportsPresentationMode === 'function' &&
      v.webkitSupportsPresentationMode('picture-in-picture');
    const standardPip =
      Boolean(document.pictureInPictureEnabled) &&
      typeof v.requestPictureInPicture === 'function' &&
      !v.disablePictureInPicture;
    const webkitFullscreen = typeof v.webkitEnterFullscreen === 'function';

    return {
      webkitPip,
      standardPip,
      webkitFullscreen,
      supported: webkitPip || standardPip || webkitFullscreen,
    };
  }

  _bindEvents() {
    const v = this.video;

    // Standard W3C PiP events (Desktop Chrome/Edge/Safari macOS)
    v.addEventListener('enterpictureinpicture', () => {
      this.isInPip = true;
      this.onStateChange(true);
    });
    v.addEventListener('leavepictureinpicture', () => {
      this.isInPip = false;
      this.onStateChange(false);
    });

    // Safari iOS / WebKit presentation mode events (iPhone 8 / iOS 15-16+)
    v.addEventListener('webkitpresentationmodechanged', () => {
      const mode = v.webkitPresentationMode;
      this.isInPip = mode === 'picture-in-picture';
      this.onStateChange(this.isInPip);
    });
  }

  async toggle() {
    const v = this.video;
    if (!v.srcObject || v.readyState < 1) {
      this.onInfo('Aguarde o vídeo carregar antes de ativar o PiP.');
      return false;
    }

    // Ensure playback is active before invoking PiP (strict Safari iOS requirement)
    if (v.paused) {
      try {
        await v.play();
      } catch {
        // Continue to try PiP / fullscreen
      }
    }

    const caps = this.getCapabilities();

    // 1) Safari iOS / WebKit native PiP (best path for iPhone 8 Safari!)
    if (caps.webkitPip && typeof v.webkitSetPresentationMode === 'function') {
      try {
        const nextMode =
          v.webkitPresentationMode === 'picture-in-picture' ? 'inline' : 'picture-in-picture';
        v.webkitSetPresentationMode(nextMode);
        return true;
      } catch (err) {
        console.warn('webkitSetPresentationMode failed:', err);
      }
    }

    // 2) Standard W3C PiP (Chrome, Edge, modern Safari)
    if (caps.standardPip) {
      try {
        if (document.pictureInPictureElement === v) {
          await document.exitPictureInPicture();
        } else {
          await v.requestPictureInPicture();
        }
        return true;
      } catch (err) {
        console.warn('requestPictureInPicture failed:', err);
      }
    }

    // 3) iPhone Safari fallback: Native Fullscreen player (supports Apple's PiP icon + Home button PiP)
    if (caps.webkitFullscreen) {
      try {
        v.webkitEnterFullscreen();
        this.onInfo(
          'Player nativo aberto! Toque no ícone de PiP no canto superior ou aperte o botão Home para assistir em janela flutuante.'
        );
        return true;
      } catch (err) {
        console.warn('webkitEnterFullscreen failed:', err);
      }
    }

    if (PipManager.isIOS()) {
      this.onInfo(
        'No iPhone 8, abra o DisCAM pelo Safari e verifique se "Picture in Picture" está ativo em Ajustes > Geral.'
      );
    } else {
      this.onInfo('Seu navegador não suporta Picture-in-Picture para este vídeo.');
    }
    return false;
  }

  async enterFullscreen(containerEl) {
    const v = this.video;
    // On iOS Safari, video.webkitEnterFullscreen() gives the native Apple player with built-in PiP support!
    if (PipManager.isIOS() && typeof v.webkitEnterFullscreen === 'function') {
      try {
        v.webkitEnterFullscreen();
        return;
      } catch {}
    }

    const target = containerEl || v;
    if (document.fullscreenElement) {
      await document.exitFullscreen().catch(() => {});
    } else if (target.requestFullscreen) {
      await target.requestFullscreen().catch(() => {});
    } else if (target.webkitRequestFullscreen) {
      target.webkitRequestFullscreen();
    } else if (typeof v.webkitEnterFullscreen === 'function') {
      v.webkitEnterFullscreen();
    }
  }
}
