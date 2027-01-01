<p align="center">
  <img src="docs/images/banner.svg" alt="musicah: YouTube Music, SoundCloud and your files, in the terminal">
</p>

<p align="center">
  <b><a href="https://musicah-player.github.io/">Website</a></b> · <b><a href="#install">Install</a></b> · <b><a href="#first-steps">First steps</a></b>
</p>

A music player for the terminal, built around three ideas: **simple** to use, **fast**
and light, and **yours** to change. Your files and the online catalogs share one
search, one queue and one library.

**No account needed, no statistics collected.**

![Searching for "harbour", going down the results and playing one](docs/images/search.gif)

## Install

**Linux** (x86_64)

```sh
curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh
```

**Windows** 10 or 11, in PowerShell or Windows Terminal

```powershell
irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1 | iex
```

musicah goes in your user folder and needs no administrator rights. Only the audio
libraries of the system do, if they are missing: the installer shows the command and asks
first.

Would you rather not pipe a script to the shell? [Read it](install.sh) before, or take the
program from the [releases](https://github.com/musicah-player/musicah/releases). GitHub
builds them from the code in this repository, and the installer checks their SHA-256.

<details>
<summary>What the installer looks like</summary>

![The installer: it checks the download, asks where the music is and offers to start musicah](docs/images/install.png)

</details>

<details>
<summary>Update or remove it</summary>

**To update**, press `Enter` when musicah says that a new version is out. It downloads it,
checks it and opens again by itself, with the same queue. `musicah --update` does the same
from the terminal. Versions up to 0.1.4 cannot: run the same command again.

**To remove it**, on Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh -s -- --uninstall
```

On Windows:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1))) -Uninstall
```

</details>

<details>
<summary>What it needs</summary>

- **Linux**: PipeWire 0.3.50 or later and glibc 2.34 or later. Ubuntu 24.04,
  Debian 12, Fedora, Arch and openSUSE Tumbleweed are fine. If the audio libraries
  are missing, the installer shows the command that adds them.
- **Terminal**: any modern one. Covers are sharp where it supports sixel graphics
  (foot, Windows Terminal 1.22 or later) or those of kitty, and drawn with blocks elsewhere.
- **Online music**: [yt-dlp](https://github.com/yt-dlp/yt-dlp) and
  [Deno](https://deno.com). If you do not have them, musicah downloads its own copies
  the first time (see [Online music](#online-music)).

</details>

## What it does

![YouTube Music, SoundCloud and your files go into one search, one queue and one library, played by its own audio engine](docs/images/how-it-works.svg)

**Simple**

- Artist pages, full albums, favorites, playlists and listening history
- Your public Spotify playlists, from their link: press `I` and paste it. Up to 400 songs each
- A queue with undo, that you find again the next time
- Downloads for listening offline, in the original format
- Your files in almost any [format](#audio-formats), recognized by what is inside and not by
  the name
- Lyrics that follow the song

<details>
<summary>See the library, the queue and the playlists</summary>

![Opening an artist, playing a track, keeping it in Favorites](docs/images/library.gif)

![Queueing four tracks, moving one up and saving the queue as a playlist](docs/images/queue.gif)

![Adding tracks to a playlist, opening it and changing the order](docs/images/playlists.gif)

</details>

**Fast**

![20 ms to open, 23 MB of memory while it plays, 14 MB to download](docs/images/speed.svg)

- Songs from YouTube Music are found in about half a second and start in about a second
  and a half
- Its own audio engine, written in Rust: no browser, no Electron, no mpv
- Less than 5% of one processor core while it plays

**Yours**

- The keys you prefer, and [settings](#settings) in a menu or in one readable file
- A library that stays on your computer
- In English or Italian, and easy to [translate](CONTRIBUTING.md#adding-a-language)
- Media keys and desktop controls on Linux
- Free software, with code that is meant to be [read and changed](CONTRIBUTING.md)

## It dresses like your desktop

musicah has no colors of its own: change the theme of your terminal, and it follows.

![The same musicah while the terminal goes through five color themes](docs/images/themes.gif)

## Also without the interface

musicah can be a piece of something else: a script, a keyboard shortcut, an alarm clock, a
home automation.

![Playing a song and reading the statistics from the command line](docs/images/commands.gif)

```sh
musicah play "artist title"       # search and play, or give it a file or a link
musicah download "artist title"   # keep a song in your music folder
musicah search "words" --json     # what it finds, for other programs to read
musicah --info                    # versions, audio outputs, your statistics
musicah --update                  # install the latest version
```

`play` needs no terminal, ends with the song, and its exit code says whether it worked.
`download` writes only the path of the file to standard output. On
Linux, other programs can also control the interface through MPRIS, for example with
`playerctl`.

## First steps

Type `musicah`. The last row always shows the keys that matter where you are, and
`F1` opens the menu: every command with its key, and the settings.

| Key | What it does |
|---|---|
| `/` | Search, everywhere or in one source (`Tab` to change) |
| `Enter` | Play, or open an album or artist |
| `Space` | Pause |
| `a` | Add to the queue |
| `s` | Keep in Favorites |
| `m` | Add to a playlist |
| `R` | Read the music in your folder |
| `0` | Show only queue and cover, for a small window in a corner of the screen |
| `t` | From the lyrics to the queue, and back. Lyrics come by themselves when a track starts |
| `T` | Lyrics and a large cover on the whole window |
| `F1` | All the commands. `Enter` on one of them gives it the key you like |
| `q` | Quit: next time you find the queue where you left it |

## Settings

The most common ones are in the menu: `F1`, then `Tab`. They are all in
`~/.config/musicah/config.toml` on Linux and `%APPDATA%\musicah\config.toml` on Windows,
and they are all optional. The menu changes only its own values there, and leaves your
comments alone.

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
| `update_notice` | `true` | Look once a day for a new version of musicah, offer to install it, and show what is new after an update |
| `lyrics` | `true` | Look for the lyrics of each track that starts, and show them |
| `logo` | `"sources"` | Logo of `musicah --info`: `square`, `soft`, `rise`, `shadow`, `double`, `letter`, `sources`, `levels`, `beam`, `slope`, `rails`, `arch`, `relief` or `tall` |

The volume of the tracks is evened out by these, in their own section:

```toml
[normalization]
enabled = true
target_lufs = -14.0    # higher is louder
max_boost_db = 6.0     # how much a quiet track can be raised
```

The keys you choose in the menu go in a section too. One key or more for each command;
an empty one means no key:

```toml
[keys]
volume_up = "."
volume_down = ","
next = ["n", "ctrl+right"]
meters = ""
```

Commands: `play_pause`, `next`, `previous`, `forward`, `rewind`, `forward_more`,
`rewind_more`, `volume_up`, `volume_down`, `repeat`, `shuffle`, `enqueue`, `play_next`,
`favorite`, `add_to_playlist`, `go_to_artist`, `go_to_album`, `info`, `download`,
`shuffle_list`, `save_album`, `filter`, `downloaded_only`, `sort`, `invert_sort`,
`back`, `remove`, `move_down`, `move_up`, `save_queue`, `clear_queue`, `undo`,
`new_playlist`, `rename_playlist`, `import_playlist`, `search`, `down`, `up`,
`page_down`, `page_up`, `top`, `bottom`, `compact`, `lyrics`, `full_lyrics`, `meters`,
`rescan`, `language`, `help`, `quit`.

</details>

<details>
<summary>Where it keeps your data</summary>

| | Linux | Windows |
|---|---|---|
| Library and playlists | `~/.local/share/musicah` | `%LOCALAPPDATA%\musicah\data` |
| Queue and log | `~/.local/state/musicah` | `%LOCALAPPDATA%\musicah\state` |
| Covers and lyrics | `~/.cache/musicah` | `%LOCALAPPDATA%\musicah\cache` |

</details>

## What comes next

- **More ways to make it yours**: themes, more languages, and plugins later on
- **Playlists from more services**, such as Apple Music and Deezer
- Media keys on Windows

No dates, since this is made in spare time. If one of these matters to you, or
something is missing, [say it in an issue](https://github.com/musicah-player/musicah/issues).

## Audio formats

musicah reads the common ones by itself: FLAC, MP3, MP2, AAC, ALAC, Opus, Vorbis, WAV, AIFF and
CAF, also inside MP4, Matroska, WebM and Ogg.

<details>
<summary>The rarer ones, if you want them</summary>

The installer asks if you want them: it adds a small [ffmpeg](https://ffmpeg.org) that only
reads audio (5 MB). If you said no, run it again. With an ffmpeg on your system there is
nothing to add. These are the formats:

- **Without loss:** Monkey's Audio (APE), WavPack, TTA, TAK, Shorten, WMA Lossless, MPEG-4 ALS
- **DSD:** DSF and DFF, turned into PCM
- **Compressed:** WMA, HE-AAC, Musepack, AC-3, DTS, TrueHD, Speex, AMR, RealAudio, ATRAC, TwinVQ
- **Old or unusual:** AU, VOC, W64, QOA, ADX, BRSTM and more
- AAC and Opus with more than two channels, played in stereo

ffmpeg runs only while one of these plays, as a separate program, and gives its memory back
at the end. The other files never start it. Videos do not appear in the library, but
`musicah play video.mp4` plays their audio. Files protected by DRM do not play.

</details>

## Online music

musicah talks directly to YouTube, YouTube Music and SoundCloud, to GitHub for updates,
to [LRCLIB](https://lrclib.net) for lyrics, and to Spotify only when you import a playlist.
There are no other servers.

<details>
<summary>What it asks, and when</summary>

To start at once, musicah asks YouTube or SoundCloud for the address of a track as soon as
you stop on it, and for the one you left when you open the program. At times it also reads the last
KiB of the track, to check that the address works. While a track plays, the next one in
the queue is downloaded to memory. YouTube gives every anonymous visitor a number: musicah
keeps it only while it runs.

When a track starts, musicah asks LRCLIB, a free collection made by its users, for the
lyrics. LRCLIB gets the title, artist, album and length of the track, also for your own
files. What it finds stays on your computer, and is not asked again. To ask only when you
open the lyrics, turn them off in the settings (`F1`, then `Tab`).

When you import a Spotify playlist, musicah reads the page that anyone with the link can
open, without an account. Long playlists need a real browser: musicah opens yours for some
seconds, without a window and with an empty profile, deleted at the end. Then it looks for
the songs on YouTube Music slowly, one every two seconds, so as not to be refused.

</details>

<details>
<summary>yt-dlp and Deno</summary>

To open online tracks it needs yt-dlp and Deno. It uses the ones on your system when
they are current. Otherwise it keeps its own copies (about 100 MB each on disk), downloaded
from their official GitHub releases and checked against their SHA-256. While its
interface is open it looks for a new yt-dlp once a day, because an old one stops working
when YouTube changes something, and goes back to the previous one if the new one fails. The first download is about 85 MB.

</details>

musicah is an unofficial project, not affiliated with or endorsed by Google, YouTube or
SoundCloud; their names belong to their owners. It relies on interfaces that can change
at any time, so online playback may stop working until an update. You are responsible
for respecting the terms of the services you use and the rights of the artists.

## If something is wrong

- **No sound**: look at the outputs in `musicah --info` and put the name of the right
  one in `audio_device`.
- **Online tracks do not start**: run musicah again after a few minutes, it may have
  downloaded a newer yt-dlp. If you set `update_tools = false`, update yt-dlp yourself.
- **Covers made of blocks**: your terminal does not support sixel or kitty
  graphics, or it is Konsole, where they are turned off for now.

Anything else: [open an issue](https://github.com/musicah-player/musicah/issues). The log
often says why. It is `~/.local/state/musicah/musicah.log` on Linux and
`%LOCALAPPDATA%\musicah\state\musicah.log` on Windows.

## Change it

[CONTRIBUTING.md](CONTRIBUTING.md) says how to build musicah, where things are and how to
add a language.

## License

Copyright (C) 2026 Cumulo

musicah is free software: you can use, study, share and change it under the terms of
the [GNU General Public License](LICENSE), version 3 or later. If you distribute a
modified version, its source code must be available under the same terms. It comes with
no warranty.

`vendor/symphonia-format-mkv` is a patched copy of a Symphonia crate and keeps its own
license, the MPL 2.0.

`musicah-formats`, in the releases, is [FFmpeg](https://ffmpeg.org) under the LGPL 2.1 or
later: a separate program, made by [this script](packaging/build-formats.sh) from the source
that is next to it.

<details>
<summary>About the pictures and the numbers</summary>

The artists and songs in the pictures are invented; the online delays in the animations are
the measured ones. The numbers come from a laptop with an AMD Ryzen 7 4800H and Linux, with
local files; on battery musicah opens in 23 ms. The online times are the median of 8
searches on a home connection. The wallpapers are photos from Pexels and
Pixabay.

</details>
