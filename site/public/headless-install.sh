#!/bin/sh
set -eu

REPO_RELEASES="${OWC_BASE_URL:-https://github.com/ekkuleivonen/open-web-corpus/releases}"
INSTALL_DIR="${OWC_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${OWC_VERSION:-latest}"
SYSTEM_APP_DIR="${OWC_SYSTEM_APP_DIR:-/Applications}"

fail() {
  printf 'error: %s\n' "$1" >&2
  exit 1
}

detect_os() {
  os="${OWC_OS:-$(uname -s)}"
  case "$os" in
    Darwin) printf 'Darwin' ;;
    Linux) printf 'Linux' ;;
    *) fail "unsupported operating system: $os" ;;
  esac
}

detect_target() {
  os="$(detect_os)"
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

resolve_link_target() {
  link_path="$1"
  raw_target="$(readlink "$link_path" 2>/dev/null || true)"
  case "$raw_target" in
    "") return 1 ;;
    /*) printf '%s' "$raw_target" ;;
    *) printf '%s/%s' "$(dirname "$link_path")" "$raw_target" ;;
  esac
}

is_owc_version_output() {
  nl='
'
  case "$1" in
    *"$nl"*) return 1 ;;
    "owc "[0-9]*.[0-9]*.[0-9]*)
      rest="${1#owc }"
      case "$rest" in
        "" | *[!0-9A-Za-z.+-]*) return 1 ;;
      esac
      return 0
      ;;
    *) return 1 ;;
  esac
}

is_owc_help_output() {
  case "$1" in
    *"Open Web Corpus"*) return 0 ;;
    *) return 1 ;;
  esac
}

is_owc_binary() {
  path="$1"
  [ ! -d "$path" ] && [ -f "$path" ] && [ -x "$path" ] || return 1
  ver="$("$path" --version </dev/null 2>/dev/null)" || return 1
  is_owc_version_output "$ver" || return 1
  help_out="$("$path" --help </dev/null 2>/dev/null)" || return 1
  is_owc_help_output "$help_out"
}

is_known_owc_desktop_target() {
  case "$1" in
    *"/Open Web Corpus.app/Contents/MacOS/owc" | *"/open-web-corpus/owc") return 0 ;;
  esac
  return 1
}

desktop_root_from_owc() {
  case "$1" in
    *"/Open Web Corpus.app/Contents/MacOS/owc")
      printf '%s' "${1%/Contents/MacOS/owc}"
      return 0
      ;;
    */owc)
      dir="${1%/owc}"
      case "$dir" in
        */open-web-corpus)
          printf '%s' "$dir"
          return 0
          ;;
      esac
      if [ -f "${dir}/owc-desktop" ] && is_owc_binary "$1"; then
        printf '%s' "$dir"
        return 0
      fi
      ;;
  esac
  return 1
}

is_owc_path() {
  path="$1"
  if [ -d "$path" ]; then
    return 1
  fi
  if [ -L "$path" ]; then
    target="$(resolve_link_target "$path" || true)"
    if [ -n "$target" ] && is_known_owc_desktop_target "$target"; then
      return 0
    fi
    if [ ! -e "$path" ]; then
      return 1
    fi
  fi
  is_owc_binary "$path"
}

desktop_app_running() {
  command -v pgrep >/dev/null 2>&1 && pgrep -x owc-desktop >/dev/null 2>&1
}

find_existing_desktop() {
  os="$1"
  owc_path="${INSTALL_DIR}/owc"
  if [ -L "$owc_path" ]; then
    target="$(resolve_link_target "$owc_path" || true)"
    if [ -n "$target" ]; then
      found="$(desktop_root_from_owc "$target" || true)"
      if [ -n "$found" ]; then
        printf '%s' "$found"
        return 0
      fi
    fi
  fi
  [ -z "${OWC_NO_PATH:-}" ] || return 1
  case "$os" in
    Linux)
      launcher="${INSTALL_DIR}/open-web-corpus"
      if [ -L "$launcher" ]; then
        launcher_target="$(resolve_link_target "$launcher" || true)"
        case "$launcher_target" in
          */owc-desktop)
            cand="${launcher_target%/owc-desktop}"
            if [ -f "${cand}/owc" ] && is_owc_binary "${cand}/owc"; then
              printf '%s' "$cand"
              return 0
            fi
            ;;
        esac
      fi
      default_desktop="${OWC_DESKTOP_DIR:-$HOME/.local/lib/open-web-corpus}"
      if [ -f "${default_desktop}/owc-desktop" ]; then
        printf '%s' "$default_desktop"
        return 0
      fi
      ;;
    Darwin)
      if [ -n "${OWC_APP_DIR:-}" ]; then
        if [ -f "${OWC_APP_DIR}/Open Web Corpus.app/Contents/MacOS/owc-desktop" ]; then
          printf '%s' "${OWC_APP_DIR}/Open Web Corpus.app"
          return 0
        fi
      else
        for app_path in "$HOME/Applications/Open Web Corpus.app" "${SYSTEM_APP_DIR}/Open Web Corpus.app"; do
          if [ -f "${app_path}/Contents/MacOS/owc-desktop" ]; then
            printf '%s' "$app_path"
            return 0
          fi
        done
      fi
      ;;
  esac
  return 1
}

