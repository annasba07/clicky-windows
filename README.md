# Clicky — Windows

Windows port of the Clicky companion app. Push-to-talk voice assistant with screen context, powered by Claude.

## Status

**Phases 1–4 complete**: tray icon, push-to-talk (Ctrl+Alt), AssemblyAI streaming transcription, multi-monitor screenshots, Claude streaming chat, ElevenLabs TTS playback.

**Not yet ported**: transparent cursor overlay, bezier flight animation, pointing at UI elements, panel dropdown UI (Phases 5–8).

## Requirements

- Windows 10 21H1+ (x86_64)
- Rust 1.80+ (install from https://rustup.rs)
- A deployed Clicky Cloudflare Worker with `CLICKY_CLIENT_TOKEN` secret

## Setup

1. **Install Rust** if you haven't:
   ```powershell
   winget install Rustlang.Rustup
   ```

2. **Build the app**:
   ```powershell
   cd windows
   cargo build --release
   ```

3. **Configure**: On first run, the app creates a template config at `%APPDATA%\Clicky\config.toml`. Edit it:
   ```toml
   worker_base_url = "https://your-actual-worker.workers.dev"
   worker_auth_token = "your-shared-secret"
   ```

4. **Run**:
   ```powershell
   cargo run --release
   ```

## Usage

1. The Clicky icon appears in the system tray (notification area)
2. Hold **Ctrl+Alt** to talk (push-to-talk)
3. Release to send your speech to Claude with a screenshot of your screens
4. Claude responds with text-to-speech through your speakers
5. Right-click the tray icon → **Quit** to exit

## Architecture

```
Ctrl+Alt (held)
  → WASAPI audio capture (cpal, 1024-frame buffers)
  → PCM16 mono 16kHz conversion
  → AssemblyAI websocket (tokio-tungstenite)
  → Real-time partial transcripts

Ctrl+Alt (released)
  → ForceEndpoint → final transcript
  → Windows.Graphics.Capture / GDI screenshot (JPEG, 1280px max)
  → POST /chat (reqwest, SSE streaming)
  → [POINT:x,y:label:screenN] tag parsing
  → POST /tts → MP3 decode (symphonia) → WASAPI playback (cpal)
```

All API calls go through the Cloudflare Worker proxy with `X-Clicky-Auth` header.

## Debug logging

```powershell
$env:RUST_LOG = "clicky=debug"
cargo run --release
```

## Known limitations (v1)

- No visual cursor overlay or pointing animation yet (Phases 5–8)
- Overlay won't appear on all virtual desktops (no public Windows API for this)
- HDR displays may show slight color shifts in screenshots
- ARM64 Windows not yet supported (x86_64 only)
