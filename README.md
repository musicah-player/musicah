<p align="center">
  <img src="docs/images/banner.svg" alt="musicah: YouTube Music, SoundCloud and your files, in the terminal">
</p>

<p align="center">
  <b><a href="https://musicah-player.github.io/">Website</a></b> · <b><a href="#install">Install</a></b> · <b><a href="#first-steps">First steps</a></b>
</p>

A music player for the terminal: **simple** to use, **fast** and light, **yours** to
change. Your files and the online catalogs share one search, one queue and one library.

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

It goes in your user folder, without administrator rights. If the audio libraries of the
system are missing, the installer shows the command that adds them and asks first.

You can [read the script](install.sh) before, or take the program from the
[releases](https://github.com/musicah-player/musicah/releases): GitHub builds them from the
code in this repository.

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
  the first time ([how](docs/online-music.md#yt-dlp-and-deno)).

</details>

## What it does

![YouTube Music, SoundCloud and your files go into one search, one queue and one library, played by its own audio engine](docs/images/how-it-works.svg)

### Lyrics that follow the song

They come by themselves when a track starts. `t` goes to the queue and back, `T` opens them
on the whole window.

![The lyrics follow the song next to the list, leave the place to the queue and come back, then fill the window with a large cover](docs/images/lyrics.gif)

### Your Spotify playlists

Press `I`, paste the link of a public playlist and choose the songs. musicah finds them on
YouTube Music while you listen. No Spotify account needed.

![Pasting the link of a playlist, leaving out two songs, and the playlist that fills up](docs/images/spotify.gif)

### All the rest

- Artist pages, full albums, favorites, playlists and listening history
- A queue with undo, that you find again the next time
- Downloads for listening offline, in the original format
- Your files in almost any [format](docs/formats.md), even the rare ones
- A library that stays on your computer
- The keys you prefer, in English or Italian
- Media keys and desktop controls on Linux

<details>
<summary>See the library, the queue and the playlists</summary>

![Opening an artist, playing a track, keeping it in Favorites](docs/images/library.gif)

![Queueing four tracks, moving one up and saving the queue as a playlist](docs/images/queue.gif)

![Adding tracks to a playlist, opening it and changing the order](docs/images/playlists.gif)

</details>

## It is light

![20 ms to open, 23 MB of memory while it plays, 15 MB to download](docs/images/speed.svg)

It has its own audio engine, written in Rust: no browser, no Electron, no mpv. Songs from
YouTube Music are found in about half a second and start in about a second and a half.

## It dresses like your desktop

musicah has no colors of its own: change the theme of your terminal, and it follows.

![The same musicah while the terminal goes through five color themes](docs/images/themes.gif)

## It updates itself

When a new version is out, press `Enter`: musicah installs it, opens again with the same
queue and shows what is new.

![What is new in version 0.1.5, next to a small mascot with headphones that dances](docs/images/news.gif)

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
| `I` | Import a Spotify playlist |
| `t` `T` | Lyrics or queue, and lyrics on the whole window |
| `0` | Show only queue and cover, for a small window |
| `R` | Read the music in your folder |
| `q` | Quit: next time you find the queue where you left it |

The menu is enough for most things. [All the settings](docs/settings.md) are in one readable
file, all optional.

## Also from the command line

```sh
musicah play "artist title"       # search and play, or give it a file or a link
musicah download "artist title"   # keep a song in your music folder
musicah search "words" --json     # what it finds, for other programs to read
musicah --info                    # versions, audio outputs, your statistics
```

<details>
<summary>See it, and use it in your scripts</summary>

![Playing a song and reading the statistics from the command line](docs/images/commands.gif)

`play` needs no terminal, ends with the song, and its exit code says whether it worked.
`download` writes only the path of the file to standard output. On
Linux, other programs can also control the interface through MPRIS, for example with
`playerctl`.

</details>

## Online music

musicah talks directly to YouTube, YouTube Music and SoundCloud, to GitHub for updates,
to [LRCLIB](https://lrclib.net) for lyrics, and to Spotify only when you import a playlist.
There are no other servers. [What it asks, and when](docs/online-music.md).

It is an unofficial project, not affiliated with or endorsed by Google, YouTube, SoundCloud
or Spotify; their names belong to their owners. It relies on interfaces that can change
at any time, so online playback may stop working until an update. You are responsible
for respecting the terms of the services you use and the rights of the artists.

## If something is wrong

- **No sound**: look at the outputs in `musicah --info` and put the name of the right
  one in `audio_device`, in the [settings](docs/settings.md).
- **Online tracks do not start**: run musicah again after a few minutes, it may have
  downloaded a newer yt-dlp. If you set `update_tools = false`, update yt-dlp yourself.
- **Covers made of blocks**: your terminal does not support sixel or kitty
  graphics, or it is Konsole, where they are turned off for now.

Anything else: [open an issue](https://github.com/musicah-player/musicah/issues). The log
often says why. It is `~/.local/state/musicah/musicah.log` on Linux and
`%LOCALAPPDATA%\musicah\state\musicah.log` on Windows.

## What comes next

- **More ways to make it yours**: themes, more languages, and plugins later on
- **Playlists from more services**, such as Apple Music and Deezer
- Media keys on Windows

No dates, since this is made in spare time. If one of these matters to you, or
something is missing, [say it in an issue](https://github.com/musicah-player/musicah/issues).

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
Pixabay, some of them recolored.

</details>
