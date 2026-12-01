# DisCAM

> Compartilhamento de tela de baixa latência para Windows, com **áudio sem eco do Discord** e visualização no celular (iPhone/Android) **sem instalar nada**.

![Rust](https://img.shields.io/badge/Rust-native-orange) ![Platform](https://img.shields.io/badge/Windows-10%2F11-blue) ![WebRTC](https://img.shields.io/badge/WebRTC-H.264%20%2B%20Opus-green) ![License](https://img.shields.io/badge/license-MIT-lightgrey)

O DisCAM transmite sua tela (ou uma janela/jogo) do PC para quem abrir um link no navegador, incluindo **Safari no iPhone** com **Picture-in-Picture**. Ao transmitir numa call do Discord, o áudio do próprio Discord é **removido da captura** para que os espectadores não ouçam a própria voz de volta (eco).

## Sumário
- [Recursos](#recursos)
- [Como funciona](#como-funciona)
- [Requisitos](#requisitos)
- [Instalação e compilação](#instalação-e-compilação)
- [Uso](#uso)
- [Configuração de rede (TURN)](#configuração-de-rede-turn)
- [Variáveis de ambiente](#variáveis-de-ambiente)
- [Estrutura do repositório](#estrutura-do-repositório)
- [Solução de problemas](#solução-de-problemas)
- [Segurança e privacidade](#segurança-e-privacidade)
- [Versões](#versões)
- [Licença](#licença)

## Recursos
- 🖥️ **Painel 100% nativo em Rust** (Win32): sem Electron, sem Chromium, sem WebView. ~1–18 MB de RAM em espera e ~100 MB transmitindo.
- 🎞️ **Captura por GPU** (DXGI Desktop Duplication) de monitores ou janelas, com cursor do mouse real.
- 🎬 **Encoder H.264 por hardware** (Windows Media Foundation, Constrained Baseline, baixa latência).
- 🔇 **Áudio isolado**: WASAPI Process Loopback exclui o `Discord.exe` (ou captura só um jogo) e codifica em **Opus** estéreo 48 kHz.
- 📱 **Espectador sem instalação**: site web em `public/`, com PiP, ajuste de volume e qualidade.
- 🌐 **Link HTTPS automático** via Cloudflare Quick Tunnel (grátis, sem abrir portas no roteador).
- 🔁 **TURN opcional** (ExpressTURN ou Cloudflare Realtime) para redes 4G/5G/CGNAT.
- 📉 Presets de `480p/24` até `1080p/60` e **Modo Economia** (pausa a prévia local).
- 🗕 Minimiza para a **bandeja do sistema** mantendo a transmissão.

## Como funciona
```text
 PC (DisCAM-Panel.exe, Rust)                               Celular / outro PC
 ┌──────────────────────────────────────────┐              ┌──────────────────────┐
 │ DXGI → H.264 (Media Foundation) ─┐       │   WebRTC     │  Navegador           │
 │ WASAPI (sem Discord) → Opus ─────┼─ webrtc-rs ═════════════►  public/index.html  │
 │ HTTP + WebSocket (sinalização)   │       │  (via túnel) │  (H.264 + Opus + PiP)│
 └──────────────────────────────────────────┘              └──────────────────────┘
            ▲ cloudflared (link https://*.trycloudflare.com)
```
A sinalização (salas, oferta/resposta SDP, ICE) usa WebSocket na porta local `3000`.

## Requisitos
- Windows 10 (2004+) ou 11, 64 bits. O isolamento de áudio por processo exige o **Windows 10 build 20348+/Windows 11**.
- GPU com encoder H.264 (NVIDIA/AMD/Intel). Sem GPU compatível, usa o encoder de software do Windows.
- [`cloudflared`](https://github.com/cloudflare/cloudflared/releases) (para o link HTTPS).
- Para **compilar**: [Rust](https://rustup.rs) (toolchain MSVC) e **Visual Studio Build Tools** (C++), mais **CMake** e **Ninja** (usados para compilar o `libopus`).

## Instalação e compilação
```bat
git clone https://github.com/SEU-USUARIO/DisCAM.git
cd DisCAM
```

1. **Baixe o `cloudflared`** para a raiz do projeto. Rode `start-tunnel.bat` uma vez (ele baixa o executável) ou use `winget install --id Cloudflare.cloudflared`.
2. **Configure o TURN (opcional)**:
   ```bat
   copy turn-config.example.json turn-config.json
   ```
   Edite `turn-config.json` com suas credenciais (veja [TURN](#configuração-de-rede-turn)). Este arquivo **não é versionado**.
3. **Compile o painel nativo** num *Developer Command Prompt for VS* (ou após `vcvars64.bat`):
   ```bat
   set CMAKE_GENERATOR=Ninja
   set CMAKE_POLICY_VERSION_MINIMUM=3.5
   cd rust-native
   cargo build --release
   copy /Y target\release\discam-native.exe ..\DisCAM-Panel.exe
   ```
4. **Autoteste** (opcional): `DisCAM-Panel.exe --self-test` valida monitores, encoder H.264, áudio Opus e a negociação WebRTC.

## Uso
1. Abra `DisCAM-Panel.exe` (deve ficar ao lado da pasta `public/`).
2. Aguarde o túnel subir e clique em **Copiar Link**.
3. Clique em **Selecionar Tela** e escolha o monitor ou a janela/jogo.
4. Envie o link para quem vai assistir (ex.: `https://xxxx.trycloudflare.com/sala/sala-principal`). No iPhone, abra pelo **Safari**.
5. Controles flutuantes: mutar Discord, modo de áudio, qualidade/FPS, Modo Economia, membros da sala e encerrar.

> O link do Cloudflare Quick Tunnel **muda a cada execução**. Gere e envie um novo link sempre que reabrir o app.

## Configuração de rede (TURN)
Em redes normais o vídeo vai direto (P2P). Em **4G/5G ou redes restritas (CGNAT)** é necessário um servidor TURN:

| Provedor | Como configurar |
| :--- | :--- |
| **TURN padrão** (ex.: ExpressTURN) | `provider: "standard"`, `urls: "turn:host:3478"`, `username`, `credential` |
| **Cloudflare Realtime TURN** | `provider: "cloudflare"`, `cfKeyId`, `cfApiToken` |

Preencha `turn-config.json` (modelo em [`turn-config.example.json`](turn-config.example.json)) ou configure pela interface web do site.

## Variáveis de ambiente
| Variável | Descrição | Padrão |
| :--- | :--- | :--- |
| `DISCAM_NAME` | Nome exibido do transmissor na sala | `Host` |

## Estrutura do repositório
```text
DisCAM/
├── rust-native/          # Painel nativo v1.2 (código principal)
│   └── src/              # capture, h264_mf, wasapi, opus_enc, rtc_server, gui, tunnel...
├── public/               # Site do espectador (HTML/CSS/JS) servido pelo painel
├── docs/                 # Mapas de arquitetura (1.1 e 1.2)
├── rust-panel/           # Painel v1.1 (modo app/Chromium) — legado
├── audio-agent/          # Agente de áudio C# (.NET) — v1.0, legado
├── server/               # Servidor Node.js — v1.0, legado
├── start-tunnel.bat      # Baixa/abre o cloudflared
├── turn-config.example.json
└── LICENSE
```
Detalhes técnicos em [`docs/MAPA_ARQUITETURA_1.2_NATIVE.md`](docs/MAPA_ARQUITETURA_1.2_NATIVE.md).

## Solução de problemas
| Sintoma | O que fazer |
| :--- | :--- |
| Tela preta no celular | Gere um **link novo** e recarregue; confirme que o túnel está `ready`; teste com TURN configurado. |
| Não conecta no 4G/5G | Configure um servidor TURN (seção acima). |
| Sem áudio | Verifique o modo de áudio no painel e toque em **Ativar som** no site (política do navegador). |
| `Pasta 'public' não encontrada` | Mantenha `DisCAM-Panel.exe` ao lado da pasta `public/`. |
| App fecha sozinho | Veja `discam-crash.log` (criado ao lado do executável) e abra uma *issue* com o conteúdo. |
| Porta `3000` ocupada | Feche outra instância do DisCAM. |

## Segurança e privacidade
- **Nunca** versione `turn-config.json` (já está no `.gitignore`). Use o arquivo `.example`.
- Quem tem o link da sala consegue **assistir** sua transmissão. Não compartilhe publicamente.
- O link do túnel é temporário e público enquanto o app estiver aberto.
- O áudio do Discord é removido apenas **do que você transmite**; o seu áudio local não muda.

## Versões
| Versão | Descrição |
| :--- | :--- |
| 1.0 | Servidor Node.js + agente de áudio .NET + navegador no PC |
| 1.1 | Núcleo Rust + janela de app Chromium |
| **1.2** | **Painel 100% nativo em Rust (atual)** |

## Licença
Distribuído sob a licença [MIT](LICENSE).
