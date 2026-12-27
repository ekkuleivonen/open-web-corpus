set -eu
umask 077
export LC_ALL=C
case "$(uname -s):$(uname -m)" in
  Linux:x86_64|Linux:aarch64|Linux:amd64|Linux:arm64) ;;
  *) exit 20 ;;
esac
getconf GNU_LIBC_VERSION >/dev/null 2>&1 || exit 20
for tool in awk df nproc flock mv mktemp readlink; do command -v "$tool" >/dev/null || exit 21; done
bin=$HOME/.local/bin
data=$HOME/.local/share/owc
owc=$bin/owc
dest=$data/peer
resolve_owc() {
  p=$1
  i=0
  while [ -L "$p" ]; do
    i=$((i + 1))
    [ "$i" -le 16 ] || return 1
    t=$(readlink "$p") || return 1
    case "$t" in
      /*) p=$t ;;
      *) p=$(dirname "$p")/$t ;;
    esac
  done
  d=$(cd "$(dirname "$p")" && pwd -P) || return 1
  printf '%s/%s' "$d" "$(basename "$p")"
}
writable() {
  parent=$1
  while [ ! -e "$parent" ]; do
    [ ! -L "$parent" ] || exit 22
    parent=$(dirname "$parent")
  done
  [ -d "$parent" ] && [ -w "$parent" ] && [ -x "$parent" ] || exit 22
}
case "$HOME" in /*) ;; *) exit 22 ;; esac
[ -x "$HOME" ] && [ "$(cd "$HOME" && pwd -P)" = "$HOME" ] || exit 22
for dir in "$HOME/.local" "$bin" "$HOME/.local/share" "$data"; do
  [ ! -L "$dir" ] || exit 22
done
[ ! -L "$dest" ] || exit 22
writable "$data"
free=$(df -Pk "$parent" | awk 'END {print $4}')
tmpbin=
installed=0
if [ -e "$owc" ] || [ -L "$owc" ]; then
  [ -f "$owc" ] && [ -x "$owc" ] || exit 23
  if [ -L "$owc" ]; then
    real_owc=$(resolve_owc "$owc") || exit 23
    [ -f "$real_owc" ] && [ -x "$real_owc" ] || exit 23
    case "$real_owc" in
      "$HOME"/*) ;;
      *) exit 23 ;;
    esac
  fi
  installed=1
else
  writable "$bin"
  command -v curl >/dev/null || command -v wget >/dev/null || exit 21
  command -v sha256sum >/dev/null || command -v shasum >/dev/null || exit 21
  for tool in tar gzip mktemp ln; do command -v "$tool" >/dev/null || exit 21; done
fi
boot=$(cat /proc/sys/kernel/random/boot_id) || exit 21
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(id -un)" "$HOME" "$(uname -m)" "$(nproc)" "$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)" "$free" "$installed" "$boot" "$(uname -n)"
status() { "$1" --data "$2" status --json </dev/null || exit 23; }
proceed() { read -r answer && [ "$answer" = yes ] || exit 24; }
if [ "$1" = check ]; then
  if [ "$installed" = 1 ]; then
    status "$owc" "$data"
  fi
  exit 0
fi
proceed
if [ "$installed" = 0 ]; then
  mkdir -p "$bin"
  tmpbin=$(mktemp -d "$bin/.install.XXXXXXXX")
  trap 'rm -rf "$tmpbin"' EXIT
  install_release </dev/null >/dev/null || exit 25
  status "$tmpbin/owc" "$data"
  proceed
  "$tmpbin/owc" --data "$data" browser install </dev/null >/dev/null 2>&1 || exit 28
  ln -T "$tmpbin/owc" "$owc" || exit 26
  configure_path </dev/null >&2 || exit 29
  status "$owc" "$data"
  exit 0
fi
if [ ! -d "$data" ]; then mkdir -p "$data"; fi
exec 9<"$data"
flock -n 9 || exit 26
status "$owc" "$data"
proceed
[ "$1" = join ] || exit 24
shift
exec 9<&-
echo ready
"$owc" --data "$data" join --yes --stdin "$@" >/dev/null || exit 27
status "$owc" "$data"
