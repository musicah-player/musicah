# Contributing

Thank you for wanting to help. musicah is made in spare time, so an answer may take a
few days.

**Something does not work?** Open an issue with the output of `musicah --info` and what
you did just before. **An idea?** Open an issue before writing code, so that nobody works
for nothing.

## Building it

You need Rust 1.89 or later and, on Linux, a C compiler, Clang and the development files of
PipeWire, ALSA, SQLite and Opus; on Windows, Visual Studio Build Tools and CMake.

```sh
cargo build --release
```

## Trying a change

```sh
cargo run            # the player
cargo test           # needs ffmpeg, no sound card
cargo fmt
cargo clippy --all-targets
```

The same checks run on Linux for every pull request, and the tests on Windows too. To try
things without touching your own library, start it with other folders:

```sh
cargo build
d=/tmp/musicah-try
XDG_CONFIG_HOME=$d XDG_DATA_HOME=$d XDG_STATE_HOME=$d XDG_CACHE_HOME=$d target/debug/musicah
```

On Windows, set `APPDATA` and `LOCALAPPDATA`.

## Where things are

| Folder in `src` | What is in it |
|---|---|
| `keymap` | The commands and their keys |
| `lyrics` | Finds the lyrics and their times |
| `tui/keys` | From a key to what it does |
| `tui/actions` | What the keys do |
| `tui/ui` | How the screen is drawn. The colors are in `style.rs` |
| `tui/state` | What the interface knows: views, selection, search |
| `tui/worker` | Slow work, away from the interface |
| `i18n` | Every text of the interface, one file for each language |
| `catalog` | Search, albums and artists on YouTube Music, YouTube and SoundCloud |
| `source` | Opening a track: files, network, yt-dlp |
| `engine`, `dsp` | Decoding, output, loudness |
| `library` | The database: tracks, playlists, history |
| `tools` | Downloading and updating yt-dlp and Deno |

## Adding a language

1. Copy `src/i18n/en.rs` to a file named after the language and translate it. A missing
   text does not compile, so nothing can be forgotten.
2. Add the language to `Language` in `src/i18n/mod.rs`; the compiler points at the few
   other places.
3. Texts name a key by its command, as in `{search}`: `cargo test` checks the names.

## Pull requests

One subject for each pull request, with a test when it fixes a bug. Contributions are
under the same license as the project, the GPL 3.0 or later.
