<!-- Record a 15 s demo and save it as docs/demo.gif -->
![segue demo](docs/demo.gif)

# Segue

> Tell your local AI what you want to hear.

A natural-language DJ for your Spotify playlists, driven by a local LLM. Written in Rust.

```
prompt ─► SQLite candidates ─► Ollama (localhost) ─► librespot player
                 ▲
     background mood tagger (Ollama)
```

- **No Web API quota:** no calls to Spotify's public Web API.
- **Local AI:** prompts, library index and mood tags stay on your machine.
- **No middleman:** the only remote service is Spotify itself, for login, sync and audio.

Requires **Spotify Premium** and a network connection for playback. `librespot` is an unofficial client, not endorsed by Spotify.

## Quickstart

**1. Create a Spotify client ID (optional).** In the [developer dashboard](https://developer.spotify.com/dashboard), add the redirect URI `http://127.0.0.1:8898/login`.

```bash
export SPOTIFY_CLIENT_ID=your_id   # PowerShell: $env:SPOTIFY_CLIENT_ID="your_id"
```

Spotify's internal endpoints may reject custom IDs. If so, unset it, delete `.segue/credentials.json` and retry.

**2. Pull a model** with [Ollama](https://ollama.com):

```bash
ollama pull qwen2.5:7b
```

**3. Run the binary** from [Releases](../../releases), renamed to `segue`:

```bash
chmod +x segue          # macOS / Linux
./segue sync            # logs in, indexes Liked Songs and playlists
./segue                 # start the DJ
```

Try `queue 5 upbeat late-night coding tracks`, `skip`, `pause`, `resume` or `quit`.

Linux binaries need ALSA and OpenSSL 3 (`libasound2`, `libssl3`). The binaries are unsigned, so macOS and Windows may block the first launch.

## Tray app

Run `segue` (or double-click it). It lives in the tray with no taskbar entry; click the icon or press **Alt+Shift+S** (change or disable it in Settings > General, or `config.json` in the app data folder). Right-click for playback, game mode and **Start with Windows**. Errors go to `.segue/segue.log`. Run `segue chat` for the terminal prompt. The gear button has 12 themes and 70+ fonts (web fonts load from Google Fonts). Log in once with `segue sync` first.

## Game mode

Segue switches game mode on when `VALORANT-Win64-Shipping.exe` starts and off when it closes. It only reads the process list and never touches the game.

| Flag | Effect |
|---|---|
| `--auto-game music` (default) | music keeps playing; tagger and Ollama stop |
| `--auto-game full` | music stops too |
| `--auto-game off` | manual only |
| `--game-process NAME` | watch a different program |

Manual commands: `game music`, `game on`, `game off`. Type `game on`: the music stops, the queue is cleared, the tagger pauses and **Ollama is closed** (for every app using it). Segue stays open and idle. Type `game off` to restart Ollama.

## Mood tagging

While the DJ runs, it tags 8 tracks at a time and stops the batch when you send a request. Moods are the model's guess from title, artist, album and playlist name, not audio analysis.

## Options

| Flag | Default |
|---|---|
| `--model` | `qwen2.5:7b` |
| `--ollama-url` | `http://localhost:11434` |
| `--data-dir` / `SEGUE_DIR` | `.segue` (relative to the current directory) |

`.segue/` holds your login credentials. Do not commit or share it.

## Build from source

```bash
cargo build --release --locked --features spotify
cargo run --locked            # stub player, no Spotify account
```

## Layout

| File | Role |
|---|---|
| `src/dj.rs` | Front-end-agnostic command core (`DjHandle`) |
| `src/main.rs` | CLI and terminal front end |
| `src/index.rs` | SQLite index and tag worker |
| `src/ollama.rs` | Planning and tagging requests |
| `src/spotify.rs` | Login, sync, playback queue |

Other commands: `now playing`, `show queue`, `clear queue`. Lost Spotify connections are retried automatically.

Not yet supported: system tray, global hotkey.
