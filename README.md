<p align="center">
  <img src="docs/images/banner.svg" alt="musicah: YouTube Music, SoundCloud and your files, in the terminal">
</p>

A music player for the terminal, built around three ideas: **simple** to use, **fast**
and light, and **yours** to change. Your files and the online catalogs share one
search, one queue and one library. No account needed, no statistics collected.

![musicah playing an album, with the library on the left and the queue and the cover on the right](docs/images/player.png)

> **Early version, made in spare time.** It is developed and used every day on
> Linux. Windows works too, but has had much less testing: reports are welcome.

## Install

**Linux** (x86_64)

```sh
curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh
```

**Windows** 10 or 11, in PowerShell or Windows Terminal

```powershell
irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1 | iex
```

![The installer: it checks the download, asks where the music is and offers to start musicah](docs/images/install.gif)

It goes in your user folder, with no administrator rights, after its SHA-256 has
been checked. **To update**, run the same command again. **To remove it**:

```sh
curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh -s -- --uninstall
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1))) -Uninstall
```

<details>
<summary>What it needs</summary>

- **Linux**: PipeWire 0.3.50 or later and glibc 2.34 or later. Ubuntu 24.04,
  Debian 12, Fedora, Arch and openSUSE Tumbleweed are fine. If the audio libraries
  are missing, the installer shows the command that adds them.
- **Terminal**: any modern one. Covers are sharp where it supports sixel graphics
  (foot, Windows Terminal 1.22 or later) and drawn with blocks elsewhere.