desktop_owc_path() {
  case "$1" in
    *"/Open Web Corpus.app") printf '%s/Contents/MacOS/owc' "$1" ;;
    *) printf '%s/owc' "$1" ;;
  esac
}

remove_macos_bundle() {
  app_path="$1"
  [ -n "$app_path" ] && [ ! -L "$app_path" ] && [ -d "$app_path" ] || return 0
  case "$app_path" in
    *"/Open Web Corpus.app") ;;
    *) return 1 ;;
  esac
  if [ ! -f "${app_path}/Contents/MacOS/owc-desktop" ] && [ ! -f "${app_path}/Contents/Info.plist" ]; then
    return 1
  fi
  rm -rf "$app_path" 2>/dev/null
}

remove_linux_desktop_dir() {
  dir="$1"
  [ -n "$dir" ] && [ ! -L "$dir" ] && [ -d "$dir" ] || return 0
  case "$dir" in
    */open-web-corpus)
      rm -f "${dir}/owc-desktop" "${dir}/owc" "${dir}/LICENSE" 2>/dev/null || return 1
      ;;
    *)
      if [ -e "${dir}/owc" ] && ! is_owc_binary "${dir}/owc"; then
        return 1
      fi
      rm -f "${dir}/owc-desktop" "${dir}/owc" 2>/dev/null || return 1
      ;;
  esac
  rmdir "$dir" 2>/dev/null || true
  return 0
}

remove_previous_desktop() {
  old_desktop="$1"
  case "$old_desktop" in
    *"/Open Web Corpus.app")
      if [ -e "$old_desktop" ]; then
        if ! remove_macos_bundle "$old_desktop"; then
          printf '\nwarning: could not remove the previous Open Web Corpus desktop installation at %s. Remove it so only one version remains.\n' "$old_desktop" >&2
          return 1
        fi
      fi
      ;;
    *)
      if [ -d "$old_desktop" ]; then
        if ! remove_linux_desktop_dir "$old_desktop"; then
          printf '\nwarning: could not remove the previous Open Web Corpus desktop installation at %s. Remove it so only one version remains.\n' "$old_desktop" >&2
          return 1
        fi
      fi
      launcher="${INSTALL_DIR}/open-web-corpus"
      if [ -L "$launcher" ]; then
        launcher_target="$(resolve_link_target "$launcher" || true)"
        case "$launcher_target" in
          "${old_desktop}/owc-desktop" | *"/open-web-corpus/owc-desktop")
            rm -f "$launcher"
            ;;
        esac
      fi
      data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
      apps_dir="${data_home}/applications"
      icons_dir="${data_home}/icons/hicolor/128x128/apps"
      rm -f "${apps_dir}/open-web-corpus.desktop" "${icons_dir}/open-web-corpus.png"
      if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$apps_dir" ]; then
        update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
      fi
      ;;
  esac
  return 0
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
    *)
      rm -f "${INSTALL_DIR}/owc.tmp.$$"
      fail "could not stop the running peer, so nothing was replaced: ${said}"
      ;;
  esac
}

stop_peer_for_uninstall() {
  [ -n "${1:-}" ] && [ -f "$1" ] && [ -x "$1" ] || return 0
  said="$("$1" peer stop </dev/null 2>&1)" && stopped=0 || stopped=$?
  case "${stopped}:${said}" in
    0:*)
      printf 'Stopped the running peer.\n'
      ;;
    *"peer is not running"*) ;;
    *)
      fail "could not stop the running peer, so nothing was removed: ${said}"
      ;;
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

