#!/usr/bin/env bash
# Embedded by the CLI: installs, checks and removes the optional codec-enabled CEF runtime. A runtime is only CEF (libcef.so and its
# resources); the launcher script puts it ahead of the bundled CEF on LD_LIBRARY_PATH.
set -euo pipefail

case "${XDG_DATA_HOME:-}" in
  /*) data_home="$XDG_DATA_HOME" ;;
  *) data_home="$HOME/.local/share" ;;
esac
system_prefix="${BROWSAH_CODEC_SYSTEM:-}"
if [[ -n "$system_prefix" ]]; then
  base="$system_prefix/codec-runtime"
  [[ ! -L "$base" ]] || { echo 'codecs: system runtime directory must not be a symlink' >&2; exit 1; }
else
  base="$(realpath -m "$data_home/browsah/codec-runtime")"
fi
# CEF 158.0.6 built with proprietary_codecs=true ffmpeg_branding=Chrome by monorepo-labs/dray-cef (args.gn published beside the archive).
# Its libcef still serves API 15600, which is what this browsah is built for, with the same fingerprint (docs/research/codec-options.md).
archive_name='cef_binary_158.0.6+g23f1736+chromium-158.0.8127.89_linux64_minimal.tar.bz2'
digest='9ff3e1efb020fab2c9ad2e23dc1f8b3e09b2a8ec58070d770dc0dfbc480092cd'
url='https://github.com/monorepo-labs/dray-cef/releases/download/158.0.6%2Bg23f1736%2Bchromium-158.0.8127.89/cef_binary_158.0.6%2Bg23f1736%2Bchromium-158.0.8127.89_linux64_minimal.tar.bz2'

fail() { echo "codecs: $*" >&2; exit 1; }
hash_api() {
  LD_LIBRARY_PATH="$1${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" python3 - "$1/libcef.so" <<'PY'
import ctypes, sys
lib = ctypes.CDLL(sys.argv[1])
lib.cef_api_hash.argtypes = (ctypes.c_int, ctypes.c_int)
lib.cef_api_hash.restype = ctypes.c_char_p
value = lib.cef_api_hash(15600, 0)
if not value:
    raise SystemExit('CEF API 15600 is unavailable')
print(value.decode('ascii'))
lib.cef_version_info.argtypes = (ctypes.c_int,)
lib.cef_version_info.restype = ctypes.c_int
print('.'.join(str(lib.cef_version_info(i)) for i in (0, 1, 2, 4, 5, 6, 7)))
PY
}
# The runtime's CEF must report the API fingerprint this browsah was built for (BROWSAH_CODEC_API, from the program). A different CEF
# build of the same API is fine, a different API is not.
check_api() {
  local actual
  actual="$(hash_api "$1" | head -n 1)" || fail "cannot read the CEF API fingerprint in $1"
  [[ "$actual" == "${BROWSAH_CODEC_API:?missing the API fingerprint}" ]] || fail "$(incompatible "$1" "$actual")"
}
incompatible() {
  cat <<TEXT
the codec runtime's CEF does not fit this browsah. It reports the API ${2:-none}; this browsah needs ${BROWSAH_CODEC_API}.
  ($1)
No matching codec runtime is available for this browsah, so it cannot use one. To go back to the bundled CEF (no H.264/AAC video), run:
  browsah codecs uninstall
(An older runtime that is still installed is left as it is until you uninstall it.)
TEXT
}
action="${1:-help}"
[[ $# -eq 0 ]] || shift
if [[ "$action" == install || "$action" == uninstall ]]; then
  if [[ -n "$system_prefix" ]]; then
    [[ $EUID -eq 0 ]] || fail "use sudo with the full path to the system launcher to $action system codecs"
    umask 022
  else
    [[ $EUID -ne 0 ]] || fail 'run without sudo, or use the root-owned system launcher for system codecs'
  fi
fi
case "$action" in
  install)
    [[ "$(uname -m)" == x86_64 ]] || fail 'this tested runtime currently supports x86_64 only'
    for tool in python3 sha256sum tar bzip2; do command -v "$tool" >/dev/null || fail "install $tool first"; done
    mkdir -p "$base"
    stage="$(mktemp -d "$base/.install.XXXXXXXX")"
    trap 'rm -rf "$stage"' EXIT
    if [[ "${1:-}" == --archive && $# -eq 2 ]]; then
      cp -- "$2" "$stage/$archive_name"
    elif [[ $# -eq 0 ]]; then
      command -v curl >/dev/null || fail 'install curl first'
      echo 'Downloading the codec-enabled CEF runtime (about 170 MB)...'
      curl -fL --retry 2 -o "$stage/$archive_name" "$url"
    else
      fail 'usage: browsah codecs install [--archive FILE]'
    fi
    printf '%s  %s\n' "$digest" "$stage/$archive_name" | sha256sum -c -
    mkdir "$stage/unpacked"
    tar -xjf "$stage/$archive_name" -C "$stage/unpacked"
    unpacked="$stage/unpacked/${archive_name%.tar.bz2}"
    [[ -d "$unpacked/Release" && -d "$unpacked/Resources" ]] || fail 'archive has an unexpected layout'
    mkdir "$stage/runtime"
    cp -a --no-preserve=ownership "$unpacked/Release/." "$stage/runtime/"
    cp -a --no-preserve=ownership "$unpacked/Resources/." "$stage/runtime/"
    # Browsah does not use the Chromium setuid sandbox helper.
    rm -f -- "$stage/runtime/chrome-sandbox"
    cp -a "$unpacked/LICENSE.txt" "$unpacked/CREDITS.html" "$stage/runtime/"
    # After the download: does it fit this browsah? If not, nothing is installed and uninstall instructions are given.
    check_api "$stage/runtime"
    if [[ -n "$system_prefix" ]]; then
      chmod -R a+rX,go-w,ug-s "$stage/runtime"
    fi
    # Stage a new generation before changing the active link; do not delete an old runtime
    # that may still be used by a running profile.
    generation="$(mktemp -d "$base/cef-158.0.6.XXXXXXXX")"
    rmdir "$generation"
    mv "$stage/runtime" "$generation"
    ln -s "${generation##*/}" "$stage/current"
    mv -Tf "$stage/current" "$base/current"
    echo 'Installed. New browsah launches will use the codec-enabled runtime.'
    echo 'Close an existing window of the same profile first so it uses this runtime.'
    ;;
  uninstall)
    [[ $# -eq 0 ]] || fail 'usage: browsah codecs uninstall'
    # A running browser and its CEF subprocesses may still load files from their
    # generation. Do not remove those files until all codec-enabled processes exit.
    for proc in /proc/[0-9]*; do
      exe="$(readlink "$proc/exe" 2>/dev/null || true)"
      case "$exe" in "$base"/cef-156.0.26.*/browsah) fail 'close all codec-enabled browsah windows before uninstalling' ;; esac
      if grep -qs -F "$base/cef-156.0.26." "$proc/maps" 2>/dev/null; then
        fail 'close all codec-enabled browsah windows before uninstalling'
      fi
    done
    if [[ -e "$base/current" && ! -L "$base/current" ]]; then
      fail "$base/current is not a symlink; refusing to remove it"
    fi
    rm -f -- "$base/current" "$base/launcher"
    for generation in "$base"/cef-156.0.26.*; do
      [[ -d "$generation" && ! -L "$generation" ]] || continue
      rm -rf -- "$generation"
    done
    rmdir "$base" 2>/dev/null || true
    echo 'Uninstalled. New browsah launches will use the bundled CEF runtime.'
    ;;
  status)
    runtime="$(readlink -f "$base/current")" || fail 'not installed; run: browsah codecs install'
    [[ -f "$runtime/libcef.so" ]] || fail 'not installed; run: browsah codecs install'
    check_api "$runtime"
    echo "Codec runtime installed: $runtime"
    echo "CEF $(hash_api "$runtime" | tail -n 1); it fits this browsah (API $BROWSAH_CODEC_API)."
    echo 'The launcher script puts it ahead of the bundled CEF on LD_LIBRARY_PATH.'
    ;;
  help|--help|-h)
    echo 'Usage: browsah codecs install [--archive FILE] | status | uninstall'
    echo 'Downloads a separately installed H.264/AAC runtime for personal use (Linux x86_64).'
    ;;
  *) fail 'usage: browsah codecs install [--archive FILE] | status | uninstall' ;;
esac
