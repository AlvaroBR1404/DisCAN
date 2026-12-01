# Mapa Técnico e Arquitetural — DisCAM 1.2 ("100% Nativo em Rust — Zero Navegador no PC")

> **Propósito deste documento:** Mapear toda a arquitetura da versão **1.2 Native** (`rust-native/`), onde o transmissor no Windows deixa de usar qualquer motor de navegador (zero Electron, zero Chromium, zero WebView2) e passa a executar captura de tela, codificação H.264, captura de áudio sem Discord, codificação Opus, servidor WebRTC/TURN e interface gráfica **100% nativamente em Rust + APIs Win32/DirectX/Media Foundation**, mantendo **100% de compatibilidade** com o site Coquette Minimalista no iPhone (Safari) e Android.

---

## 1. Evolução e Mapa de Backups do Projeto

| Versão | Arquivo / Pasta | Como funciona no PC | Como funciona no Celular Dela | Consumo Médio de RAM |
| :--- | :--- | :--- | :--- | :---: |
| **1.0** | `Discam1.0.zip` | `node.exe` + `DisCAM.AudioAgent.exe` (.NET 10) + Navegador comum | Site Web Coquette (`public/index.html`) | ~350 MB – 1 GB+ |
| **1.1** | `Discam1.1-electron.zip` (`rust-panel/`) | Motor Rust + Janela App Chromium isolada (`msedge --app`) | Site Web Coquette (`public/index.html`) | ~140 MB – 230 MB |
| **1.2 (Selado)** | `Discam 1.2 (Rust).zip` (`rust-native/`) | **100% Nativo em Rust** (Win32 GUI + DXGI Multi-GPU + Media Foundation H.264 + WASAPI + Opus + `webrtc-rs`) | Site Web Coquette (`public/index.html`) — **inalterado!** | **~1–18 MB espera / ~98 MB transmitindo GPU** |

---

## 2. Mapa dos Módulos de `rust-native/src/`

1. **`main.rs` — Orquestrador e Auto-Teste (`--self-test`)**
   - Inicializa um runtime `tokio` enxuto de apenas **2 worker threads** (evita alocar dezenas de threads ociosas).
   - Inicia o servidor HTTP/WebSocket na porta `3000` (`rtc_server.rs`), dispara o `cloudflared.exe` silencioso (`tunnel.rs`) e abre o loop de mensagens da janela Win32 nativa (`gui.rs`).
   - Possui o modo de verificação `DisCAM-Panel.exe --self-test` que valida descoberta de monitores/janelas, encoder H.264 Media Foundation, captura WASAPI + Opus e mede o consumo real de RAM (`Working Set`).

2. **`capture.rs` — Captura Nativa de Monitores e Janelas + Escalonador BT.709 NV12**
   - **Monitores (`CaptureSource::Monitor`):** usa **DXGI Desktop Duplication (`IDXGIOutputDuplication`)** direto na GPU (`D3D11_USAGE_STAGING` reutilizada quadro a quadro sem realocar memória), com fallback automático para `BitBlt(SRCCOPY | CAPTUREBLT)` caso ocorra troca de permissão/UAC. Quando os pixels da tela não mudam (`DXGI_ERROR_WAIT_TIMEOUT`), evita cópia desnecessária na GPU.
   - **Janelas / Jogos (`CaptureSource::Window`):** usa `PrintWindow(hwnd, dc, PW_RENDERFULLCONTENT = 2)` (capaz de capturar janelas aceleradas por DirectX/OpenGL no Windows 10/11) com fallback `BitBlt`.
   - **Conversão BGRA → NV12 (`bgra_to_nv12_scaled`):** aritmética inteira de ponto fixo (BT.709 `16..235`) em buffer único pré-alocado, com *letterbox* automático preservando proporção e alinhamento par para subamostragem `4:2:0`.
   - **Prévia Enxuta:** gera prévia reduzida (`máx. 960×540`, ~2 MB) apenas quando o **Modo Economia** está desligado; com **Modo Economia** ativo, pula 100% do cálculo de prévia.

