# Audio formats

musicah reads the common ones by itself: FLAC, MP3, MP2, AAC, ALAC, Opus, Vorbis, WAV, AIFF and
CAF, also inside MP4, Matroska, WebM and Ogg.

## The rarer ones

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
