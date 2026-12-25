set -eu
umask 077
export LC_ALL=C
bin=$HOME/.local/bin
owc=$bin/owc
data=${2:-$HOME/.local/share/owc}
boot=$(cat /proc/sys/kernel/random/boot_id) || exit 30
[ -n "$boot" ] && [ "$(cd "$data" && pwd -P)" = "$data" ] && [ ! -L "$data/peer" ] || exit 30
[ "$(uname -s)" = Linux ] && getconf GNU_LIBC_VERSION >/dev/null 2>&1 || exit 20
[ -f "$owc" ] && [ -x "$owc" ] && [ ! -L "$owc" ] && [ -d "$data" ] || exit 30
exec 9<"$data"
flock -n 9 || exit 31
inventory() {
  version=$("$1" --version </dev/null) || exit 30
  printf '%s\t%s\t%s\t%s\t%s\n' "$(id -un)" "$HOME" "$version" "$data" "$boot"
  "$1" --data "$data" status --json </dev/null || exit 30
}
inventory "$owc"
if [ "$1" = apply ]; then
  read -r action && [ "$action" = stage ] || exit 30
  tmpbin=$(mktemp -d "$bin/.update.XXXXXXXX") || exit 22
  trap 'rm -rf "$tmpbin"' EXIT
  install_release </dev/null >/dev/null || exit 25
  inventory "$tmpbin/owc"
  inventory "$owc"
elif [ "$1" != manage ]; then
  exit 0
fi
while read -r action; do
  case "$action" in
    stop)
      if "$owc" --data "$data" peer stop 9<&- </dev/null >/dev/null; then echo ok; else echo failed; fi ;;
    start)
      exec 9<&-
      if "$owc" --data "$data" peer start </dev/null >/dev/null; then result=ok; else result=failed; fi
      exec 9<"$data"
      flock -n 9 || exit 31
      echo "$result" ;;
    browser)
      [ "$1" = apply ] || exit 30
      "$tmpbin/owc" --data "$data" browser install 9<&- </dev/null >/dev/null 2>&1 || exit 28
      echo ok ;;
    replace) [ "$1" = apply ] || exit 30; mv -fT "$tmpbin/owc" "$owc" || exit 32 ;;
    done) exit 0 ;;
    *) exit 30 ;;
  esac
  inventory "$owc"
done
exit 30
