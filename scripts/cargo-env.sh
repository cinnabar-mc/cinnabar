#!/bin/sh
# Selects sccache and a fast linker only after checking that they work here; otherwise Cargo's
# defaults stay in place. Values already in the environment or the user's Cargo config win.
#
#   scripts/cargo-env.sh                  print the settings as NAME=value lines
#   scripts/cargo-env.sh cargo check ...  run a command with them
#
# CINNABAR_LINKER is auto (default), mold, lld or off.

warn() { echo "cargo-env: $*" >&2; }

# True when the user's Cargo config has a key matching the pattern, even with an empty value.
cargo_config_sets() {
  home=${CARGO_HOME:-${HOME:-}/.cargo}
  grep -qsE "^[^#]*($1)" "$home/config.toml" "$home/config"
}

# True when the sccache server starts or already runs; an unreachable remote cache fails here
# instead of failing every compile.
sccache_works() {
  command -v sccache >/dev/null 2>&1 || return 1
  # With SCCACHE_NO_DAEMON=1 the server would stay in the foreground and never return.
  output=$(unset SCCACHE_NO_DAEMON; sccache --start-server 2>&1) && return 0
  case $output in *"Address in use"*) return 0 ;; esac
  warn "sccache is installed but its server does not start; building without it"
  return 1
}

sccache_settings() {
  [ -z "${RUSTC_WRAPPER+set}${CARGO_BUILD_RUSTC_WRAPPER+set}" ] || return 0
  ! cargo_config_sets rustc-wrapper || return 0
  # sccache rejects every compile when either is 1. Unset, it passes incremental crates through.
  case "${CARGO_INCREMENTAL:-} ${CARGO_BUILD_INCREMENTAL:-}" in
    "1 "* | *" 1")
      command -v sccache >/dev/null 2>&1 && warn "incremental builds are forced on; building without sccache"
      return 0 ;;
  esac
  sccache_works || return 0
  echo "RUSTC_WRAPPER=sccache"
  # Compile locally if the server dies during the build.
  [ -n "${SCCACHE_IGNORE_SERVER_IO_ERROR+set}" ] || echo "SCCACHE_IGNORE_SERVER_IO_ERROR=1"
}

# True when the C compiler rustc links through can link with the named linker; an old GCC
# rejects -fuse-ld=mold even with mold installed.
links_with() (
  directory=$(mktemp -d) || exit 1
  trap 'rm -rf "$directory"' EXIT
  # Not every shell runs the EXIT trap when a signal ends it.
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  echo 'int main(void) { return 0; }' > "$directory/probe.c"
  cc "$directory/probe.c" "-fuse-ld=$1" -o "$directory/probe" >/dev/null 2>&1
)

# True when the user already chose a linker or flags, which ours would replace or conflict with.
linker_configured() {
  [ -z "${RUSTFLAGS+set}${CARGO_ENCODED_RUSTFLAGS+set}" ] || return 0
  env | grep -qE "^CARGO_(BUILD|TARGET_$1)_(LINKER|RUSTFLAGS)=" && return 0
  cargo_config_sets 'linker|rustflags'
}

linker_settings() {
  requested=${CINNABAR_LINKER:-auto}
  case $requested in
    off) return 0 ;;
    auto) [ -z "${CI:-}" ] || return 0 ;;
    mold | lld) ;;
    *) warn "unknown CINNABAR_LINKER '$requested'; using the default linker"; return 0 ;;
  esac

  case $(uname -m) in
    arm64 | aarch64) arch=AARCH64 ;;
    x86_64 | amd64) arch=X86_64 ;;
    *) return 0 ;;
  esac
  candidates=
  case $(uname -s) in
    Linux)
      target=${arch}_UNKNOWN_LINUX_GNU
      # rustc already links x86_64 GNU/Linux with its bundled LLD.
      if [ "$arch" = X86_64 ]; then candidates=mold; else candidates="mold lld"; fi ;;
    Darwin) target=${arch}_APPLE_DARWIN ;;
    MINGW* | MSYS* | CYGWIN*) target=${arch}_PC_WINDOWS_MSVC ;;
    *) return 0 ;;
  esac
  [ "$requested" = auto ] || candidates=$requested
  [ -n "$candidates" ] || return 0

  if linker_configured "$target"; then
    [ "$requested" = auto ] || warn "keeping the linker or rustflags already configured"
    return 0
  fi
  for linker in $candidates; do
    case $target in
      *_MSVC)
        if [ "$linker" = lld ] && lld-link --version >/dev/null 2>&1; then
          echo "CARGO_TARGET_${target}_LINKER=lld-link"
          return 0
        fi ;;
      *)
        if links_with "$linker"; then
          # No spaces, so make can split the settings into words.
          echo "CARGO_TARGET_${target}_RUSTFLAGS=-Clink-arg=-fuse-ld=$linker"
          return 0
        fi ;;
    esac
  done
  [ "$requested" = auto ] || warn "$requested cannot link here; using the default linker"
}

settings=$(sccache_settings; linker_settings)
if [ $# -eq 0 ]; then
  [ -z "$settings" ] || printf '%s\n' "$settings"
  exit 0
fi
for setting in $settings; do export "${setting?}"; done
exec "$@"
