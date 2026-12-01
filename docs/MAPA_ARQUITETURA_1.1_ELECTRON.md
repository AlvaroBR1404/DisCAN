# Mapa Técnico e Arquitetural — DisCAM 1.1 ("Electron / App-Mode")

> **Propósito deste documento:** Servir como mapa completo de engenharia da versão **DisCAM 1.1 (App-Mode / WebView)** antes da migração do transmissor PC para **100% Nativo em Rust (Zero Navegador)**. Caso qualquer comportamento futuro precise ser comparado, depurado ou revertido, todas as rotas, contratos JSON, flags Win32/WASAPI e decisões técnicas estão registradas abaixo.

---

## 1. Visão Geral das Versões Salvas

| Versão | Arquivo de Backup | Arquitetura no PC (Transmissor) | Arquitetura no Celular (Espectadora) | Consumo Médio de RAM no PC |
| :--- | :--- | :--- | :--- | :---: |
| **1.0** | `Discam1.0.zip` | `node.exe` (`server/`) + `DisCAM.AudioAgent.exe` (.NET 10 C#) + Navegador comum | Site Web Coquette Minimalista (`public/index.html`) via Safari/Chrome | ~350 MB – 1 GB+ |
| **1.1 (Esta)** | `Discam1.1-electron.zip` | `DisCAM-Panel.exe` (Motor Rust HTTP/WS/WASAPI/Túnel) + Janela App Chromium isolada (`public/panel.html`) | Site Web Coquette Minimalista (`public/index.html`) via Safari/Chrome | ~140 MB – 230 MB |

---

## 2. Mapa de Pastas e Responsabilidade de Cada Arquivo (v1.1)

### 2.1 Raiz do Projeto
- `DisCAM-Panel.exe` — Binário compilado a partir de `rust-panel/` (`434 KB`, subsistema GUI Windows, sem janelas de terminal).
- `start-discam.bat` — Script legado da v1.0 (inicia `DisCAM.AudioAgent.exe` + `node server/server.js`).
- `start-tunnel.bat` — Script auxiliar que baixa `cloudflared.exe` (se ausente) e abre túnel HTTPS apontando para `http://localhost:3000`.
- `turn-config.json` — Persistência local das credenciais TURN (`standard` ExpressTURN/Metered ou `cloudflare` Realtime TURN).

### 2.2 Motor Rust (`rust-panel/src/`)
- `main.rs` — Ponto de entrada do `DisCAM-Panel.exe`:
  1. Encerra qualquer `DisCAM.AudioAgent.exe` antigo.
  2. Inicia o servidor de compatibilidade de áudio em `127.0.0.1:47821` e o servidor unificado HTTP/WS em `0.0.0.0:3000`.
  3. Inicia `cloudflared.exe tunnel --url http://localhost:3000` oculto (`CREATE_NO_WINDOW = 0x08000000`).
  4. Abre janela isolada Chromium (`msedge.exe --app=http://127.0.0.1:3000/panel --user-data-dir=.panel-runtime --disable-extensions ...`) e encerra todos os subprocessos assim que a janela fecha.
- `ws.rs` — Implementação RFC 6455 completa em Rust puro (handshake SHA-1 + Base64, leitura/escrita de quadros mascarados de 7/16/64 bits, mensagens fragmentadas, `ping`/`pong`, envio binário não-bloqueante `try_send_binary_nonblocking` para áudio tempo real).
- `server.rs` — Servidor HTTP + salas WebRTC + ponte de áudio WASAPI + integração Cloudflare TURN / ExpressTURN + injeção de candidato IPv4 LAN para substituir `.local` (mDNS).
- `wasapi.rs` — Captura nativa Windows 10/11 WASAPI Process Loopback (`ActivateAudioInterfaceAsync` em `"VAD\\Process_Loopback"`), operando em `WAVE_FORMAT_IEEE_FLOAT` (32-bit float, 48 kHz, 2 canais) convertido em tempo real para PCM 16-bit estéreo (`little-endian`).
- `processes.rs` — Snapshot Win32 `CreateToolhelp32Snapshot` para subir na árvore de processos do Electron do Discord (`Discord.exe`, `DiscordPTB.exe`, `DiscordCanary.exe`, `Vesktop.exe`) até o **Root PID** (garantindo que `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` exclua o sub-processo `AudioService` do Discord) + `EnumWindows` para listar janelas/jogos visíveis.
- `tunnel.rs` — Gerenciador do subprocesso `cloudflared.exe`, capturando via `stderr` o domínio dinâmico `https://*.trycloudflare.com`.
- `json_util.rs` — Parser/extrator JSON sem dependências externas.

### 2.3 Frontend Web (`public/`)
- **Para Ela Assistir (Celular / Safari iPhone 8+ / Android):**
  - `index.html` + `css/style.css` + `js/app.js` — Interface **Coquette Minimalista** (paleta porcelana `#FCF9FA` e blush `#D4688A`, fontes *Cormorant Garamond* e *Plus Jakarta Sans*).
  - `js/pip.js` — Controle Picture-in-Picture com 3 níveis de compatibilidade:
    1. `video.webkitSetPresentationMode('picture-in-picture')` (Safari iOS 15/16+ / iPhone 8)
    2. `video.requestPictureInPicture()` (Chrome/Edge/Brave Desktop e Android)
    3. `video.webkitEnterFullscreen()` (Player nativo da Apple no iOS com ícone nativo de PiP)
- **Para Ele Transmitir no PC (Versão 1.1 App-Mode):**
  - `panel.html` + `css/panel.css` + `js/panel.js` — Tema escuro estilo Discord (`#0e0f11` / `#2b2d31` / `#5865f2`), tela compartilhada ocupando `100vw × 100vh` e botões 100% flutuantes com auto-ocultação após 3,5 s de mouse parado + Modo Economia GPU.
- **Módulos Compartilhados:**
  - `js/webrtc.js` — Gerenciador WebRTC com fila de candidatos ICE (`pendingCandidates`), priorização H.264 (`profile-level-id=42e0...`) para iOS, `playoutDelayHint = 0.075` (75 ms anti-engasgo), priorização de TURN UDP sobre TCP e ajuste automático de bitrate em relay.
  - `js/audio-agent.js` + `js/pcm-worklet.js` — Recebe pacotes binários PCM 48 kHz 16-bit estéreo do motor WASAPI e injeta num `MediaStreamAudioDestinationNode` (com `keepAliveGain = 0` conectado ao `audioCtx.destination` para evitar throttling em segundo plano no Chromium).

---

## 3. Contratos de Protocolo (Essencial para Compatibilidade com o Site Dela!)

> **REGRA DE OURO PARA EVOLUÇÕES FUTURAS (v1.2+ Nativo):**
> Qualquer versão futura do transmissor no PC **DEVE** manter exatamente o protocolo HTTP + WebSocket `/ws` abaixo para que o site Coquette (`public/index.html` + `public/js/app.js` + `public/js/webrtc.js`) continue funcionando sem quebrar nada no celular dela!

### 3.1 Endpoints HTTP (Porta `3000`)
- `GET /` e `GET /sala/<roomId>` → serve `public/index.html` (site Coquette da espectadora).
- `GET /api/health` → `{"ok": true, "engine": "..."}`
- `GET /api/tunnel` → `{"url": "https://xxxx.trycloudflare.com", "status": "ready"}`
- `GET /api/ice-config` → `{"iceServers": [...], "hasCustomTurn": true|false}`
- `GET /api/turn-config` e `POST /api/turn-config` → lê/salva `turn-config.json`:
  ```json
  {
    "provider": "standard | cloudflare",
    "urls": "turn:free.expressturn.com:3478",
    "username": "...",
    "credential": "...",
    "cfKeyId": "...",
    "cfApiToken": "..."
  }
  ```

### 3.2 Mensagens WebSocket de Sinalização (`ws://<host>:3000/ws`)
1. **Servidor → Cliente ao conectar:**
   `{"type": "welcome", "peerId": "p1..."}`
2. **Cliente → Servidor (entrar na sala):**
   `{"type": "join", "roomId": "sala-principal", "name": "Nome", "device": "ios|mobile|desktop"}`
3. **Servidor → Cliente (estado inicial da sala):**
   `{"type": "room-state", "roomId": "...", "selfId": "...", "peers": [{ "id", "name", "device", "isStreaming", "streamMeta", "joinedAt" }]}`
4. **Eventos de transmissão:**
   - `stream-started`: `{"type": "stream-started", "streamerId": "...", "streamerName": "...", "meta": {"label": "Tela", "resolution": "720p", "fps": 60, "discordMuted": true, "audioSource": "exclude-discord", "hasAudio": true}}`
   - `stream-meta-updated`: `{"type": "stream-meta-updated", "streamerId": "...", "meta": {...}}`
   - `stream-stopped`: `{"type": "stream-stopped", "streamerId": "..."}`
5. **Fluxo WebRTC Espectadora ↔ Transmissor:**
   - Espectadora envia: `{"type": "watch-request", "streamerId": "..."}`
   - Transmissor recebe `{"type": "viewer-request", "viewerId": "...", "viewerName": "...", "viewerDevice": "ios|mobile|desktop"}`
   - Transmissor cria `RTCPeerConnection` (`video/H264` + `audio/opus`), gera `offer` SDP e envia:
     `{"type": "signal", "targetId": "<viewerId>", "role": "streamer", "data": {"sdp": {"type": "offer", "sdp": "..."}}}`
   - Espectadora responde com `answer` SDP:
     `{"type": "signal", "targetId": "<streamerId>", "role": "viewer", "data": {"sdp": {"type": "answer", "sdp": "..."}}}`
   - Ambos trocam candidatos ICE:
     `{"type": "signal", "targetId": "...", "role": "streamer|viewer", "data": {"candidate": {"candidate": "...", "sdpMid": "...", "sdpMLineIndex": 0}}}`

---

## 4. Como Restaurar Exatamente Esta Versão (Rollback para 1.1)

Caso deseje voltar exatamente para a arquitetura **DisCAM 1.1 ("Electron / App-Mode")**:
1. Extraia o arquivo `Discam1.1-electron.zip`.
2. Execute `DisCAM-Panel.exe` — nenhuma dependência adicional é necessária.
3. Para recompilar o código Rust da v1.1 manualmente:
   ```bat
   call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
   cd rust-panel
   cargo build --release
   copy /Y target\release\discam-panel.exe ..\DisCAM-Panel.exe
   ```
