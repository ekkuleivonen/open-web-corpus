#!/bin/sh
set -eu

REPO_RELEASES="${OWC_BASE_URL:-https://github.com/ekkuleivonen/open-web-corpus/releases}"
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
  os="$1"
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
    fail "curl or wget is required to download Open Web Corpus"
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
  if [ -n "${2:-}" ] && [ "$1" = "$2" ]; then
    return 0
  fi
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
  expected_target="${2:-}"
  if [ -d "$path" ]; then
    return 1
  fi
  if [ -L "$path" ]; then
    target="$(resolve_link_target "$path" || true)"
    if [ -n "$target" ] && is_known_owc_desktop_target "$target" "$expected_target"; then
      return 0
    fi
    if [ ! -e "$path" ]; then
      return 1
    fi
  fi
  is_owc_binary "$path"
}

same_path() {
  [ "$1" = "$2" ] && return 0
  [ -d "$1" ] && [ -d "$2" ] || return 1
  [ "$(cd "$1" && pwd -P)" = "$(cd "$2" && pwd -P)" ]
}

desktop_app_running() {
  command -v pgrep >/dev/null 2>&1 && pgrep -x owc-desktop >/dev/null 2>&1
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

remove_previous_desktop_dir() {
  prev_dir="$1"
  case "$prev_dir" in
    *"/Open Web Corpus.app") remove_macos_bundle "$prev_dir" ;;
    *) remove_linux_desktop_dir "$prev_dir" ;;
  esac
}

link_owc() {
  bin_dir="$1"
  bundled_owc="$2"
  current_desktop="$3"
  owc_link="${bin_dir}/owc"
  owc_linked=0
  prev_desktop=""

  if [ -e "$owc_link" ] || [ -L "$owc_link" ]; then
    if ! is_owc_path "$owc_link" "$bundled_owc"; then
      printf '\nwarning: %s already exists and is not Open Web Corpus, so it was not replaced. You can run OWC’s owc directly at %s.\n' "$owc_link" "$bundled_owc" >&2
      return 0
    fi
    if [ -L "$owc_link" ]; then
      prev_target="$(resolve_link_target "$owc_link" || true)"
      if [ -n "$prev_target" ]; then
        prev_desktop="$(desktop_root_from_owc "$prev_target" || true)"
      fi
    fi
  fi

  mkdir -p "$bin_dir"
  tmp_link="${owc_link}.tmp.$$"
  rm -f "$tmp_link"
  ln -s "$bundled_owc" "$tmp_link"
  if ! mv -f "$tmp_link" "$owc_link"; then
    rm -f "$tmp_link"
    fail "could not link ${owc_link} to ${bundled_owc}"
  fi
  owc_linked=1

  if [ -n "$prev_desktop" ] && [ -e "$prev_desktop" ] && ! same_path "$prev_desktop" "$current_desktop"; then
    if ! remove_previous_desktop_dir "$prev_desktop"; then
      printf '\nwarning: could not remove the previous Open Web Corpus installation at %s. Remove it so only one version remains.\n' "$prev_desktop" >&2
    fi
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
  install_dir="$1"
  file="$(startup_file)"
  case "$install_dir" in
    *[\"\$\`\\]*) line="" ;;
    *)
      case "$file" in
        *.fish) line="fish_add_path -g \"${install_dir}\"" ;;
        *) line="case \":\$PATH:\" in *\":${install_dir}:\"*) ;; *) export PATH=\"${install_dir}:\$PATH\" ;; esac" ;;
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
    printf '\nAdded %s to your PATH in %s.\n%s\n' "$install_dir" "$file" "$reload"
  else
    printf '\nAdd %s to your PATH:\n  export PATH="%s:$PATH"\n' "$install_dir" "$install_dir"
  fi
}

ensure_on_path() {
  [ -z "${OWC_NO_PATH:-}" ] || return 0
  case ":${PATH}:" in
    *":$1:"*) ;;
    *) add_to_path "$1" ;;
  esac
}

install_browser() {
  owc_bin="$1"
  if [ -z "${OWC_NO_BROWSER:-}" ] && ! "$owc_bin" browser install; then
    printf '\nwarning: the browser for this release is not installed yet. The peer will keep trying when it starts.\n' >&2
  fi
}

stop_peer() {
  restart=""
  said="$("$1" peer stop </dev/null 2>&1)" && stopped=0 || stopped=$?
  case "${stopped}:${said}" in
    0:*)
      printf 'Stopped the peer to upgrade it.\n'
      restart=1
      ;;
    *"peer is not running"*) ;;
    *)
      rm -rf "$staged"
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

app_open_notice() {
  if desktop_app_running; then
    printf 'Open Web Corpus is open. Quit it and open it again to use the new version.\n'
  fi
}

