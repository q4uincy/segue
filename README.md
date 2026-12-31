# Segue

A tray DJ for your Spotify library that runs its AI on your own PC with [Ollama](https://ollama.com).

![demo](docs/demo.gif)

**Needs:** Spotify Premium, a network connection for playback, and about 7 GB for Ollama and the model. Windows is the main platform. Segue uses `librespot`, an unofficial client that Spotify does not endorse.

## Start

1. Download `segue-x86_64-pc-windows-msvc.exe` from [Releases](../../releases/latest) and run it.
2. Connect Spotify and pick a model. Setup can install Ollama for you.
3. Press **Alt+Shift+S** and type.

## Ask for

- `play my liked playlist`, , `shoegaze`, `artists like anything u like`
- `I'm feeling like this and a song for that`
- `now playing`, `show queue`, `clear queue`, `forget history`

## Features

Tray flyout, search suggestions, lyrics, game mode, themes, learning from plays and skips, and one-click updates.

## Privacy

Your requests, library and history stay on your PC. Spotify is contacted for login, sync, playback, lyrics and recommendations, GitHub for updates, and Google Fonts if you pick a web font. Do not share the `.segue` folder: it holds your login.

## Good to know

Genre and mood labels are the model's guesses and can be wrong. The `.exe` is unsigned, so Windows may warn on first run.

## Build

```bash
cargo build --release --locked --features spotify,ui
```

Licensed under MIT.
