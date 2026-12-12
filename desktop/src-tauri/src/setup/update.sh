set -eu
umask 077
export LC_ALL=C
bin=$HOME/.local/bin
owc=$bin/owc
data=$HOME/.local/share/owc
[ "$(uname -s)" = Linux ] && getconf GNU_LIBC_VERSION >/dev/null 2>&1 || exit 20
[ -f "$owc" ] && [ -x "$owc" ] && [ ! -L "$owc" ] && [ -d "$data" ] || exit 30
exec 9<"$data"
flock -n 9 || exit 31
inventory() {
  version=$("$1" --version </dev/null) || exit 30
  printf '%s\t%s\t%s\n' "$(id -un)" "$HOME" "$version"
  "$1" --data "$data" network list --json </dev/null || exit 30
}
inventory "$owc"
[ "$1" = apply ] || exit 0
read -r action && [ "$action" = stage ] || exit 30
tmpbin=$(mktemp -d "$bin/.update.XXXXXXXX") || exit 22
trap 'rm -rf "$tmpbin"' EXIT
install_release </dev/null >/dev/null || exit 25
inventory "$tmpbin/owc"
inventory "$owc"
while read -r action name; do
  case "$action" in
    stop|start)
      if "$owc" --data "$data" -n "$name" peer "$action" 9<&- </dev/null >/dev/null; then echo ok; else echo failed; fi ;;
    replace) mv -fT "$tmpbin/owc" "$owc" || exit 32 ;;
    done) exit 0 ;;
    *) exit 30 ;;
  esac
  inventory "$owc"
done
exit 30