install_macos() {
  tmp="$1"
  archive="$2"
  src_app="${tmp}/Open Web Corpus.app"
  src_owc="${src_app}/Contents/MacOS/owc"
  if [ ! -d "$src_app" ] || [ ! -f "$src_owc" ]; then
    fail "archive $archive did not contain Open Web Corpus.app"
  fi

  chmod 755 "$src_owc"
  if ! installed_version="$("$src_owc" --version)"; then
    fail "downloaded owc binary could not run on this system"
  fi

  if [ -n "${OWC_APP_DIR:-}" ]; then
    app_dir="$OWC_APP_DIR"
  elif [ -d "$SYSTEM_APP_DIR" ] && [ -w "$SYSTEM_APP_DIR" ]; then
    app_dir="$SYSTEM_APP_DIR"
  else
    app_dir="$HOME/Applications"
  fi
  bin_dir="${OWC_INSTALL_DIR:-$HOME/.local/bin}"

  install_browser "$src_owc"

  mkdir -p "$app_dir"
  dest="${app_dir}/Open Web Corpus.app"
  staged="${app_dir}/.Open Web Corpus.app.tmp.$$"
  backup="${app_dir}/.Open Web Corpus.app.old.$$"
  rm -rf "$staged" "$backup"
  cp -pR "$src_app" "$staged"
  stop_peer "${staged}/Contents/MacOS/owc"
  if [ -e "$dest" ]; then
    mv "$dest" "$backup"
  fi
  if mv "$staged" "$dest"; then
    rm -rf "$backup"
  else
    rm -rf "$staged"
    if [ -e "$backup" ]; then
      mv "$backup" "$dest"
    fi
    start_peer "${dest}/Contents/MacOS/owc"
    fail "could not install Open Web Corpus.app into ${app_dir}"
  fi

  link_owc "$bin_dir" "${dest}/Contents/MacOS/owc" "$dest"

  printf 'Installed Open Web Corpus to %s\n' "$dest"
  printf '%s\n' "$installed_version"
  start_peer "${dest}/Contents/MacOS/owc"
  app_open_notice
  printf 'Open it from Applications or run:\n  open "%s"\n' "$dest"
  if [ "$owc_linked" = 1 ]; then
    ensure_on_path "$bin_dir"
  fi
}

install_linux() {
  tmp="$1"
  archive="$2"
  if [ ! -f "${tmp}/owc-desktop" ] || [ ! -f "${tmp}/owc" ]; then
    fail "archive $archive did not contain owc-desktop and owc"
  fi

  chmod 755 "${tmp}/owc-desktop" "${tmp}/owc"
  if ! installed_version="$("${tmp}/owc" --version)"; then
    fail "downloaded owc binary could not run on this system"
  fi

  if command -v ldd >/dev/null 2>&1; then
    missing_libs="$(ldd "${tmp}/owc-desktop" 2>/dev/null | awk '/=> not found/ {print $1}' || true)"
    if [ -n "$missing_libs" ]; then
      missing_list="$(printf '%s' "$missing_libs" | tr '\n' ' ' | sed 's/ $//')"
      fail "missing required system libraries for Open Web Corpus: ${missing_list}. On Ubuntu or Debian, install libwebkit2gtk-4.1-0."
    fi
  fi

  install_browser "${tmp}/owc"

  desktop_dir="${OWC_DESKTOP_DIR:-$HOME/.local/lib/open-web-corpus}"
  bin_dir="${OWC_INSTALL_DIR:-$HOME/.local/bin}"
  data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
  apps_dir="${data_home}/applications"
  icons_dir="${data_home}/icons/hicolor/128x128/apps"

  desktop_parent="$(dirname "$desktop_dir")"
  desktop_name="$(basename "$desktop_dir")"
  mkdir -p "$desktop_parent"
  staged="${desktop_parent}/.${desktop_name}.tmp.$$"
  backup="${desktop_parent}/.${desktop_name}.old.$$"
  rm -rf "$staged" "$backup"
  mkdir -p "$staged"
  cp "${tmp}/owc-desktop" "${staged}/owc-desktop"
  cp "${tmp}/owc" "${staged}/owc"
  chmod 755 "${staged}/owc-desktop" "${staged}/owc"
  if [ -f "${tmp}/LICENSE" ]; then
    cp "${tmp}/LICENSE" "${staged}/LICENSE"
  fi
  stop_peer "${staged}/owc"
  if [ -e "$desktop_dir" ]; then
    mv "$desktop_dir" "$backup"
  fi
  if mv "$staged" "$desktop_dir"; then
    rm -rf "$backup"
  else
    rm -rf "$staged"
    if [ -e "$backup" ]; then
      mv "$backup" "$desktop_dir"
    fi
    start_peer "${desktop_dir}/owc"
    fail "could not install Open Web Corpus into ${desktop_dir}"
  fi

  mkdir -p "$bin_dir" "$apps_dir" "$icons_dir"
  ln -sf "${desktop_dir}/owc-desktop" "${bin_dir}/open-web-corpus"
  if [ -f "${tmp}/open-web-corpus.png" ]; then
    cp "${tmp}/open-web-corpus.png" "${icons_dir}/open-web-corpus.png"
  fi
  cat >"${apps_dir}/open-web-corpus.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Open Web Corpus
Comment=Collect public web pages, compare versions over time and query them with SQL
Exec="${desktop_dir}/owc-desktop"
Icon=open-web-corpus
Terminal=false
Categories=Network;Development;
StartupWMClass=owc-desktop
EOF
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
  fi

  link_owc "$bin_dir" "${desktop_dir}/owc" "$desktop_dir"

  printf 'Installed Open Web Corpus to %s\n' "$desktop_dir"
  printf '%s\n' "$installed_version"
  start_peer "${desktop_dir}/owc"
  app_open_notice
  printf 'Open it from your application launcher or run:\n  "%s/open-web-corpus"\n' "$bin_dir"
  if [ "$owc_linked" = 1 ]; then
    ensure_on_path "$bin_dir"
  fi
}

