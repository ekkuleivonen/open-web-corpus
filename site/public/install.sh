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

  mkdir -p "$INSTALL_DIR"
  cp "${tmp}/owc" "${INSTALL_DIR}/owc.tmp.$$"
  chmod 755 "${INSTALL_DIR}/owc.tmp.$$"
  mv "${INSTALL_DIR}/owc.tmp.$$" "${INSTALL_DIR}/owc"

  printf 'Installed owc to %s/owc\n' "$INSTALL_DIR"
  printf '%s\n' "$installed_version"

  if [ -z "${OWC_NO_BROWSER:-}" ] && ! "${INSTALL_DIR}/owc" browser install; then
    printf '\nwarning: the browser for this release is not installed yet. The peer will keep trying when it starts.\n' >&2
  fi

  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      printf '\nAdd %s to your PATH:\n  export PATH="%s:$PATH"\n' "$INSTALL_DIR" "$INSTALL_DIR"
      ;;
  esac
}

main "$@"
