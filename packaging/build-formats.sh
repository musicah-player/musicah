#!/bin/sh
# Builds musicah-formats: an ffmpeg that only decodes audio, for the formats
# musicah does not read by itself.
#
#   packaging/build-formats.sh linux|windows FOLDER
#
# The Windows one is built on Linux with MinGW. Next to the program goes its
# SHA-256, and the source it was made from.

set -eu

VERSION=8.1.4
# Checked against the signature of the FFmpeg release key.
SHA256=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
SOURCE="ffmpeg-$VERSION.tar.xz"

system=$1
mkdir -p "$2"
out=$(cd "$2" && pwd)
work=$(mktemp -d "$out/build.XXXXXX")
trap 'rm -rf "$work"' EXIT

[ -e "$out/$SOURCE" ] || curl -fsSL --retry 3 -o "$out/$SOURCE" "https://ffmpeg.org/releases/$SOURCE"
echo "$SHA256  $out/$SOURCE" | sha256sum -c -
tar xJf "$out/$SOURCE" -C "$work"
cd "$work/ffmpeg-$VERSION"

case $system in
  linux) file=musicah-formats-linux-x86_64; set -- ;;
  windows)
    file=musicah-formats-windows-x86_64.exe
    set -- --enable-cross-compile --arch=x86_64 --target-os=mingw32 \
      --cross-prefix=x86_64-w64-mingw32- --extra-ldflags=-static ;;
  *) echo "linux or windows, not $system" >&2; exit 1 ;;
esac

# All the audio decoders of ffmpeg itself, without those of other libraries. A few
# are listed there among the videos.
decoders=$(sed -n '/^\/\* audio codecs \*\//,/^\/\* subtitles \*\//s/.* ff_\([a-z0-9_]*\)_decoder;.*/\1/p' \
  libavcodec/allcodecs.c | paste -sd, -)

./configure "$@" \
  --disable-everything --disable-autodetect --disable-network --disable-doc --disable-debug \
  --disable-avdevice --disable-swscale --disable-ffplay --disable-ffprobe --disable-x86asm \
  --enable-small \
  --enable-decoder="$decoders,rka,speex,eightsvx_exp,eightsvx_fib,s302m,dvaudio" --enable-demuxers --enable-parsers \
  --enable-protocol=file,pipe \
  --enable-filter=aresample,aformat,anull,atrim \
  --enable-encoder=pcm_f32be --enable-muxer=au,image2pipe
make -j"$(nproc)"

# The name depends on the system it is built for.
program=ffmpeg
[ -e "$program" ] || program=ffmpeg.exe
cp "$program" "$out/$file"
cd "$out"
sha256sum "$file" > "$file.sha256"
ls -l "$file"
