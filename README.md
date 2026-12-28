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

- A modern terminal. Covers are sharp where sixel graphics are supported (foot,
  Windows Terminal 1.22 or later) and drawn with blocks elsewhere.
- Linux: PipeWire, ALSA, OpenSSL, SQLite and Opus.

Online music also needs [yt-dlp](https://github.com/yt-dlp/yt-dlp) and
[Deno](https://deno.com), and **musicah takes care of them**. It uses the ones
on your system when they are current. Otherwise it keeps its own copies in its
data folder (about 100 MB each), downloaded from the official GitHub releases
and checked against their SHA-256. It looks for a new yt-dlp once a day,
because an old one stops working when YouTube changes something, and goes back
to the previous one if the new one fails.

To rely only on your system, set `update_tools = false` in the settings.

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

## Information

`musicah --info` shows the logo with versions, audio outputs, listening
statistics and whether an update is available. It uses the colors of your
terminal. Pick another logo with `--logo <name>`, or for good with
`logo = "<name>"` in the settings: `square`, `soft`, `rise`, `shadow`, `double`,
`letter`, `sources`, `levels`, `beam`, `slope`, `rails`, `arch`, `relief`, `tall`.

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

## License

Copyright (C) 2026 Cumulo

musicah is free software: you can use, study, share and change it under the
terms of the [GNU General Public License](LICENSE), version 3 or later. If you
distribute a modified version, its source code must be available under the
same terms. It comes with no warranty.

`vendor/symphonia-format-mkv` is a patched copy of a Symphonia crate and keeps
its own license, the MPL 2.0.
