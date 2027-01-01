# Settings

The most common ones are in the menu: `F1`, then `Tab`. They are all in
`~/.config/musicah/config.toml` on Linux and `%APPDATA%\musicah\config.toml` on Windows,
and they are all optional. The menu changes only its own values there, and leaves your
comments alone.

```toml
music_dir = "~/Music"
language = "en"
volume = 0.85
```

## All the settings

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

## Volume of the tracks

The volume of the tracks is evened out by these, in their own section:

```toml
[normalization]
enabled = true
target_lufs = -14.0    # higher is louder
max_boost_db = 6.0     # how much a quiet track can be raised
```

## Keys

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

## Where it keeps your data

| | Linux | Windows |
|---|---|---|
| Library and playlists | `~/.local/share/musicah` | `%LOCALAPPDATA%\musicah\data` |
| Queue and log | `~/.local/state/musicah` | `%LOCALAPPDATA%\musicah\state` |
| Covers and lyrics | `~/.cache/musicah` | `%LOCALAPPDATA%\musicah\cache` |
