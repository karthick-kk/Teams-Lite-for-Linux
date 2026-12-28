# Teams Lite for Linux [TFL]

Unofficial Microsoft Teams client for Linux. Pure C++, native Wayland, minimal footprint.

Built with [CEF](https://bitbucket.org/chromiumembedded/cef) (Chromium Embedded Framework) — no Electron, no Node.js runtime.

## BlackBox — Meeting Recording & Transcription

TFL includes **BlackBox**, a built-in meeting recorder that automatically captures Teams calls and produces searchable transcripts and AI-generated summaries — all processed locally on your machine.

- **Auto-record** — detects active Teams calls via RTCPeerConnection monitoring and starts recording automatically. A first-run consent dialog explains what's captured and asks for permission.
- **Local transcription** — audio is transcribed on-device using NVIDIA Parakeet TDT (Transducer Duration Tokenizer), an int8-quantized ASR model. No audio leaves your machine.
- **Speaker diarization** — identifies and labels individual speakers in the transcript using pyannote.audio models, with timestamp-overlap mapping to transcript segments.
- **LLM summarization** — generates a structured Markdown meeting report (Summary, Key Decisions, Action Items, Discussion Highlights) via any OpenAI-compatible endpoint. Configured in-app through the settings pane — no config file editing required.
- **Recordings history** — a side panel lists all past recordings with timestamp, duration, speaker count, and delete. Each entry opens a detail view with transcript and rendered Markdown summary tabs.
- **In-app LLM settings** — a gear button on the pill opens a settings pane where you enter your endpoint base URL, API key, and model ID, with a Test Connection button to verify before saving. Settings persist to `~/.config/tfl/llm.json`.
- **Live transcript overlay** — a floating pill in the corner of the Teams window shows recording status, elapsed time, and a live scrolling transcript while recording. Icons are drawn SVG (consistent 16×16 grid), not font glyphs.
- **Consent & privacy** — auto-record is opt-in. A GTK consent dialog appears the first time auto-record is enabled. Recordings are stored at `~/Documents/tfl-recordings/`.

## Features

- **Native Wayland** — runs directly on Wayland via ozone-platform (XWayland fallback)
- **HiDPI** — auto-detects display scale factor
- **Frameless window** — GNOME/KDE provides native window decoration
- **H.264 video calls** — OpenH264 encoding for Teams video calls (runtime download, royalty-free)
- **Screen sharing** — PipeWire capture via XDG Desktop Portal (native Wayland)
- **System tray** — minimize to tray, show/quit from tray menu
- **Close-to-tray** — closing the window hides it; quit from tray to exit
- **Cookie persistence** — login session survives restarts (`~/.cache/tfl/`)
- **Window state** — remembers size and position across sessions
- **Single instance** — prevents duplicate processes via flock
- **Desktop notifications** — native libnotify notifications on new messages, click to show window
- **Badge count** — parses unread count from page title, updates tray tooltip
- **Downloads** — auto-saves to `~/Downloads` without dialog
- **Idle presence** — drives the Teams idle tracker to report real idle/active presence
- **Theming** — built-in themes (Yaru Dark, Catppuccin Mocha) via tray menu or config
- **VAAPI** — hardware video decode/encode (toggleable via tray or config)
- **External links** — opens non-Teams URLs in default browser via xdg-open
- **Auto-grant permissions** — camera, mic, notifications, clipboard auto-accepted for Teams
- **Suppress prompts** — "save password" and "leave page" dialogs auto-accepted
- **XDG config** — `~/.config/tfl/config` with environment variable overrides
- **Keyboard shortcuts** — F5 reload, Ctrl+R reload, Ctrl+Shift+R hard reload, Ctrl+Q quit, Alt+F4 quit, F12 devtools
- **BlackBox auto-record** — automatic meeting recording with call detection
- **Local transcription** — on-device Parakeet TDT ASR (no cloud)
- **Speaker identification** — pyannote.audio diarization with speaker labels
- **LLM summarization** — OpenAI-compatible meeting reports via in-app settings
- **Recordings history** — browse, transcript, summarize, and delete past recordings

## Building

### Prerequisites

```bash
# Arch Linux
sudo pacman -S cmake pkg-config gtk3 libayatana-appindicator libnotify nss alsa-lib curl rust

# Ubuntu/Debian
sudo apt install build-essential cmake pkg-config libgtk-3-dev \
  libayatana-appindicator3-dev libnotify-dev libnss3-dev libasound2-dev curl \
  rustc cargo libpulse-dev libopus-dev

# Fedora
sudo dnf install gcc-c++ cmake pkg-config gtk3-devel \
  libayatana-appindicator-gtk3-devel libnotify-devel nss-devel alsa-lib-devel curl \
  rust cargo pulseaudio-libs-devel opus-devel
```

### Download CEF and build

CEF 158 (Chromium 158.0.8127.89) with H.264 encoding and PipeWire screen sharing
is downloaded from the [TFL GitHub releases](https://github.com/karthick-kk/Teams-Lite-for-Linux/releases):

```bash
# Download pre-built CEF binary (~300MB) and build the wrapper library
bash packaging/download-cef.sh /tmp/cef

# Build the Rust sidecar (recording/transcription/summarization engine)
cd src-sidecar && cargo build --release && cd ..

# Build tfl
mkdir -p build && cd build
cmake .. -DCMAKE_BUILD_TYPE=Release -DCEF_ROOT=/tmp/cef
make -j$(nproc)

# Run
./tfl
```

The CMake build automatically detects and compiles the sidecar if Rust/Cargo
are installed. The sidecar binary (`tfl-recorder`) is placed next to `tfl`
and launched as a child process at startup.

### Building CEF from source

The pre-built binary above includes H.264 encoding and PipeWire. To build CEF from
source (e.g. for a different Chromium version or custom flags):

```bash
bash packaging/build-cef-source.sh
```

Requires ~50GB disk, ~16GB RAM, 2-6 hours depending on CPU.

Official CEF binaries are built without proprietary codecs, so they cannot decode
H.264 video calls. That is why the project publishes its own CEF build as a
release asset named `cef_binary_<chromium-version>_linux64_h264_pipewire.tar.gz`
under a `cef-<chromium-version>` tag. When bumping the CEF version, that asset
must be published too — otherwise `download-cef.sh` stops with instructions.

Point the build at any other tarball without editing files:

```bash
TFL_CEF_VERSION=158.0.8127.89 bash packaging/download-cef.sh /tmp/cef
TFL_CEF_URL=https://example.com/cef.tar.gz bash packaging/download-cef.sh /tmp/cef
```

## Testing

Theme injection is checked by a self-contained suite (needs `node`; the
behavioral tests also need `npm i jsdom`):

```bash
./tests/theme-js-test.sh
```

It verifies the generated theme JavaScript parses, that CSS variables are parsed
from declarations rather than selectors, and that UI rendered long after page
load still gets themed — the regression that made themes revert to stock
mid-session.

For offline ASR diagnostics, the sidecar includes an example probe that
transcribes a raw 16kHz f32 PCM file directly through Parakeet:

```bash
cd src-sidecar
ffmpeg -i recording.ogg -ar 16000 -ac 1 -f f32le audio.raw
cargo run --release --example asr_probe -- /path/to/audio.raw [--vad]
```

## Configuration

Config file: `~/.config/tfl/config` (created on first run)

```ini
# Teams URL
# url = https://teams.microsoft.com/v2/

# Window size and position
# width = 1280
# height = 800
# x = (centered)
# y = (centered)

# Start minimized to tray
# start_minimized = false

# Close to tray (X button hides instead of quitting, Ctrl+Q/Alt+F4 always quit)
# close_to_tray = true

# Enable developer tools (F12)
# dev_tools = false

# Theme: none, yaru-dark, catppuccin-mocha
# theme = none

# Hardware video decode (VAAPI)
# vaapi = true

# Screen share audio (enable only if you have no mic echo)
# screen_share_audio = false

# Idle timeout (seconds of inactivity before reporting "Away")
# idle_timeout = 300

# BlackBox — automatic meeting recording
# auto_record = false

# Speaker identification (diarization)
# speaker_identification = true

# LLM summarization (also configurable via in-app Settings pane)
# llm_endpoint = http://localhost:20128/v1
# llm_api_key = sk-...
# llm_model = gpt-4o
```

Environment variable overrides (highest priority):

| Variable | Description |
|---|---|
| `TFL_URL` | Teams URL |
| `TFL_WIDTH` | Window width |
| `TFL_HEIGHT` | Window height |
| `TFL_DEV_TOOLS` | Enable F12 devtools (set to any value) |
| `TFL_THEME` | Theme name (none, yaru-dark, catppuccin-mocha) |
| `TFL_VAAPI` | Enable VAAPI hardware video decode (true/false) |
| `TFL_SCREEN_SHARE_AUDIO` | Enable screen share audio (true/false) |
| `TFL_IDLE_TIMEOUT` | Idle timeout in seconds |
| `TFL_AUTO_RECORD` | Enable BlackBox auto-record (true/false) |
| `TFL_SPEAKER_IDENTIFICATION` | Enable speaker diarization (true/false) |
| `TFL_LLM_ENDPOINT` | LLM base URL for summarization |
| `TFL_LLM_API_KEY` | LLM API key |
| `TFL_LLM_MODEL` | LLM model name |

LLM settings can also be configured at runtime via the in-app Settings pane
(gear button on the BlackBox pill). Settings entered there persist to
`~/.config/tfl/llm.json` and override the config file / env vars.

### Custom CSS

Place a `custom.css` file in `~/.config/tfl/` to inject custom styles into Teams:

```css
/* Example: dark scrollbars */
::-webkit-scrollbar { width: 8px; }
::-webkit-scrollbar-thumb { background: #555; border-radius: 4px; }
```

## Packaging

### GitHub Actions

Packages are built automatically on tag push (`v*`). Produces:
- `.deb` (Ubuntu/Debian)
- `.rpm` (Fedora/RHEL)
- `.pkg.tar.zst` (Arch Linux)
- `.tar.gz` (portable binary)

### Local builds with act

Requires [nektos/act](https://github.com/nektos/act) and Docker:

```bash
# Build all packages
bash packaging/build-local.sh all

# Build specific package
bash packaging/build-local.sh deb
bash packaging/build-local.sh rpm
bash packaging/build-local.sh arch
```

## Project structure

```
tfl/
├── CMakeLists.txt                          # Build system
├── src/                                    # C++ CEF application
│   ├── main.cc                             # Entry point, CEF init
│   ├── app.h/cc                            # Command line flags
│   ├── client.h/cc                         # Browser event handlers, JS injection
│   ├── window.h/cc                         # Window management
│   ├── config.h/cc                         # Configuration (INI + env vars)
│   ├── tray.h/cc                           # System tray
│   ├── sidecar.h/cc                        # Sidecar process launch + port discovery
│   ├── notifications.h/cc                  # Desktop notifications
│   ├── theme.h/cc                          # CSS theme injection
│   ├── idle.h/cc                           # Idle presence driver
│   ├── openh264.h/cc                       # Runtime OpenH264 downloader
│   └── injected/                           # In-page JavaScript (injected via CEF)
│       ├── overlay.h                       # BlackBox pill + live transcript
│       ├── history.h                       # Recordings history dialog + markdown renderer
│       ├── settings.h                      # LLM settings pane
│       ├── call-detector.h                 # RTCPeerConnection call detection
│       └── sidecar-ipc.h                   # cefQuery IPC bridge (bypasses CSP)
├── src-sidecar/                            # Rust sidecar (recording engine)
│   ├── Cargo.toml
│   ├── src/
│   │   ├── main.rs                         # Entry point, model loading, HTTP server
│   │   ├── api.rs                          # Axum routes (record, recordings, settings, summarize)
│   │   ├── state.rs                        # AppState, LlmSettings (runtime-mutable, persisted)
│   │   ├── recording.rs                    # Audio capture → mix → encode → checkpoint
│   │   ├── summary.rs                      # LLM summarization (OpenAI-compatible)
│   │   ├── transcript.rs                   # Transcript store (segments + speaker labels)
│   │   ├── sse.rs                          # SSE transcript streaming
│   │   ├── asr/                            # Parakeet TDT ASR + Silero VAD
│   │   ├── audio/                          # cpal capture, OGG/Opus encoder, mixer
│   │   ├── diarize/                        # pyannote diarization + OGG decode
│   │   └── store/                          # Index, metadata, paths
│   └── examples/
│       └── asr_probe.rs                    # Offline ASR diagnostic tool
├── data/
│   ├── tfl.desktop                         # Desktop entry
│   ├── tfl.svg                             # App icon
│   ├── dev.tfl.teams-for-linux.appdata.xml # AppStream metadata
│   └── themes/                             # CSS themes (yaru-dark, catppuccin-mocha)
├── packaging/
│   ├── download-cef.sh                     # CEF binary downloader (GitHub release)
│   ├── build-cef-source.sh                 # CEF source build (H.264 + PipeWire)
│   ├── build-local.sh                      # Local package builder (via act)
│   └── PKGBUILD                            # Arch Linux package
└── .github/workflows/
    └── build.yml                           # CI/CD (deb/rpm/arch/binary)
```

## License

MIT

## Similar Project / Inspired from

https://github.com/IsmaelMartinez/teams-for-linux
