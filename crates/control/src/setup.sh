set -eu
umask 077
export LC_ALL=C
case "$(uname -s):$(uname -m)" in
  Linux:x86_64|Linux:aarch64|Linux:amd64|Linux:arm64) ;;
  *) exit 20 ;;
esac
getconf GNU_LIBC_VERSION >/dev/null 2>&1 || exit 20
for tool in awk df nproc flock mv mktemp; do command -v "$tool" >/dev/null || exit 21; done
bin=$HOME/.local/bin
data=$HOME/.local/share/owc
owc=$bin/owc
dest=$data/peer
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
[ ! -e "$dest" ] && [ ! -L "$dest" ] || exit 26
writable "$data"
free=$(df -Pk "$parent" | awk 'END {print $4}')
tmpbin=
installed=0
if [ -e "$owc" ] || [ -L "$owc" ]; then
  [ ! -L "$owc" ] && [ -f "$owc" ] && [ -x "$owc" ] || exit 23
  installed=1
else
  writable "$bin"
  command -v curl >/dev/null || command -v wget >/dev/null || exit 21
  command -v sha256sum >/dev/null || command -v shasum >/dev/null || exit 21
  for tool in tar gzip mktemp ln; do command -v "$tool" >/dev/null || exit 21; done
fi
boot=$(cat /proc/sys/kernel/random/boot_id) || exit 21
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(id -un)" "$HOME" "$(uname -m)" "$(nproc)" "$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)" "$free" "$installed" "$boot"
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
  [ ! -e "$dest" ] && [ ! -L "$dest" ] || exit 26
  ln -T "$tmpbin/owc" "$owc" || exit 26
  status "$owc" "$data"
  exit 0
fi
if [ ! -d "$data" ]; then mkdir -p "$data"; fi
exec 9<"$data"
flock -n 9 || exit 26
status "$owc" "$data"
proceed
[ ! -e "$dest" ] && [ ! -L "$dest" ] || exit 26
if [ "$1" = join ]; then
  shift
  exec 9<&-
  echo ready
  "$owc" --data "$data" join --yes --stdin "$@" >/dev/null || exit 27
  status "$owc" "$data"
  exit 0
fi
stage=$(mktemp -d "$data/.first-peer.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
[ "$1" = create ] || exit 24
shift
"$owc" --data "$stage" network create --yes --no-start "$@" </dev/null >/dev/null || exit 27
status "$owc" "$stage"
proceed
mv -Tn "$stage/peer" "$dest"
[ ! -e "$stage/peer" ] || exit 26
status "$owc" "$data"