- **Online music**: [yt-dlp](https://github.com/yt-dlp/yt-dlp) and
  [Deno](https://deno.com). If you do not have them, musicah downloads its own copies
  the first time (see [Online music](#online-music)).

</details>

## First steps

Type `musicah`. The last row always shows the keys that matter where you are, and
`F1` lists them all.

| Key | What it does |
|---|---|
| `/` | Search, everywhere or in one source (`Tab` to change) |
| `Enter` | Play, or open an album or artist |
| `Space` | Pause |
| `a` | Add to the queue |
| `s` | Keep in Favorites |
| `m` | Add to a playlist |
| `R` | Read the music in your folder |
| `L` | Switch between English and Italian |
| `q` | Quit: next time you find the queue where you left it |

## What it does

![YouTube Music, SoundCloud and your files go into one search, one queue and one library, played by its own audio engine](docs/images/how-it-works.svg)

**Simple**

- One search and one queue for everything, kept between sessions, with undo
- Artist pages, full albums, favorites, playlists and listening history
- Nothing to set up: it takes care of the programs it needs
- Downloads for listening offline, in the original format

**Fast**

![20 ms to open, 23 MB of memory while it plays, 14 MB to download](docs/images/speed.svg)

- Its own audio engine, written in Rust: no browser, no Electron, no mpv
- Gapless playback and even volume from one track to the next
- 2 or 3% of one processor core while it plays

<sub>Version 0.1.0 with local files, on a laptop with Linux and an AMD Ryzen 7 4800H.
yt-dlp and Deno, which online music needs, are separate.</sub>

**Yours**

- It takes the colors of your terminal and follows your theme
- [Settings](#settings) in one readable file, English and Italian, 14 logos to choose from
- Your library is a file on your computer
- Media keys and desktop controls on Linux
- Free software, with code that is meant to be [read and changed](CONTRIBUTING.md)

It also works without the interface:

```sh
musicah play "artist title"    # search and play, or give it a file or a link
musicah --info                 # versions, audio outputs, your statistics
```

<p align="center">
  <img src="docs/images/info.png" width="560" alt="The information screen, with the logo, the versions and the listening statistics">
</p>

## Settings

They are all optional, in `~/.config/musicah/config.toml` on Linux and
`%APPDATA%\musicah\config.toml` on Windows.

```toml
music_dir = "~/Music"
language = "en"
volume = 0.85
```

<details>
<summary>All the settings</summary>

| Setting | Default | What it is |
|---|---|---|
| `music_dir` | `"~/Music"` | Your music folder, also used for downloads |
| `language` | `"en"` | `"en"` or `"it"`, until you change it with `L` |
| `volume` | `0.85` | Volume the first time, from `0` to `1`. Then musicah remembers the last one |
| `audio_device` | the system's | Name, or part of it, of the output to play on. `musicah --info` lists them |
| `default_source` | `"youtube_music"` | Where a search starts: `"youtube_music"`, `"youtube"` or `"soundcloud"`. With the first, the interface looks in your files and on SoundCloud too |
| `download_parallel` | `4` | Downloads at the same time, from `1` to `8` |
| `stream_resolve_attempts` | `5` | Attempts to open an online track, from `1` to `10` |
| `update_tools` | `true` | Keep yt-dlp and Deno current. `false` uses only those of your system |
| `logo` | `"sources"` | Logo of `musicah --info`: `square`, `soft`, `rise`, `shadow`, `double`, `letter`, `sources`, `levels`, `beam`, `slope`, `rails`, `arch`, `relief` or `tall` |

The volume of the tracks is evened out by these, in their own section:

```toml
[normalization]
enabled = true
target_lufs = -14.0    # higher is louder
max_boost_db = 6.0     # how much a quiet track can be raised
```

</details>

<details>
<summary>Where it keeps your data</summary>

| | Linux | Windows |
|---|---|---|
| Library and playlists | `~/.local/share/musicah` | `%LOCALAPPDATA%\musicah\data` |
| Queue and log | `~/.local/state/musicah` | `%LOCALAPPDATA%\musicah\state` |
| Covers | `~/.cache/musicah` | `%LOCALAPPDATA%\musicah\cache` |

</details>

## What comes next

- **More ways to make it yours**: themes, keys of your choice, more languages, and
  plugins later on
- **More sources**, such as Spotify and Apple Music, starting from your playlists. Their
  music is protected, so how far it can go depends on what they allow
- Lyrics, and media keys on Windows

No dates, since this is made in spare time. If one of these matters to you, or
something is missing, [say it in an issue](https://github.com/musicah-player/musicah/issues).

## Online music

musicah talks directly to YouTube, YouTube Music and SoundCloud, without an account,
and to GitHub for updates. There are no other servers and no statistics are collected.

To start at once, musicah asks YouTube for the address of a track as soon as you stop on
it, and for the one you left when you open the program. At times it also reads the last
KiB of the track, to check that the address works. While a track plays, the next one in
the queue is downloaded to memory. YouTube gives every anonymous visitor a number: musicah
keeps it only while it runs.

To open online tracks it needs yt-dlp and Deno. It uses the ones on your system when
they are current. Otherwise it keeps its own copies (about 100 MB each), downloaded
from their official GitHub releases and checked against their SHA-256. While its
interface is open it looks for a new yt-dlp once a day, because an old one stops working
when YouTube changes something, and goes back to the previous one if the new one fails.

musicah is an unofficial project, not affiliated with or endorsed by Google, YouTube or
SoundCloud; their names belong to their owners. It relies on interfaces that can change
at any time, so online playback may stop working until an update. You are responsible
for respecting the terms of the services you use and the rights of the artists.

## If something is wrong

- **No sound**: look at the outputs in `musicah --info` and put the name of the right
  one in `audio_device`.
- **Online tracks do not start**: run musicah again after a few minutes, it may have
  downloaded a newer yt-dlp. If you set `update_tools = false`, update yt-dlp yourself.
- **Covers made of blocks**: your terminal does not support sixel graphics.

Anything else: [open an issue](https://github.com/musicah-player/musicah/issues). The
log, `musicah.log`, is in the folder of the queue.

## Build it yourself

You need Rust 1.89 or later and, on Linux, a C compiler, Clang and the development
files of PipeWire, ALSA, SQLite and Opus; on Windows, Visual Studio Build Tools and
CMake.

```sh
cargo build --release
```

Do you want to change something? [CONTRIBUTING.md](CONTRIBUTING.md) says where things
are.

## License

Copyright (C) 2026 Cumulo

musicah is free software: you can use, study, share and change it under the terms of
the [GNU General Public License](LICENSE), version 3 or later. If you distribute a
modified version, its source code must be available under the same terms. It comes with
no warranty.

`vendor/symphonia-format-mkv` is a patched copy of a Symphonia crate and keeps its own
license, the MPL 2.0.