3. **`h264_mf.rs` — Encoder Nativo Windows Media Foundation H.264 (`IMFTransform`)**
   - Utiliza `MFTEnumEx` (`MFT_CATEGORY_VIDEO_ENCODER`) buscando MFTs de hardware da GPU (NVENC / AMD AMF / Intel QuickSync com desbloqueio `MF_TRANSFORM_ASYNC_UNLOCK`) e fallback garantido para o encoder H.264 nativo do Windows (`CMSH264EncoderMFT`).
   - Configurado em **Constrained Baseline (`eAVEncH264VProfile_Base = 66`)** + `CODECAPI_AVLowLatencyMode = true` + GOP de 2 segundos — decodificado por hardware no **iPhone 8 (Safari iOS 16)** e Android sem B-frames.
   - Extrai e guarda os cabeçalhos `SPS` (NAL 7) e `PPS` (NAL 8), injetando-os antes de todo quadro `IDR` (NAL 5) e expondo `force_keyframe()` (`CODECAPI_AVEncVideoForceKeyFrame = 1`) acionado automaticamente quando alguém entra na sala ou envia `PictureLossIndication` (PLI).

4. **`wasapi.rs` + `opus_enc.rs` — Áudio Sem Eco do Discord em Opus Estéreo 48 kHz**
   - `wasapi.rs`: captura `VAD\Process_Loopback` em `WAVE_FORMAT_IEEE_FLOAT` (48 kHz estéreo) convertendo para `i16`. Exclui a raiz da árvore de processos do `Discord.exe` (`ExcludeProcessTree`) ou isola apenas o PID do jogo escolhido (`IncludeProcessTree`).
   - `opus_enc.rs`: acumula quadros exatos de `20 ms` (`960` amostras estéreo) e codifica via `libopus` estático (`128 kbps`, `inband_fec = true`) direto para a `TrackLocalStaticSample` do WebRTC.

5. **`rtc_server.rs` — Servidor HTTP + Sinalização + Broadcaster WebRTC Nativo (`webrtc-rs`)**
   - Mantém **100% do protocolo HTTP e WebSocket (`/ws`)**, servindo `public/index.html` (site Coquette Minimalista dela).
   - Registra o próprio PC nativo como participante `host-pc` na sala.
   - **Negociação RFC 5763 (Navegador Oferta → Rust Responde como DTLS Client `a=setup:active`):** o navegador cria a oferta `recvonly` (usando `RTCRtpReceiver.getCapabilities`) e o `DisCAM-Panel.exe` responde como DTLS Client, evitando o bug de `ClientHello` pós-quântico fragmentado do Chromium 124+ (`webrtc-rs/webrtc#595`).
   - Cada espectador recebe suas próprias instâncias dedicadas de `TrackLocalStaticSample` (`video/H264` e `audio/opus`), com envio liberado apenas quando `RTCPeerConnectionState::Connected` (DTLS/SRTP ativo) garantindo que o primeiro pacote de vídeo seja sempre `SPS + PPS + IDR`.
   - Inclui o teste ponta-a-ponta `DisCAM-Panel.exe --e2e-test` que valida decodificação real H.264 `1280×720` + Opus dentro do próprio Brave headless.

6. **`gui.rs` — Janela Win32 Nativa Estilo Discord com Botões Flutuantes**
   - Construída direto sobre `CreateWindowExW` + `CreateDIBSection` (32-bit ARGB double-buffered) + fontes ClearType `Segoe UI` com suporte High-DPI (`PER_MONITOR_AWARE_V2`).
   - **100% da área da janela** exibe a tela compartilhada, com controles flutuantes translúcidos que somem suavemente após 3,6 s sem mexer o mouse:
     - Topo esquerdo: `AO VIVO`, `# sala`, `Discord Mutado`, `Copiar Link HTTPS` (direto para a área de transferência do Windows) e medidor ao vivo **`RAM: XX MB`**.
     - Topo direito: status `TURN` + botão/card flutuante de **Membros na Sala**.
     - Base central: `Selecionar/Trocar Tela` (abre modal listando todos os Monitores e Jogos/Janelas abertas), `Sem Discord ▾` (menu de modos de áudio), `Som ON/Mudo` com barra verde de volume, `Qualidade/FPS ▾` (`480p · 24` até `Original · 60`), `Economia` e `Encerrar`.

---

## 3. Como Recompilar `rust-native` Manualmente

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
set "PATH=%PATH%;C:\Program Files\Microsoft Visual Studio\18\Community\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin"
set "CMAKE_POLICY_VERSION_MINIMUM=3.5"
cd rust-native
cargo build --release --offline
copy /Y target\release\discam-native.exe ..\DisCAM-Panel.exe
```
