#!/bin/sh
set -eu

REPO_RELEASES="${OWC_BASE_URL:-https://github.com/ekkuleivonen/open-web-corpus/releases}"
VERSION="${OWC_VERSION:-latest}"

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

start_peer() {
  [ -n "$restart" ] || return 0
  printf 'Starting the peer again...\n'
  if ! "$1" peer start </dev/null; then
    fail "the peer did not start again. Start it with: \"$1\" peer start"
  fi
}

app_open_notice() {
  if command -v pgrep >/dev/null 2>&1 && pgrep -x owc-desktop >/dev/null 2>&1; then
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
  elif [ -d /Applications ] && [ -w /Applications ]; then
    app_dir="/Applications"
  else
    app_dir="$HOME/Applications"
  fi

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

  printf 'Installed Open Web Corpus to %s\n' "$dest"
  printf '%s\n' "$installed_version"
  start_peer "${dest}/Contents/MacOS/owc"
  app_open_notice
  printf 'Open it from Applications or run:\n  open "%s"\n' "$dest"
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
  for notice in LICENSE NOTICES.md; do
    if [ -f "${tmp}/${notice}" ]; then
      cp "${tmp}/${notice}" "${staged}/${notice}"
    fi
  done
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

  printf 'Installed Open Web Corpus to %s\n' "$desktop_dir"
  printf '%s\n' "$installed_version"
  start_peer "${desktop_dir}/owc"
  app_open_notice
  printf 'Open it from your application launcher or run:\n  "%s/open-web-corpus"\n' "$bin_dir"
}

main() {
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
