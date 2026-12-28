#!/bin/sh
# musicah installer: downloads the latest release, checks it and puts it in ~/.local/bin.
# No root, no changes to your shell configuration.
#
#   MUSICAH_DIR   where to install          (default: ~/.local/bin)
#   MUSICAH_URL   where to download from    (default: the latest GitHub release)
#   NO_COLOR      set it for plain output without the animation

set -u

# Filled in when the project is published, for example "name/musicah".
REPO=''

# >>> logo 4-ombra: generated, do not edit by hand
LOGO_ROWS=7
LOGO_FRAMES='0 1 2 3 4 5 6 7 8 9 10 11 10 12 13 14 15 16 17 18 19 9 11 10 12 13 14 15 16 17 18 19 9 11 10'
LOGO_LAST=10
logo_frame() {
  case $1 in
    0) printf '                 \033[0m\n                 \033[0m\n                 \033[0m\n                 \033[0m\n                 \033[0m\n                 \033[0m\n                 \033[0m\n' ;;
    1) printf '    \033[0;39m██\033[0;90m▄\033[0m          \033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m          \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m          \033[0m\n                 \033[0m\n                 \033[0m\n                 \033[0m\n' ;;
    2) printf '    \033[0;39m████\033[0;90m▄\033[0m        \033[0m\n    \033[0;39m██\033[0;39;100m▀▀\033[0;90m█\033[0m        \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n                 \033[0m\n                 \033[0m\n' ;;
    3) printf '    \033[0;39m██████\033[0;90m▄\033[0m      \033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀▀\033[0;90m█\033[0m      \033[0m\n    \033[0;39m██\033[0;90m█\033[0m          \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n                 \033[0m\n' ;;
    4) printf '    \033[0;39m████████\033[0;90m▄\033[0m    \033[0m\n    \033[0;39m██\033[0;39;100m▀\033[0;39;46m▀▀▀▀\033[0;39;100m▀\033[0;90m█\033[0m    \033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m     \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n  \033[0;36m████\033[0;90m█\033[0m          \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n' ;;
    5) printf '    \033[0;39m██████████\033[0;90m▄\033[0m  \033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;90m█\033[0m  \033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n  \033[0;36m████\033[0;90m█\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m          \033[0m\n                 \033[0m\n' ;;
    6) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀▀▀\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m     \033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n  \033[0;36m████\033[0;90m█\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n' ;;
    7) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀\033[0;39;46m▀▀▀▀\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m     \033[0m\n   \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n' ;;
    8) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m \033[0;90m▀▀▀▀\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m     \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n' ;;
    9) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m \033[0;90m▀▀▀▀\033[0m\n   \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n' ;;
    10) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n   \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m\n' ;;
    11) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m\n   \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n' ;;
    12) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n        \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m\n' ;;
    13) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n   \033[0;90m▀▀▀▀\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n        \033[0;90m▀▀▀▀\033[0m \033[0;90m▀▀▀▀\033[0m\n' ;;
    14) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n       \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n             \033[0;90m▀▀▀▀\033[0m\n' ;;
    15) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n        \033[0;90m▀▀▀▀\033[0;36m████\033[0;90m█\033[0m\n             \033[0;90m▀▀▀▀\033[0m\n' ;;
    16) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n   \033[0;90m▀▀▀▀\033[0m     \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m\n                 \033[0m\n' ;;
    17) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0m\n  \033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m      \033[0;90m▀▀▀▀\033[0m\n                 \033[0m\n' ;;
    18) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0m \033[0;90m▀▀▀▀\033[0m     \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n' ;;
    19) printf '    \033[0;39m████████████\033[0;90m▄\033[0m\n    \033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;39;100m▀▀▀\033[0;39m██\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0m  \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0m\n    \033[0;39m██\033[0;90m█\033[0;36m▄▄\033[0;39;46m▀▀\033[0;90m█\033[0;36m████\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m\n  \033[0;36m████\033[0;90m█\033[0;36m▀\033[0;36;100m▀▀▀\033[0;90m█\033[0m     \033[0m\n   \033[0;90m▀▀▀▀\033[0m          \033[0m\n' ;;
  esac
}
# <<< logo

say_setup() {
  case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in
    it*)
      T_TAGLINE='YouTube Music, SoundCloud e i tuoi file, nel terminale'
      T_SYSTEM='Sistema'; T_DOWNLOAD='Scarico musicah'; T_CHECK='File verificato (SHA-256)'
      T_LIBS='Librerie di sistema'; T_INSTALLED='Installato in'; T_UPDATED='Aggiornato in'
      T_START='Per iniziare scrivi'; T_KEYS='/ cerca   Spazio pausa   F1 tutti i tasti   q esci'
      T_PATH='Questa cartella non è nel PATH. Aggiungi questa riga alla configurazione della tua shell:'
      E_SYSTEM='Per ora ci sono versioni pronte solo per Linux x86_64. Il tuo sistema:'
      E_REPO='musicah non è ancora pubblicato: indica da dove scaricarlo con MUSICAH_URL.'
      E_CURL='Serve curl oppure wget.'; E_SHA='Serve sha256sum oppure shasum.'
      E_DOWNLOAD='Download non riuscito:'; E_CHECK='Il file scaricato non corrisponde al suo SHA-256: non installo nulla.'
      E_LIBS='Mancano queste librerie, installale e riprova:'; E_WRITE='Non riesco a scrivere in'
      E_GLIBC='Questo sistema è troppo vecchio: serve almeno glibc' ;;
    *)
      T_TAGLINE='YouTube Music, SoundCloud and your files, in the terminal'
      T_SYSTEM='System'; T_DOWNLOAD='Downloading musicah'; T_CHECK='File verified (SHA-256)'
      T_LIBS='System libraries'; T_INSTALLED='Installed in'; T_UPDATED='Updated in'
      T_START='To start, type'; T_KEYS='/ search   Space pause   F1 all keys   q quit'
      T_PATH='This folder is not in your PATH. Add this line to your shell configuration:'
      E_SYSTEM='Ready-made builds are only available for Linux x86_64 for now. Your system:'
      E_REPO='musicah is not published yet: set MUSICAH_URL to say where to download it from.'
      E_CURL='curl or wget is needed.'; E_SHA='sha256sum or shasum is needed.'
      E_DOWNLOAD='Download failed:'; E_CHECK='The downloaded file does not match its SHA-256: nothing was installed.'
      E_LIBS='These libraries are missing, install them and try again:'; E_WRITE='Cannot write to'
      E_GLIBC='This system is too old: it needs at least glibc' ;;
  esac
}

ok()   { printf '  %s✓%s %s\n' "$GREEN" "$OFF" "$*"; }
fail() { printf '  %s✗%s %s\n' "$RED" "$OFF" "$*" >&2; exit 1; }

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

main() {
  PID=''; TMP=''; NEW=''; FANCY=''
  GREEN=''; RED=''; CYAN=''; BOLD=''; DIM=''; OFF=''
  say_setup
  # Colours are the terminal's own, so the logo follows its theme.
  if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
    FANCY=1
    e=$(printf '\033')
    GREEN="$e[32m"; RED="$e[31m"; CYAN="$e[36m"; BOLD="$e[1m"; DIM="$e[2m"; OFF="$e[0m"
    printf '\033[?25l'
  fi
  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM HUP

  show_logo

  system="$(uname -s) $(uname -m)"
  [ "$system" = 'Linux x86_64' ] || fail "$E_SYSTEM $system"
  command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 || fail "$E_CURL"
  command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || fail "$E_SHA"
  ok "$T_SYSTEM: $system"

  url=${MUSICAH_URL:-}
  if [ -z "$url" ]; then
    [ -n "$REPO" ] || fail "$E_REPO"
    url="https://github.com/$REPO/releases/latest/download"
  fi
  file=musicah-linux-x86_64
  TMP=$(mktemp -d) || exit 1
  download "$url/$file" "$TMP/$file" "$T_DOWNLOAD"
  download "$url/$file.sha256" "$TMP/$file.sha256" "$T_DOWNLOAD"
  ok "$T_DOWNLOAD ($(( ($(wc -c < "$TMP/$file") + 524288) / 1048576 )) MB)"

  want=$(cut -d ' ' -f 1 < "$TMP/$file.sha256")
  [ -n "$want" ] && [ "$(sha256 "$TMP/$file")" = "$want" ] || fail "$E_CHECK"
  ok "$T_CHECK"

  chmod 755 "$TMP/$file"
  if command -v ldd >/dev/null 2>&1; then
    libs=$(ldd "$TMP/$file" 2>&1)
    # "version `GLIBC_2.39' not found (required by …)": the system is too old.
    glibc=$(printf '%s\n' "$libs" | sed -n "s/.*version .GLIBC_\([0-9.]*\)' not found.*/\1/p" | sort -t . -k 2n | tail -n 1)
    [ -z "$glibc" ] || fail "$E_GLIBC $glibc"
    missing=$(printf '%s\n' "$libs" | awk '/=> not found/ { print $1 }' | sort -u | tr '\n' ' ')
    [ -z "$missing" ] || fail "$E_LIBS $missing"
    # Any other mismatch, in the words of the system.
    problem=$(printf '%s\n' "$libs" | grep 'not found' | head -n 1)
    [ -z "$problem" ] || fail "$E_LIBS $problem"
    ok "$T_LIBS"
  fi

  dir=${MUSICAH_DIR:-$HOME/.local/bin}
  done_text=$T_INSTALLED
  [ ! -e "$dir/musicah" ] || done_text=$T_UPDATED
  mkdir -p "$dir" 2>/dev/null || fail "$E_WRITE $dir"
  # Copy next to the target and rename: a running musicah is never left half written.
  NEW="$dir/.musicah.new.$$"
  cp "$TMP/$file" "$NEW" 2>/dev/null && mv -f "$NEW" "$dir/musicah" || fail "$E_WRITE $dir"
  NEW=''
  ok "$done_text $dir/musicah"

  case ":$PATH:" in
    *":$dir:"*) ;;
    *) printf '\n  %s\n    export PATH="%s:$PATH"\n' "$T_PATH" "$dir" ;;
  esac
  printf '\n  %s %smusicah%s\n  %s%s%s\n\n' "$T_START" "$BOLD" "$OFF" "$DIM" "$T_KEYS" "$OFF"
}

# On the last line, so that an interrupted download of this script runs nothing.
main "$@"