remove_app_bundle() {
  app_path="$1"
  [ -n "$app_path" ] && [ -e "$app_path" ] || return 0
  if ! remove_macos_bundle "$app_path"; then
    fail "could not remove ${app_path}"
  fi
  removed=1
}

uninstall_macos() {
  bin_dir="${OWC_INSTALL_DIR:-$HOME/.local/bin}"
  owc_link="${bin_dir}/owc"
  removed=0
  linked_app=""
  expected_owc=""
  remove_owc_link=0
  stop_owc=""
  has_bundle=0

  if [ -n "${OWC_APP_DIR:-}" ]; then
    expected_owc="${OWC_APP_DIR}/Open Web Corpus.app/Contents/MacOS/owc"
  fi

  if [ -L "$owc_link" ]; then
    target="$(resolve_link_target "$owc_link" || true)"
    if [ -n "$target" ]; then
      linked_app="$(desktop_root_from_owc "$target" || true)"
      if is_known_owc_desktop_target "$target" "$expected_owc" || [ -n "$linked_app" ]; then
        remove_owc_link=1
      fi
    fi
  fi

  if [ -n "${OWC_APP_DIR:-}" ]; then
    if [ -d "${OWC_APP_DIR}/Open Web Corpus.app" ]; then
      has_bundle=1
      [ -f "$expected_owc" ] && stop_owc="$expected_owc"
    fi
  else
    for app_path in "$HOME/Applications/Open Web Corpus.app" "${SYSTEM_APP_DIR}/Open Web Corpus.app"; do
      if [ -d "$app_path" ]; then
        has_bundle=1
        if [ -z "$stop_owc" ] && [ -f "${app_path}/Contents/MacOS/owc" ]; then
          stop_owc="${app_path}/Contents/MacOS/owc"
        fi
      fi
    done
  fi
  if [ -n "$linked_app" ] && [ -d "$linked_app" ]; then
    has_bundle=1
    if [ -z "$stop_owc" ] && [ -f "${linked_app}/Contents/MacOS/owc" ]; then
      stop_owc="${linked_app}/Contents/MacOS/owc"
    fi
  fi

  if [ "$has_bundle" = 1 ] && desktop_app_running; then
    fail "Open Web Corpus is open. Quit it before uninstalling."
  fi

  if [ -n "$stop_owc" ]; then
    stop_peer_for_uninstall "$stop_owc"
  fi

  if [ -n "${OWC_APP_DIR:-}" ]; then
    remove_app_bundle "${OWC_APP_DIR}/Open Web Corpus.app"
  else
    remove_app_bundle "$HOME/Applications/Open Web Corpus.app"
    remove_app_bundle "${SYSTEM_APP_DIR}/Open Web Corpus.app"
  fi
  if [ -n "$linked_app" ]; then
    remove_app_bundle "$linked_app"
  fi

  if [ "$remove_owc_link" = 1 ] && [ -L "$owc_link" ]; then
    rm -f "$owc_link"
    removed=1
  fi

  if [ "$removed" = 1 ]; then
    printf 'Removed Open Web Corpus.\n'
  else
    printf 'Open Web Corpus is not installed.\n'
  fi
}

