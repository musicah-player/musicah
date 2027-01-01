# Changelog

## 0.1.5

Playlists from Spotify, and faster SoundCloud. Tried on Linux. On Windows it passes the
automatic tests, but nobody has used this version there yet: reports are welcome.

- Import a Spotify playlist: press `I` and paste the link that "Share" gives. Choose the
  songs to keep, and musicah finds them on YouTube Music, one every two seconds. You can
  already listen to the first ones. At the end it says which ones to check. Up to 400 songs.
  With 80 or more, it needs a browser to read them all: Firefox, Chrome, Edge, Brave,
  Vivaldi and others made from them
- SoundCloud tracks start in about a second and a half instead of six: the music begins with
  the first ten seconds of the track, while the rest arrives. Long mixes no longer wait for
  the whole download
- A SoundCloud track you stop on is looked up before you press `Enter`, as for YouTube
- When a search or a page fails, the message is in your language and says why
- Without a connection, the message no longer suggests `Space` when that would pause the
  track that is playing
- musicah looks for a new version once a day, and asks before installing it. `Enter`
  downloads it, checks it and opens it, with the same queue. `musicah --update` does the same
  from the terminal. Copies that came from a package manager, or that you compiled, are left
  alone
- After an update, musicah shows once what is new, with its new mascot.
  `update_notice = false` turns both off
- Changing a setting from the menu never takes your comments away from `config.toml`
- If two commands have the same key in `config.toml`, musicah says it. Digits work there
  without quotes too
- Lyrics are found for more remastered songs

## 0.1.4

Many more audio formats. Tried on Linux. On Windows it passes the automatic tests, but nobody
has used this version there yet: reports are welcome.

- Monkey's Audio, WavPack, DSD, WMA, Musepack, TTA, DTS and many others play. The installer
  asks if you want them, since they take 5 MB more. With ffmpeg on your system they just work
- AIFF, CAF, MP2 and ADPCM play without adding anything
- A file is recognized by what is inside, also with a wrong extension or without one
- HE-AAC, common in recordings from the radio, has its high frequencies back
- AAC and Opus with more than two channels play, in stereo
- Lists show the format of your files
- A yt-dlp that was just downloaded is no longer taken for a broken one by chance
- `musicah play` no longer makes loud noise with some formats that it did not know

## 0.1.3

Lyrics, and a menu to choose your keys and settings. Tried on Linux. On Windows it passes the
automatic tests, but nobody has used this version there yet: reports are welcome.

- `F1` opens a menu with every command and its key. `Enter` on a command gives it the key
  you press next: handy on small keyboards
- The same menu has the settings: language, music folder, audio output, even volume, where to
  search first, lyrics, level meters
- Lyrics, in the place of the queue as soon as a track starts. They follow the song line by
  line, and come from [LRCLIB](https://lrclib.net). `t` goes back to the queue, `T` shows them
  on the whole window with a large cover, and the settings can turn them off. When a song
  has none, a message says so and the queue stays
- `0` shows only the queue, the cover and what is playing, for a small window
- Narrow windows show the cover under the queue
- The installer for Windows waits for the antivirus to finish with the new file, instead of
  stopping with an error, and an update that fails leaves the version you had

## 0.1.2

The first song starts sooner, and going back to a song is immediate. Tried on Linux. On
Windows it passes the automatic tests, but nobody has used this version there yet: reports
are welcome.

- The first song after opening musicah no longer takes much longer than the others from time
  to time
- Repeating a song, or going back to the one before, no longer downloads it again: it starts
  at once, from memory
- `musicah search` lists what it finds, and with `--json` other programs can read it
- `musicah download` writes only the path of the file to standard output, on Windows without
  the `\\?\` in front
- The command line shows how the first download of yt-dlp and Deno is going
- Tracks protected by SoundCloud are skipped at once after the first time
- `V` on a file of yours opens the album you have on disk, without the network

## 0.1.1

Online music starts and is found much sooner. Tried on Linux. On Windows it passes the
automatic tests, but nobody has used this version there yet: reports are welcome.

- YouTube tracks start much sooner: in about a second and a half instead of six, and
  almost at once if you stop on a track before playing it, or press Space right after
  opening musicah
- Searches show their results in about half a second instead of three or more. SoundCloud,
  which is slower, adds its own at the end of the list when they arrive
- Searches on YouTube Music find about twice as many songs. Those whose title or artist is
  what you typed come first, the most played ones at the top
- Songs found online show how many times they were played, when the window is wide enough
- When YouTube limits the requests, musicah stops and says so after two attempts, instead of
  insisting and skipping one track after the other. The downloads still waiting stop too
- The next track in the queue is prepared with a fifth of the work
- A missing network is reported in a couple of seconds
- Tracks that YouTube keeps for signed-in adults are skipped at once after the first time
- Covers take less memory
- Moving forward or back while a track opens no longer uses the position of the one before,
  and quick presses add up while an online track loads
- An online track whose address is renewed halfway no longer risks stopping there
- `musicah download` fails, as it should, when the file does not exist

## 0.1.0

The first public version.

- Plays YouTube Music, YouTube, SoundCloud and local files, with one search and one
  queue
- Favorites, playlists, saved albums, history and most played tracks, kept on your
  computer
- Artist pages and full albums
- Gapless playback, loudness normalization and live level meters
- Covers in the terminal, sharp where sixel graphics are supported
- Downloads for offline listening, in the original format
- Media keys and desktop controls on Linux
- Keeps yt-dlp and Deno current by itself
- English and Italian
- Installers for Linux and Windows
