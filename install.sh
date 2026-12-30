#!/bin/sh
# Installs musicah in ~/.local/bin, updates it or removes it.
#
#   curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/musicah-player/musicah/main/install.sh | sh -s -- --uninstall
#
# It downloads the latest release and checks it. It asks before doing anything
# else: installing system libraries, writing settings or changing your PATH.

set -u

REPO='musicah-player/musicah'

usage() {
  cat <<'END'
Options:
  --uninstall   remove musicah
  --yes         ask nothing: only install, update or remove the program
  --formats     add the rarer audio formats without asking
  --dir DIR     where to install (default: ~/.local/bin)
  --help        show this help

Environment:
  MUSICAH_URL   where to download from (default: the latest GitHub release)
  NO_COLOR      set it for plain output without the animation
END
}

# >>> logo 7-tre-fonti: generated, do not edit by hand
LOGO_ROWS=6
LOGO_FRAMES='0 1 2 3 4 5 6 7 8 9 10 11 10 12 13 14 15 16 17 18 19 9 11 10 12 13 14 15 16 17 18 19 9 11 10'
LOGO_LAST=10
logo_frame() {
  case $1 in
    0) printf '                \033[0m\n                \033[0m\n                \033[0m\n                \033[0m\n                \033[0m\n                \033[0m\n' ;;
    1) printf '    \033[0;39m██\033[0m          \033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m          \033[0m\n  \033[0;31m████\033[0m          \033[0m\n   \033[0;31m▀▀\033[0m           \033[0m\n                \033[0m\n                \033[0m\n' ;;
    2) printf '    \033[0;39m████\033[0m        \033[0m\n    \033[0;39m██▀▀\033[0m        \033[0m\n  \033[0;31m▄███\033[0m          \033[0m\n  \033[0;31m▀██▀\033[0m          \033[0m\n                \033[0m\n                \033[0m\n' ;;
    3) printf '    \033[0;39m██████\033[0m      \033[0m\n    \033[0;39m██▀▀▀▀\033[0m      \033[0m\n    \033[0;39m██\033[0m          \033[0m\n  \033[0;31m▄███\033[0m          \033[0m\n  \033[0;31m▀██▀\033[0m          \033[0m\n                \033[0m\n' ;;
    4) printf '    \033[0;39m████████\033[0m    \033[0m\n    \033[0;39m██▀▀\033[0;39;43m▀▀▀\033[0;39m▀\033[0m    \033[0m\n    \033[0;39m██\033[0m \033[0;33m████\033[0m     \033[0m\n    \033[0;39m██\033[0m  \033[0;33m▀▀\033[0m      \033[0m\n  \033[0;31m▄███\033[0m          \033[0m\n  \033[0;31m▀██▀\033[0m          \033[0m\n' ;;
    5) printf '    \033[0;39m██████████\033[0m  \033[0m\n    \033[0;39m██▀▀▀██▀▀▀\033[0m  \033[0m\n    \033[0;39m██\033[0m \033[0;33m▄███\033[0m     \033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m \033[0;33m▀██▀\033[0m     \033[0m\n  \033[0;31m████\033[0m          \033[0m\n   \033[0;31m▀▀\033[0m           \033[0m\n' ;;
    6) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀▀▀\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m     \033[0m\n    \033[0;39m██\033[0m \033[0;33m▄███\033[0m     \033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▀██▀\033[0m     \033[0m\n  \033[0;31m▀██▀\033[0m          \033[0m\n' ;;
    7) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀\033[0;39;42m▀▀▀\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m \033[0;32m████\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m  \033[0;32m▀▀\033[0m \033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▄███\033[0m     \033[0m\n  \033[0;31m▀██▀\033[0m \033[0;33m▀██▀\033[0m     \033[0m\n' ;;
    8) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m \033[0;32m▄███\033[0m\n    \033[0;39m██\033[0m  \033[0;33m▄\033[0;39;43m▀▀\033[0m \033[0;32m▀██▀\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m████\033[0m     \033[0m\n  \033[0;31m▀██▀\033[0m  \033[0;33m▀▀\033[0m      \033[0m\n' ;;
    9) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m \033[0;32m▄███\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▄███\033[0m \033[0;32m▀██▀\033[0m\n  \033[0;31m▀██▀\033[0m \033[0;33m▀██▀\033[0m     \033[0m\n' ;;
    10) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▄███\033[0m \033[0;32m▄███\033[0m\n  \033[0;31m▀██▀\033[0m \033[0;33m▀██▀\033[0m \033[0;32m▀██▀\033[0m\n' ;;
    11) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m  \033[0;32m▄\033[0;39;42m▀▀\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▄███\033[0m \033[0;32m████\033[0m\n  \033[0;31m▀██▀\033[0m \033[0;33m▀██▀\033[0m  \033[0;32m▀▀\033[0m \033[0m\n' ;;
    12) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m████\033[0m \033[0;33m▄███\033[0m \033[0;32m▄███\033[0m\n   \033[0;31m▀▀\033[0m  \033[0;33m▀██▀\033[0m \033[0;32m▀██▀\033[0m\n' ;;
    13) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m▄███\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m▀██▀\033[0m \033[0;33m▄███\033[0m \033[0;32m▄███\033[0m\n       \033[0;33m▀██▀\033[0m \033[0;32m▀██▀\033[0m\n' ;;
    14) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m████\033[0m  \033[0;33m▄\033[0;39;43m▀▀\033[0m   \033[0;39m██\033[0m\n   \033[0;31m▀▀\033[0m  \033[0;33m████\033[0m \033[0;32m▄███\033[0m\n        \033[0;33m▀▀\033[0m  \033[0;32m▀██▀\033[0m\n' ;;
    15) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m   \033[0;39m██\033[0m   \033[0;39m██\033[0m\n  \033[0;31m████\033[0m \033[0;33m▄███\033[0m   \033[0;39m██\033[0m\n   \033[0;31m▀▀\033[0m  \033[0;33m▀██▀\033[0m \033[0;32m▄███\033[0m\n            \033[0;32m▀██▀\033[0m\n' ;;
    16) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m  \033[0;33m▄\033[0;39;43m▀▀\033[0m   \033[0;39m██\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m████\033[0m  \033[0;32m▄\033[0;39;42m▀▀\033[0m\n  \033[0;31m▀██▀\033[0m  \033[0;33m▀▀\033[0m  \033[0;32m████\033[0m\n             \033[0;32m▀▀\033[0m \033[0m\n' ;;
    17) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m  \033[0;33m▄\033[0;39;43m▀▀\033[0m   \033[0;39m██\033[0m\n   \033[0;31m▄\033[0;39;41m▀▀\033[0m \033[0;33m████\033[0m \033[0;32m▄███\033[0m\n  \033[0;31m████\033[0m  \033[0;33m▀▀\033[0m  \033[0;32m▀██▀\033[0m\n   \033[0;31m▀▀\033[0m           \033[0m\n' ;;
    18) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m  \033[0;32m▄\033[0;39;42m▀▀\033[0m\n    \033[0;39m██\033[0m \033[0;33m▄███\033[0m \033[0;32m████\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m▀██▀\033[0m  \033[0;32m▀▀\033[0m \033[0m\n  \033[0;31m▀██▀\033[0m          \033[0m\n' ;;
    19) printf '    \033[0;39m███████████▄\033[0m\n    \033[0;39m██▀▀▀██▀▀▀██\033[0m\n    \033[0;39m██\033[0m   \033[0;39m██\033[0m  \033[0;32m▄\033[0;39;42m▀▀\033[0m\n    \033[0;39m██\033[0m  \033[0;33m▄\033[0;39;43m▀▀\033[0m \033[0;32m████\033[0m\n  \033[0;31m▄███\033[0m \033[0;33m████\033[0m  \033[0;32m▀▀\033[0m \033[0m\n  \033[0;31m▀██▀\033[0m  \033[0;33m▀▀\033[0m      \033[0m\n' ;;
  esac
}
# <<< logo

say_setup() {
  case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in
    it*)
      LOCALE=it; YES='s'; T_YES='[S/n]'; T_NO='[s/N]'
      T_TAGLINE='YouTube Music, SoundCloud e i tuoi file, nel terminale'
      T_SYSTEM='Sistema'; T_DOWNLOAD='Scarico musicah'; T_CHECK='File verificato (SHA-256)'
      T_LIBS='Librerie audio'; T_INSTALLED='Installato'; T_UPDATED='Aggiornato'; T_IN='in'
      T_MISSING='Mancano le librerie audio di sistema. Si installano così:'
      Q_LIBS='Lancio io questo comando? Può chiederti la password'
      Q_MUSIC='Dove tieni la tua musica?'; T_CONFIG='Impostazioni in'
      Q_PATH='Aggiungo questa cartella al PATH in'
      T_PATH='Per avviarlo scrivendo solo musicah, aggiungi questa riga alla configurazione della shell:'
      T_PATH_DONE='Aggiunta. Vale dai prossimi terminali che apri'
      T_FORMATS='Formati rari'; T_GET_FORMATS='Scarico i formati rari'; T_FFMPEG='con ffmpeg, che hai già'
      Q_FORMATS='Vuoi anche i formati audio rari, come APE, WavPack, DSD, WMA e DTS? Sono 5 MB'
      Q_START='Lo avvio adesso?'; T_START='Per iniziare scrivi'
      T_KEYS='/ cerca   R legge la tua musica   Spazio pausa   F1 tutti i tasti   q esci'
      T_REMOVED='Tolto'; T_ABSENT='Qui non è installato:'
      Q_DATA='Cancello anche impostazioni, playlist e cronologia? La musica scaricata resta'
      T_KEPT='Impostazioni e libreria sono rimaste dove erano: le ritrovi se lo reinstalli.'
      E_OPTION='Opzione sconosciuta:'; E_VALUE='Manca il valore di'
      E_SYSTEM='Per ora ci sono versioni pronte solo per Linux x86_64. Il tuo sistema:'
      E_MUSL='Le versioni pronte richiedono glibc, che questa distribuzione non usa: va compilato dai sorgenti.'
      E_CURL='Serve curl oppure wget.'; E_SHA='Serve sha256sum oppure shasum.'
      E_DOWNLOAD='Download non riuscito:'; E_CHECK='Il file scaricato non corrisponde al suo SHA-256: non installo nulla.'
      E_LIBS='Installa queste librerie e riprova:'; E_WRITE='Non riesco a scrivere in'
      E_GLIBC='Questo sistema è troppo vecchio: serve almeno glibc'
      E_PIPEWIRE='Il PipeWire di questo sistema è troppo vecchio: serve almeno la versione 0.3.50.'
      E_RUN='Su questo sistema il programma non parte:' ;;
    *)
      LOCALE=en; YES='y'; T_YES='[Y/n]'; T_NO='[y/N]'
      T_TAGLINE='YouTube Music, SoundCloud and your files, in the terminal'
      T_SYSTEM='System'; T_DOWNLOAD='Downloading musicah'; T_CHECK='File verified (SHA-256)'
      T_LIBS='Audio libraries'; T_INSTALLED='Installed'; T_UPDATED='Updated'; T_IN='in'
      T_MISSING='The audio libraries of the system are missing. This installs them:'
      Q_LIBS='Shall I run this command? It may ask for your password'
      Q_MUSIC='Where do you keep your music?'; T_CONFIG='Settings in'
      Q_PATH='Shall I add this folder to your PATH in'
      T_PATH='To start it by typing just musicah, add this line to your shell configuration:'
      T_PATH_DONE='Added. It works in the terminals you open from now on'
      T_FORMATS='Rarer formats'; T_GET_FORMATS='Downloading the rarer formats'; T_FFMPEG='with ffmpeg, which you have'
      Q_FORMATS='Do you want the rarer audio formats too, such as APE, WavPack, DSD, WMA and DTS? They take 5 MB'
      Q_START='Start it now?'; T_START='To start, type'
      T_KEYS='/ search   R reads your music   Space pause   F1 all keys   q quit'
      T_REMOVED='Removed'; T_ABSENT='It is not installed here:'
      Q_DATA='Delete settings, playlists and history too? Downloaded music stays'
      T_KEPT='Settings and library are still there: you will find them if you install it again.'
      E_OPTION='Unknown option:'; E_VALUE='Missing value for'
      E_SYSTEM='Ready-made builds are only available for Linux x86_64 for now. Your system:'
      E_MUSL='Ready-made builds need glibc, which this distribution does not use: build it from source.'
      E_CURL='curl or wget is needed.'; E_SHA='sha256sum or shasum is needed.'
      E_DOWNLOAD='Download failed:'; E_CHECK='The downloaded file does not match its SHA-256: nothing was installed.'
      E_LIBS='Install these libraries and try again:'; E_WRITE='Cannot write to'
      E_GLIBC='This system is too old: it needs at least glibc'
      E_PIPEWIRE='The PipeWire of this system is too old: it needs at least version 0.3.50.'
      E_RUN='The program does not start on this system:' ;;
  esac
}

ok()   { printf '  %s✓%s %s\n' "$GREEN" "$OFF" "$*"; }
note() { printf '  %s\n' "$*"; }
fail() { printf '  %s✗%s %s\n' "$RED" "$OFF" "$*" >&2; exit 1; }

# The script itself arrives on the standard input: answers come from the terminal.
ask() { # question, hint; the answer is in $ANSWER
  printf '  %s?%s %s %s%s%s ' "$CYAN" "$OFF" "$1" "$DIM" "$2" "$OFF"
  [ -z "$FANCY" ] || printf '\033[?25h'
  ANSWER=''
  read -r ANSWER <&3 || printf '\n'
  [ -z "$FANCY" ] || printf '\033[?25l'
}

agree() { # question, answer to an empty line: yes or no
  [ -n "$ASK" ] || return 1
  if [ "$2" = yes ]; then ask "$1" "$T_YES"; else ask "$1" "$T_NO"; fi
  case ${ANSWER:-$2} in
    [Yy]* | "$YES"* | "$(printf '%s' "$YES" | tr '[:lower:]' '[:upper:]')"*) return 0 ;;
    *) return 1 ;;
  esac
}

cleanup() {
  [ -z "$PID" ] || kill "$PID" 2>/dev/null
  [ -z "$TMP" ] || rm -rf "$TMP"
  [ -z "$NEW" ] || rm -f "$NEW"
  [ -z "$FANCY" ] || printf '\033[0m\033[?25h'
}

show_logo() {
  [ -n "$FANCY" ] || { printf '\n  musicah\n  %s\n\n' "$T_TAGLINE"; return; }
  printf '\n'
  if sleep 0.01 2>/dev/null; then
    first=1
    for f in $LOGO_FRAMES; do
      [ -n "$first" ] || printf '\033[%sA' "$LOGO_ROWS"
      first=''
      logo_frame "$f"
      sleep 0.05
    done
  else
    logo_frame "$LOGO_LAST"
  fi
  printf '\n  %smusicah%s\n  %s%s%s\n\n' "$BOLD" "$OFF" "$DIM" "$T_TAGLINE" "$OFF"
}

fetch() { # url, file
  if command -v curl >/dev/null 2>&1; then curl -fsSL --retry 2 -o "$2" "$1"
  else wget -q -O "$2" "$1"; fi
}

# Downloads while three little notes bounce next to the text.
download() { # url, file, text
  fetch "$1" "$2" 2>"$TMP/error" &
  PID=$!
  if [ -n "$FANCY" ]; then
    while kill -0 "$PID" 2>/dev/null; do
      for b in '▁▄▇' '▂▆▆' '▄▇▄' '▆▆▂' '▇▄▁' '▆▂▂' '▄▁▄' '▂▂▆'; do
        kill -0 "$PID" 2>/dev/null || break
        printf '\r  %s%s%s %s' "$CYAN" "$b" "$OFF" "$3"
        sleep 0.09 2>/dev/null || sleep 1
      done
    done
    printf '\r\033[K'
  fi
  wait "$PID"; status=$?
  PID=''
  [ "$status" -eq 0 ] || fail "$E_DOWNLOAD $1 $(head -n 1 "$TMP/error")"
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

# Downloads a program of the release to $TMP, and checks it.
get_program() { # file, text
  download "$URL/$1" "$TMP/$1" "$2"
  download "$URL/$1.sha256" "$TMP/$1.sha256" "$2"
  ok "$2 ($(( ($(wc -c < "$TMP/$1") + 524288) / 1048576 )) MB)"

  want=$(cut -d ' ' -f 1 < "$TMP/$1.sha256")
  { [ -n "$want" ] && [ "$(sha256 "$TMP/$1")" = "$want" ]; } || fail "$E_CHECK"
  ok "$T_CHECK"
  chmod 755 "$TMP/$1"
}

# Copies next to the target and renames: a program that is running is never left
# half written.
put_program() { # file, name
  NEW="$DIR/.$2.new.$$"
  { cp "$TMP/$1" "$NEW" 2>/dev/null && mv -f "$NEW" "$DIR/$2"; } || fail "$E_WRITE $DIR"
  NEW=''
}

# The command that installs PipeWire and ALSA on this distribution, if known.
library_command() {
  if command -v apt-get >/dev/null 2>&1; then
    # Debian 13 and Ubuntu 24.04 gave these packages another name.
    suffix=''
    [ -z "$(apt-cache pkgnames libasound2t64 2>/dev/null)" ] || suffix=t64
    echo "apt-get install -y libpipewire-0.3-0$suffix libasound2$suffix"
  elif command -v dnf >/dev/null 2>&1; then echo 'dnf install -y pipewire-libs alsa-lib'
  elif command -v pacman >/dev/null 2>&1; then echo 'pacman -S --needed --noconfirm libpipewire alsa-lib'
  elif command -v zypper >/dev/null 2>&1; then echo 'zypper --non-interactive install libpipewire-0_3-0 libasound2'
  elif command -v emerge >/dev/null 2>&1; then echo 'emerge --noreplace media-video/pipewire media-libs/alsa-lib'
  fi
}

missing_libraries() { # program
  ldd "$1" 2>&1 | sed -n 's/^[[:space:]]*\([^ ]*\) => not found.*/\1/p' | sort -u | tr '\n' ' '
}

check_libraries() { # program
  command -v ldd >/dev/null 2>&1 || return 0
  # "version `GLIBC_2.39' not found (required by …)": the system is too old.
  glibc=$(ldd "$1" 2>&1 | sed -n "s/.*version .GLIBC_\([0-9.]*\)' not found.*/\1/p" | sort -t . -k 2n | tail -n 1)
  [ -z "$glibc" ] || fail "$E_GLIBC $glibc"

  missing=$(missing_libraries "$1")
  if [ -n "$missing" ]; then
    install=$(library_command)
    [ -n "$install" ] || fail "$E_LIBS $missing"
    if [ "$(id -u)" -ne 0 ]; then
      if command -v sudo >/dev/null 2>&1; then install="sudo $install"
      elif command -v doas >/dev/null 2>&1; then install="doas $install"; fi
    fi
    note "$T_MISSING"
    printf '\n    %s%s%s\n\n' "$BOLD" "$install" "$OFF"
    agree "$Q_LIBS" no || exit 1
    # Without quotes on purpose: a command made of simple words. What counts is
    # whether the libraries are there afterwards.
    $install <&3
    missing=$(missing_libraries "$1")
    [ -z "$missing" ] || fail "$E_LIBS $missing"
  fi
  ok "$T_LIBS"
}

# Shortens the home folder to ~.
tilde() {
  case $1 in "$HOME"/*) printf '~%s' "${1#"$HOME"}" ;; *) printf '%s' "$1" ;; esac
}

# The first time, asks for the music folder and writes it with the language.
first_settings() {
  config="${XDG_CONFIG_HOME:-$HOME/.config}/musicah/config.toml"
  { [ -n "$ASK" ] && [ ! -e "$config" ]; } || return 0
  music=$(xdg-user-dir MUSIC 2>/dev/null)
  { [ -n "$music" ] && [ "${music%/}" != "$HOME" ]; } || music="$HOME/Music"
  ask "$Q_MUSIC" "[$(tilde "$music")]"
  music=$(printf '%s' "${ANSWER:-$(tilde "$music")}" | sed 's/[\\"]/\\&/g')
  { mkdir -p "${config%/*}" && printf 'language = "%s"\nmusic_dir = "%s"\n' "$LOCALE" "$music" > "$config"; } 2>/dev/null ||
    fail "$E_WRITE $config"
  ok "$T_CONFIG $(tilde "$config")"
}

# Makes the folder reachable by name, or says how.
check_path() {
  case ":$PATH:" in *":$DIR:"*) return ;; esac
  line="export PATH=\"$DIR:\$PATH\""
  shell=${SHELL:-}
  case ${shell##*/} in
    bash) profile="$HOME/.bashrc" ;;
    zsh) profile="${ZDOTDIR:-$HOME}/.zshrc" ;;
    fish) profile="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"; line="fish_add_path \"$DIR\"" ;;
    *) profile='' ;;
  esac
  # Already there: only this terminal does not know yet.
  if [ -n "$profile" ] && grep -qsF "$line" "$profile"; then return; fi
  if [ -n "$profile" ] && agree "$Q_PATH $(tilde "$profile")?" yes; then
    { mkdir -p "${profile%/*}" && printf '\n%s\n' "$line" >> "$profile"; } 2>/dev/null || fail "$E_WRITE $profile"
    ok "$T_PATH_DONE"
  else
    printf '\n  %s\n    %s\n' "$T_PATH" "$line"
  fi
}

# The rarer formats are read by a small ffmpeg, a separate program. Whoever has
# it already gets the new one without a question.
rare_formats() {
  if [ -z "$FORMATS" ] && [ ! -e "$DIR/musicah-formats" ]; then
    if command -v ffmpeg >/dev/null 2>&1; then ok "$T_FORMATS: $T_FFMPEG"; return; fi
    agree "$Q_FORMATS" no || return 0
  fi
  file=musicah-formats-linux-x86_64
  get_program "$file" "$T_GET_FORMATS"
  "$TMP/$file" -version >/dev/null 2>&1 || fail "$E_RUN $file"
  put_program "$file" musicah-formats
  ok "$T_FORMATS: $(tilde "$DIR")/musicah-formats"
}

install_musicah() {
  system="$(uname -s) $(uname -m)"
  [ "$system" = 'Linux x86_64' ] || fail "$E_SYSTEM $system"
  case $(ldd --version 2>&1) in *musl*) fail "$E_MUSL" ;; esac
  command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 || fail "$E_CURL"
  command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || fail "$E_SHA"
  ok "$T_SYSTEM: $( (. /etc/os-release && printf '%s' "$PRETTY_NAME") 2>/dev/null || echo "$system")"

  URL=${MUSICAH_URL:-https://github.com/$REPO/releases/latest/download}
  file=musicah-linux-x86_64
  TMP=$(mktemp -d) || exit 1
  get_program "$file" "$T_DOWNLOAD"
  check_libraries "$TMP/$file"
  version=$("$TMP/$file" --version 2>&1) || case $version in
    *'undefined symbol: pw_'*) fail "$E_PIPEWIRE" ;;
    *) fail "$E_RUN $version" ;;
  esac

  result="$T_INSTALLED $version"
  old=$("$DIR/musicah" --version 2>/dev/null) && [ "$old" != "$version" ] &&
    result="$T_UPDATED ${old#musicah } → ${version#musicah }"
  mkdir -p "$DIR" 2>/dev/null || fail "$E_WRITE $DIR"
  put_program "$file" musicah
  ok "$result $T_IN $(tilde "$DIR")"

  first_settings
  check_path
  rare_formats
  printf '\n  %s %smusicah%s\n  %s%s%s\n\n' "$T_START" "$BOLD" "$OFF" "$DIM" "$T_KEYS" "$OFF"
  if agree "$Q_START" yes; then
    cleanup
    trap - EXIT
    exec "$DIR/musicah" <&3 3<&-
  fi
}

uninstall_musicah() {
  if [ -e "$DIR/musicah" ]; then
    rm -f "$DIR/musicah" "$DIR/musicah-formats" || fail "$E_WRITE $DIR"
    ok "$T_REMOVED: $(tilde "$DIR")/musicah"
  else
    note "$T_ABSENT $(tilde "$DIR")"
  fi
  found=''
  for folder in "${XDG_CONFIG_HOME:-$HOME/.config}" "${XDG_DATA_HOME:-$HOME/.local/share}" \
    "${XDG_STATE_HOME:-$HOME/.local/state}" "${XDG_CACHE_HOME:-$HOME/.cache}"; do
    [ ! -d "$folder/musicah" ] || found=1
  done
  [ -n "$found" ] || return 0
  if agree "$Q_DATA" no; then
    for folder in "${XDG_CONFIG_HOME:-$HOME/.config}" "${XDG_DATA_HOME:-$HOME/.local/share}" \
      "${XDG_STATE_HOME:-$HOME/.local/state}" "${XDG_CACHE_HOME:-$HOME/.cache}"; do
      [ -d "$folder/musicah" ] || continue
      rm -rf "$folder/musicah"
      ok "$T_REMOVED: $(tilde "$folder")/musicah"
    done
  else
    note "$T_KEPT"
  fi
}

main() {
  PID=''; TMP=''; NEW=''; FANCY=''
  GREEN=''; RED=''; CYAN=''; BOLD=''; DIM=''; OFF=''
  ACTION=install_musicah; ASK=1; FORMATS=''; DIR="$HOME/.local/bin"
  say_setup
  while [ $# -gt 0 ]; do
    case $1 in
      --uninstall) ACTION=uninstall_musicah ;;
      --yes) ASK='' ;;
      --formats) FORMATS=1 ;;
      --dir) [ $# -gt 1 ] || fail "$E_VALUE --dir"; DIR=$2; shift ;;
      --help) usage; exit 0 ;;
      *) fail "$E_OPTION $1" ;;
    esac
    shift
  done
  case $DIR in /*) ;; *) DIR="$PWD/$DIR" ;; esac
  # Without a terminal there is nobody to answer.
  if [ -n "$ASK" ] && [ -t 1 ] && (: </dev/tty) 2>/dev/null; then exec 3</dev/tty; else ASK=''; fi

  # Colours are the terminal's own, so the logo follows its theme.
  if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
    FANCY=1
    e=$(printf '\033')
    GREEN="${e}[32m"; RED="${e}[31m"; CYAN="${e}[36m"; BOLD="${e}[1m"; DIM="${e}[2m"; OFF="${e}[0m"
    printf '\033[?25l'
  fi
  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM HUP

  show_logo
  $ACTION
}

# On the last line, so that an interrupted download of this script runs nothing.
main "$@"