uninstall_linux() {
  desktop_dir="${OWC_DESKTOP_DIR:-$HOME/.local/lib/open-web-corpus}"
  bin_dir="${OWC_INSTALL_DIR:-$HOME/.local/bin}"
  data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
  apps_dir="${data_home}/applications"
  icons_dir="${data_home}/icons/hicolor/128x128/apps"
  owc_link="${bin_dir}/owc"
  launcher="${bin_dir}/open-web-corpus"
  removed=0
  linked_desktop=""
  remove_owc_link=0
  remove_launcher=0
  stop_owc=""
  has_desktop=0

  if [ -L "$owc_link" ]; then
    target="$(resolve_link_target "$owc_link" || true)"
    if [ -n "$target" ]; then
      linked_desktop="$(desktop_root_from_owc "$target" || true)"
      if is_known_owc_desktop_target "$target" "${desktop_dir}/owc" || [ -n "$linked_desktop" ]; then
        remove_owc_link=1
      fi
    fi
  fi
  if [ -L "$launcher" ]; then
    launcher_target="$(resolve_link_target "$launcher" || true)"
    case "$launcher_target" in
      "${desktop_dir}/owc-desktop" | *"/open-web-corpus/owc-desktop")
        remove_launcher=1
        ;;
      */owc-desktop)
        cand="${launcher_target%/owc-desktop}"
        if [ -z "$linked_desktop" ] && [ -f "${cand}/owc" ] && is_owc_binary "${cand}/owc"; then
          linked_desktop="$cand"
        fi
        if [ -n "$linked_desktop" ] && [ "$cand" = "$linked_desktop" ]; then
          remove_launcher=1
        fi
        ;;
    esac
  fi

  if [ -f "${desktop_dir}/owc-desktop" ] || [ -f "${desktop_dir}/owc" ]; then
    has_desktop=1
    [ -f "${desktop_dir}/owc" ] && stop_owc="${desktop_dir}/owc"
  fi
  if [ -n "$linked_desktop" ] && ! same_path "$linked_desktop" "$desktop_dir"; then
    if [ -f "${linked_desktop}/owc-desktop" ] || [ -f "${linked_desktop}/owc" ]; then
      has_desktop=1
      if [ -z "$stop_owc" ] && [ -f "${linked_desktop}/owc" ]; then
        stop_owc="${linked_desktop}/owc"
      fi
    fi
  fi

  if [ "$has_desktop" = 1 ] && desktop_app_running; then
    fail "Open Web Corpus is open. Quit it before uninstalling."
  fi

  if [ -n "$stop_owc" ]; then
    stop_peer_for_uninstall "$stop_owc"
  fi

  if [ -d "$desktop_dir" ] && { [ -f "${desktop_dir}/owc-desktop" ] || [ -f "${desktop_dir}/owc" ] || [ -f "${desktop_dir}/LICENSE" ]; }; then
    if ! remove_linux_desktop_dir "$desktop_dir"; then
      fail "could not remove ${desktop_dir}"
    fi
    removed=1
  fi
  if [ -n "$linked_desktop" ] && ! same_path "$linked_desktop" "$desktop_dir" && [ -d "$linked_desktop" ]; then
    if [ -f "${linked_desktop}/owc-desktop" ] || [ -f "${linked_desktop}/owc" ]; then
      if ! remove_linux_desktop_dir "$linked_desktop"; then
        fail "could not remove ${linked_desktop}"
      fi
      removed=1
    fi
  fi

  if [ "$remove_owc_link" = 1 ] && [ -L "$owc_link" ]; then
    rm -f "$owc_link"
    removed=1
  fi

  if [ "$remove_launcher" = 1 ] && [ -L "$launcher" ]; then
    rm -f "$launcher"
    removed=1
  fi

  for extra in "${apps_dir}/open-web-corpus.desktop" "${icons_dir}/open-web-corpus.png"; do
    if [ -e "$extra" ] || [ -L "$extra" ]; then
      rm -f "$extra"
      removed=1
    fi
  done
  if [ "$removed" = 1 ] && command -v update-desktop-database >/dev/null 2>&1 && [ -d "$apps_dir" ]; then
    update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
  fi

  if [ "$removed" = 1 ]; then
    printf 'Removed Open Web Corpus.\n'
  else
    printf 'Open Web Corpus is not installed.\n'
  fi
}

main() {
  case "${1:-}" in
    "") ;;
    --uninstall)
      os="$(detect_os)"
      case "$os" in
        Darwin) uninstall_macos ;;
        Linux) uninstall_linux ;;
      esac
      return 0
      ;;
    *) fail "unknown option: $1" ;;
  esac

  os="$(detect_os)"
  target="$(detect_target "$os")"
  archive="open-web-corpus-desktop-${target}.tar.gz"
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

  case "$os" in
    Darwin) install_macos "$tmp" "$archive" ;;
    Linux) install_linux "$tmp" "$archive" ;;
  esac
}

main "$@"
