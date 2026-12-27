# musicah

A small, fast music player for the terminal: YouTube Music, SoundCloud and your
local files in one place, one queue and one library. No account needed.

> **Early version.** Linux is what it is developed and used on. Windows builds
> and plays, but it has had very little testing so far.

## What it does

- Searches YouTube Music, YouTube, SoundCloud and your library together, best
  audio quality first, with artist pages and full albums
- One queue for every source, kept between sessions and with undo
- Favorites, playlists, saved albums and history, stored on your computer
- Gapless playback, loudness normalization, live level meters
- Its own audio engine in Rust: no browser, no Electron, no mpv
- Track info with format, loudness and credits; cover art in the terminal
- Optional downloads for offline listening, in the original format
- Media keys and desktop controls on Linux (MPRIS)
- English and Italian

## Requirements

- [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [Deno](https://deno.com) in
  your `PATH`, for online music. Local files work without them.
- A modern terminal. Covers are sharp where sixel graphics are supported (foot,
  Windows Terminal 1.22 or later) and drawn with blocks elsewhere.
- Linux: PipeWire, ALSA, OpenSSL, SQLite and Opus.

On Windows:

```
winget install yt-dlp.yt-dlp DenoLand.Deno
```

## Build

Rust 1.89 or later. On Linux you also need the development files of the
libraries above; on Windows a C compiler and CMake.

```
cargo build --release
```

The program is `target/release/musicah`.

## Keys

The last row always shows the keys that matter where you are, and `F1` lists
them all. To start: `/` searches, `Enter` plays, `Space` pauses, `a` adds to the
queue, `s` keeps a track in Favorites, `q` quits.

## Files

| | Linux | Windows |
|---|---|---|
| Settings | `~/.config/musicah/config.toml` | `%APPDATA%\musicah\config.toml` |
| Library | `~/.local/share/musicah` | `%LOCALAPPDATA%\musicah\data` |
| Queue and log | `~/.local/state/musicah` | `%LOCALAPPDATA%\musicah\state` |
| Covers | `~/.cache/musicah` | `%LOCALAPPDATA%\musicah\cache` |

## Disclaimer

musicah is an unofficial project, not affiliated with or endorsed by Google,
YouTube or SoundCloud; their names belong to their owners. It relies on
interfaces that can change at any time, so online playback may stop working
until an update. You are responsible for respecting the terms of the services
you use and the rights of the artists.