uninstall_headless() {
  owc_path="${INSTALL_DIR}/owc"
  if [ ! -e "$owc_path" ] && [ ! -L "$owc_path" ]; then
    printf 'owc is not installed in %s\n' "$INSTALL_DIR"
    return 0
  fi
  if ! is_owc_path "$owc_path"; then
    printf 'warning: %s is not Open Web Corpus, so it was not removed.\n' "$owc_path" >&2
    exit 1
  fi
  old_desktop=""
  if [ -L "$owc_path" ]; then
    target="$(resolve_link_target "$owc_path" || true)"
    if [ -n "$target" ]; then
      old_desktop="$(desktop_root_from_owc "$target" || true)"
    fi
  fi
  if [ -n "$old_desktop" ] && [ -e "$old_desktop" ] && desktop_app_running; then
    fail "Open Web Corpus is open. Quit it before uninstalling."
  fi
  if [ -f "$owc_path" ] && [ -x "$owc_path" ]; then
    stop_peer_for_uninstall "$owc_path"
  fi
  if [ -n "$old_desktop" ]; then
    if ! remove_previous_desktop "$old_desktop"; then
      fail "could not remove ${old_desktop}"
    fi
  fi
  rm -f "$owc_path"
  printf 'Removed %s\n' "$owc_path"
}

main() {
  case "${1:-}" in
    "") ;;
    --path-only)
      ensure_on_path 1
      return $?
      ;;
    --uninstall)
      uninstall_headless
      return 0
      ;;
    *) fail "unknown option: $1" ;;
  esac

  os="$(detect_os)"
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

  owc_path="${INSTALL_DIR}/owc"
  if [ -e "$owc_path" ] || [ -L "$owc_path" ]; then
    if ! is_owc_path "$owc_path"; then
      printf 'warning: %s already exists and is not Open Web Corpus, so it was not replaced. Set OWC_INSTALL_DIR to install owc into another folder.\n' "$owc_path" >&2
      exit 1
    fi
  fi

  prev_desktop="$(find_existing_desktop "$os" || true)"
  if [ -n "$prev_desktop" ] && [ -e "$prev_desktop" ] && desktop_app_running; then
    fail "Open Web Corpus is open. Quit it before switching to the headless owc command."
  fi

  install_browser "${tmp}/owc"

  mkdir -p "$INSTALL_DIR"
  cp "${tmp}/owc" "${INSTALL_DIR}/owc.tmp.$$"
  chmod 755 "${INSTALL_DIR}/owc.tmp.$$"
  restart=""
  if [ -f "$owc_path" ]; then
    stop_peer "$owc_path"
  elif [ -L "$owc_path" ]; then
    stop_peer "${tmp}/owc"
  elif [ -n "$prev_desktop" ]; then
    prev_owc="$(desktop_owc_path "$prev_desktop")"
    if [ -f "$prev_owc" ]; then
      stop_peer "$prev_owc"
    fi
  fi
  if ! mv -f "${INSTALL_DIR}/owc.tmp.$$" "$owc_path"; then
    rm -f "${INSTALL_DIR}/owc.tmp.$$"
    start_peer "$owc_path"
    fail "could not install owc into ${INSTALL_DIR}"
  fi

  if [ -n "$prev_desktop" ]; then
    had_desktop=0
    [ -e "$prev_desktop" ] && had_desktop=1
    if remove_previous_desktop "$prev_desktop" && [ "$had_desktop" = 1 ]; then
      printf 'Removed previous desktop installation at %s.\n' "$prev_desktop"
    fi
  fi

  printf 'Installed owc to %s/owc\n' "$INSTALL_DIR"
  printf '%s\n' "$installed_version"
  start_peer "$owc_path"

  if [ -z "${OWC_NO_PATH:-}" ]; then
    ensure_on_path 0
  fi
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
  strict="${1:-0}"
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
    if [ "$strict" = 1 ]; then
      printf 'error: could not add %s to your PATH in %s\n' "$INSTALL_DIR" "$file" >&2
      return 1
    fi
    printf '\nAdd %s to your PATH:\n  export PATH="%s:$PATH"\n' "$INSTALL_DIR" "$INSTALL_DIR"
  fi
}

ensure_on_path() {
  strict="${1:-0}"
  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) return 0 ;;
    *) add_to_path "$strict" ;;
  esac
}

main "$@"
