# Online music

musicah talks directly to YouTube, YouTube Music and SoundCloud, to GitHub for updates, to
[LRCLIB](https://lrclib.net) for lyrics, and to Spotify only when you import a playlist.
There are no other servers.

## What it asks, and when

**Tracks.** To start at once, musicah asks YouTube or SoundCloud for the address of a
track as soon as you stop on it, and for the one you left when you open the program. At
times it also reads the last KiB of the track, to check that the address works. While a
track plays, the next one in the queue is downloaded to memory. YouTube gives every
anonymous visitor a number: musicah keeps it only while it runs.

**Lyrics.** When a track starts, musicah asks LRCLIB, a free collection made by its users,
for the lyrics. LRCLIB gets the title, artist, album and length of the track, also for
your own files. What it finds stays on your computer, and is not asked again. To ask only
when you open the lyrics, turn them off in the settings (`F1`, then `Tab`).

**Spotify.** When you import a Spotify playlist, musicah reads the page that anyone with
the link can open, without an account. Long playlists need a real browser: musicah opens
yours for some seconds, without a window and with an empty profile, deleted at the end.
Then it looks for the songs on YouTube Music slowly, one every two seconds, so as not to
be refused. For now it takes up to 400 songs from each playlist.

## yt-dlp and Deno

To open online tracks it needs yt-dlp and Deno. It uses the ones on your system when they
are current. Otherwise it keeps its own copies (about 100 MB each on disk), downloaded
from their official GitHub releases and checked against their SHA-256. While its interface
is open it looks for a new yt-dlp once a day, because an old one stops working when
YouTube changes something, and goes back to the previous one if the new one fails. The
first download is about 85 MB.
