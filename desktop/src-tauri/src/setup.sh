set -eu
umask 077
export LC_ALL=C
case "$(uname -s):$(uname -m)" in
  Linux:x86_64|Linux:aarch64|Linux:amd64|Linux:arm64) ;;
  *) exit 20 ;;
esac
getconf GNU_LIBC_VERSION >/dev/null 2>&1 || exit 20
for tool in awk df nproc flock mv; do command -v "$tool" >/dev/null || exit 21; done
bin=$HOME/.local/bin
data=$HOME/.local/share/owc
owc=$bin/owc
writable() {
  parent=$1
  while [ ! -e "$parent" ]; do
    [ ! -L "$parent" ] || exit 22
    parent=$(dirname "$parent")
  done
  [ -d "$parent" ] && [ -w "$parent" ] && [ -x "$parent" ] || exit 22
}
case "$HOME" in /*) ;; *) exit 22 ;; esac
[ -d "$HOME" ] && [ -x "$HOME" ] || exit 22
stage=$data/.first-peer
for path in "$stage" "$stage/networks" "$stage/networks/new"; do
  [ ! -L "$path" ] || exit 22
  writable "$path"
done
writable "$data"
writable "$data/networks"
free=$(df -Pk "$parent" | awk 'END {print $4}')
installed=0
if [ -e "$owc" ] || [ -L "$owc" ]; then
  [ -f "$owc" ] && [ -x "$owc" ] || exit 23
  installed=1
else
  writable "$bin"
  command -v curl >/dev/null || command -v wget >/dev/null || exit 21
  command -v sha256sum >/dev/null || command -v shasum >/dev/null || exit 21
  for tool in tar gzip mktemp ln; do command -v "$tool" >/dev/null || exit 21; done
fi
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(id -un)" "$HOME" "$(uname -m)" "$(nproc)" "$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)" "$free" "$installed"
list() { "$1" --data "$2" network list --json </dev/null || exit 23; }
proceed() { read -r answer && [ "$answer" = yes ] || exit 24; }
if [ "$#" = 0 ]; then
  if [ "$installed" = 1 ]; then list "$owc" "$data"; fi
  exit 0
fi
name=$1
id=$2
address=$3
note=$4
shift 4
dest=$data/networks/$name
proceed
if [ "$installed" = 0 ]; then
  mkdir -p "$bin"
  tmpbin=$(mktemp -d "$bin/.install.XXXXXXXX")
  trap 'rm -rf "$tmpbin"' EXIT
  install_release </dev/null >/dev/null || exit 25
  list "$tmpbin/owc" "$data"
  proceed
  ln -T "$tmpbin/owc" "$owc" || exit 26
fi
if [ ! -d "$data" ]; then mkdir -p "$data"; fi
exec 9<"$data"
flock -n 9 || exit 26
list "$owc" "$data"
proceed
[ ! -e "$dest" ] && [ ! -L "$dest" ] && [ ! -L "$stage" ] || exit 26
if [ ! -f "$stage/networks/new/trust.cbor" ]; then
  "$owc" --data "$stage" -n new peer join --no-start --network-id="$id" --address="$address" --note="$note" </dev/null >/dev/null || exit 27
fi
list "$owc" "$stage"
proceed
"$owc" --data "$stage" -n new peer offer "$@" </dev/null >/dev/null || exit 28
mkdir -p "$data/networks"
mv -Tn "$stage/networks/new" "$dest"
[ ! -e "$stage/networks/new" ] || exit 26
list "$owc" "$data"
