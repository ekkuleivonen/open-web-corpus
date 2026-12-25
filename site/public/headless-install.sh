#!/bin/sh
set -eu

REPO_RELEASES="${OWC_BASE_URL:-https://github.com/ekkuleivonen/open-web-corpus/releases}"
INSTALL_DIR="${OWC_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${OWC_VERSION:-latest}"

fail() {
  printf 'error: %s\n' "$1" >&2
  exit 1
}

detect_target() {
  os="${OWC_OS:-$(uname -s)}"
  arch="${OWC_ARCH:-$(uname -m)}"
  case "$os" in
    Darwin) os_part="apple-darwin" ;;
    Linux) os_part="unknown-linux-gnu" ;;
    *) fail "unsupported operating system: $os" ;;
  esac
  case "$arch" in
    arm64 | aarch64) arch_part="aarch64" ;;
    x86_64 | amd64) arch_part="x86_64" ;;
    *) fail "unsupported architecture: $arch" ;;
  esac
  printf '%s-%s' "$arch_part" "$os_part"
}

download() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$2" "$1"
  else
    fail "curl or wget is required to download owc"
  fi
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    fail "sha256sum or shasum is required to verify the download"
  fi
}

release_prefix() {
  if [ "$VERSION" = "latest" ]; then
    printf '%s/latest/download' "$REPO_RELEASES"
  else
    case "$VERSION" in
      v*) tag="$VERSION" ;;
      *) tag="v$VERSION" ;;
    esac
    printf '%s/download/%s' "$REPO_RELEASES" "$tag"
  fi
}

stop_peer() {
  restart=""
  [ -f "$1" ] || return 0
  said="$("$1" peer stop </dev/null 2>&1)" && stopped=0 || stopped=$?
  case "${stopped}:${said}" in
    0:*)
      printf 'Stopped the peer to upgrade it.\n'
      restart=1
      ;;
    126:* | 127:* | *"peer is not running"*) ;;
    *) fail "could not stop the running peer, so nothing was replaced: ${said}" ;;
  esac
}

start_peer() {
  [ -n "$restart" ] || return 0
  printf 'Starting the peer again...\n'
  if ! "$1" peer start </dev/null; then
    fail "the peer did not start again. Start it with: \"$1\" peer start"
  fi
}

install_browser() {
  if [ -z "${OWC_NO_BROWSER:-}" ] && ! "$1" browser install; then
    printf '\nwarning: the browser for this release is not installed yet. The peer will keep trying when it starts.\n' >&2
  fi
}

main() {
  target="$(detect_target)"
  archive="owc-${target}.tar.gz"
  prefix="$(release_prefix)"

  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT INT TERM

  printf 'Downloading %s...\n' "$archive"
  download "${prefix}/${archive}" "${tmp}/${archive}"
  download "${prefix}/SHA256SUMS.txt" "${tmp}/SHA256SUMS.txt"

  expected="$(awk -v name="$archive" '$2 == name || $2 == "*" name {print $1}' "${tmp}/SHA256SUMS.txt")"
  if [ -z "$expected" ]; then
    fail "checksum for $archive not found in SHA256SUMS.txt"
  fi
  actual="$(sha256_file "${tmp}/${archive}")"
  if [ "$actual" != "$expected" ]; then
    fail "checksum mismatch for $archive (expected $expected, got $actual)"
  fi

  tar -xzf "${tmp}/${archive}" -C "$tmp"
  if [ ! -f "${tmp}/owc" ]; then
    fail "archive $archive did not contain owc"
  fi

  chmod 755 "${tmp}/owc"
  if ! installed_version="$("${tmp}/owc" --version)"; then
    fail "downloaded owc binary could not run on this system"
  fi

  install_browser "${tmp}/owc"

  mkdir -p "$INSTALL_DIR"
  if [ -f "${tmp}/NOTICES.md" ]; then
    cp "${tmp}/NOTICES.md" "${INSTALL_DIR}/owc-NOTICES.md"
  fi
  cp "${tmp}/owc" "${INSTALL_DIR}/owc.tmp.$$"
  chmod 755 "${INSTALL_DIR}/owc.tmp.$$"
  stop_peer "${INSTALL_DIR}/owc"
  if ! mv "${INSTALL_DIR}/owc.tmp.$$" "${INSTALL_DIR}/owc"; then
    rm -f "${INSTALL_DIR}/owc.tmp.$$"
    start_peer "${INSTALL_DIR}/owc"
    fail "could not install owc into ${INSTALL_DIR}"
  fi

  printf 'Installed owc to %s/owc\n' "$INSTALL_DIR"
  printf '%s\n' "$installed_version"
  start_peer "${INSTALL_DIR}/owc"

  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *) add_to_path ;;
  esac
}

startup_file() {
  case "$(basename "${SHELL:-sh}")" in
    zsh) printf '%s/.zshrc' "${ZDOTDIR:-$HOME}" ;;
    bash)
      if [ "${OWC_OS:-$(uname -s)}" = "Darwin" ]; then
        printf '%s/.bash_profile' "$HOME"
      else
        printf '%s/.bashrc' "$HOME"
      fi
      ;;
    fish) printf '%s/fish/conf.d/owc.fish' "${XDG_CONFIG_HOME:-$HOME/.config}" ;;
    *) printf '%s/.profile' "$HOME" ;;
  esac
}

add_to_path() {
  file="$(startup_file)"
  case "$INSTALL_DIR" in
    *[\"\$\`\\]*) line="" ;;
    *)
      case "$file" in
        *.fish) line="fish_add_path -g \"${INSTALL_DIR}\"" ;;
        *) line="case \":\$PATH:\" in *\":${INSTALL_DIR}:\"*) ;; *) export PATH=\"${INSTALL_DIR}:\$PATH\" ;; esac" ;;
      esac
      ;;
  esac
  case "$file" in
    *.fish) reload="To use owc, open a new terminal." ;;
    *) reload="To use owc, open a new terminal or run:
  . \"$file\"" ;;
  esac
  if [ -n "$line" ] && [ -f "$file" ] && grep -qxF "$line" "$file"; then
    printf '\n%s\n' "$reload"
  elif [ -n "$line" ] && mkdir -p "$(dirname "$file")" 2>/dev/null && printf '\n# Added by the OWC installer\n%s\n' "$line" >>"$file" 2>/dev/null; then
    printf '\nAdded %s to your PATH in %s.\n%s\n' "$INSTALL_DIR" "$file" "$reload"
  else
    printf '\nAdd %s to your PATH:\n  export PATH="%s:$PATH"\n' "$INSTALL_DIR" "$INSTALL_DIR"
  fi
}

main "$@"
