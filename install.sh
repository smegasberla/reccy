#!/usr/bin/env bash
#
# reccy installer — builds from source and installs the binary.
#
#   ./install.sh                 build + install (default prefix: /usr/local/bin,
#                                falls back to ~/.local/bin if not writable)
#   ./install.sh --prefix DIR    install into DIR
#   ./install.sh --uninstall     remove the installed binary
#   ./install.sh --help          this text
#
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_NAME="reccy"
PREFIX="/usr/local/bin"

color() { printf '\033[%sm%s\033[0m\n' "$1" "$2"; }
info()  { color "1;36" "==> $*"; }
ok()    { color "1;32" " ✔ $*"; }
die()   { color "1;31" " ✖ $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix)    PREFIX="${2:?--prefix needs a directory}"; shift 2 ;;
        --uninstall) UNINSTALL=1; shift ;;
        -h|--help)   sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) die "unknown option: $1 (try --help)" ;;
    esac
done

# ------------------------------------------------------------- uninstall
if [[ "${UNINSTALL:-0}" == "1" ]]; then
    for d in "$PREFIX" "$HOME/.local/bin"; do
        if [[ -f "$d/$BIN_NAME" ]]; then
            rm -f "$d/$BIN_NAME" && ok "removed $d/$BIN_NAME"
        fi
    done
    pkill -x "$BIN_NAME" 2>/dev/null || true
    info "note: config and clips in ~/.reccy were left untouched"
    exit 0
fi

# ------------------------------------------------------------- toolchain
command -v cargo >/dev/null 2>&1 || {
    color "1;33" " ==> Rust not found. Install it with:" >&2
    echo          "     curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    die "rust toolchain required"
}

# ------------------------------------------------------------- build
info "building ${BIN_NAME} (release)…"
cd "$REPO_DIR"
cargo build --release || die "build failed"
[[ -f "target/release/${BIN_NAME}" ]] || die "binary not found after build"
ok "built target/release/${BIN_NAME}"

# ------------------------------------------------------------- install dir
install_to() {
    local dest_dir="$1"
    mkdir -p "$dest_dir" 2>/dev/null || return 1
    if [[ ! -w "$dest_dir" ]]; then
        command -v sudo >/dev/null 2>&1 || return 1
        sudo install -m755 "target/release/${BIN_NAME}" "$dest_dir/${BIN_NAME}" || return 1
    else
        install -m755 "target/release/${BIN_NAME}" "$dest_dir/${BIN_NAME}" || return 1
    fi
    return 0
}

if install_to "$PREFIX"; then
    ok "installed to ${PREFIX}/${BIN_NAME}"
else
    PREFIX="$HOME/.local/bin"
    install_to "$PREFIX" || die "could not install to ${PREFIX}"
    ok "installed to ${PREFIX}/${BIN_NAME}"
    case ":$PATH:" in
        *":$PREFIX:"*) ;;
        *) color "1;33" " ! add ${PREFIX} to your PATH:  export PATH=\"${PREFIX}:\$PATH\"" >&2 ;;
    esac
fi

if command -v "$BIN_NAME" >/dev/null 2>&1; then
    ok "$(command -v "$BIN_NAME") → $("$BIN_NAME" --version)"
else
    color "1;33" " ! binary installed but not on PATH yet"
fi

# ------------------------------------------------------------- runtime deps
warn_missing=()
command -v ffmpeg             >/dev/null 2>&1 || warn_missing+=("ffmpeg (X11 capture)")
command -v gpu-screen-recorder >/dev/null 2>&1 || true
if [[ -n "${XDG_SESSION_TYPE:-}" && "$XDG_SESSION_TYPE" == "wayland" ]] \
   && ! command -v gpu-screen-recorder >/dev/null 2>&1 \
   && ! command -v wf-recorder >/dev/null 2>&1; then
    warn_missing+=("gpu-screen-recorder or wf-recorder (Wayland capture)")
fi
if (( ${#warn_missing[@]} )); then
    color "1;33" " ! optional runtime dependency missing: ${warn_missing[*]}" >&2
fi

id -nG "$USER" | grep -qw input || color "1;33" \
" ! hotkeys need the 'input' group:  sudo usermod -aG input \$USER   (re-login)" >&2

echo
ok "done! try:  reccy --help · reccy --status · reccy --just-record"
