#!/usr/bin/env bash
# Saves, reads, replaces and deletes passwords in a real Secret Service (GNOME Keyring), with the
# keychain code of this tree and with that of an older release, each reading what the other one
# saved: an upgrade must find the saved passwords, and two versions can be on one machine.
#
# Usage: keychain-test.sh <old keychain_entry> <new keychain_entry>
#   (crates/core/examples/keychain_entry.rs, built with the code of each)
#
# Then the keyring's daemon and the bus are restarted under one run of this tree's code: it has to
# connect again by itself.
#
# It runs on a session bus and in a home folder of its own, so it never meets a real keyring.
set -euo pipefail

if [ -z "${KEYCHAIN_TEST_HOME:-}" ]; then
  KEYCHAIN_TEST_HOME=$(mktemp -d)
  export KEYCHAIN_TEST_HOME
  trap 'rm -rf "$KEYCHAIN_TEST_HOME"' EXIT
  mkdir -m 700 "$KEYCHAIN_TEST_HOME/run"
  env -u DBUS_SESSION_BUS_ADDRESS -u GNOME_KEYRING_CONTROL -u XDG_DATA_HOME -u XDG_CONFIG_HOME -u XDG_CACHE_HOME \
    HOME="$KEYCHAIN_TEST_HOME" XDG_RUNTIME_DIR="$KEYCHAIN_TEST_HOME/run" \
    timeout 120 dbus-run-session -- bash "$0" "$@"
  exit
fi

old=$1 new=$2
# Starts the daemon. The first time it makes the login keyring, the default one, with this password;
# it is unlocked with it. Neither the daemon nor the bus gets the pipes of a run (3 and 4, below): it
# would hold them open, and the run would never see the end of its input.
daemon() {
  printf 'keychain-test' | gnome-keyring-daemon --daemonize --unlock --components=secrets >/dev/null 3>&- 4<&-
}
daemon

failed=0
# check <what> <expected answer> <command...>
check() {
  local what=$1 want=$2 got
  shift 2
  got=$("$@" 2>&1) || got="failed ($?): $got"
  if [ "$got" = "$want" ]; then
    echo "ok    $what"
  else
    echo "FAIL  $what: expected '$want', got '$got'"
    failed=1
  fi
}

# Not ASCII, and with what a shell or a URL would change.
p1='s3cret 🐘 "a b" %41$' p2='another one'

check "this version: nothing saved yet" "(none)" "$new" get one
check "this version saves" "saved" "$new" set one "$p1"
check "this version reads it" "$p1" "$new" get one
check "this version replaces it" "saved" "$new" set one "$p2"
check "this version reads the new one" "$p2" "$new" get one
check "another account has nothing" "(none)" "$new" get two
check "this version deletes it" "deleted" "$new" delete one
check "it is gone" "(none)" "$new" get one
check "deleting it again" "(none)" "$new" delete one

check "the older version saves" "saved" "$old" set upgraded "$p1"
check "this version reads what the older one saved" "$p1" "$new" get upgraded
check "this version replaces it" "saved" "$new" set upgraded "$p2"
check "this version reads the new one" "$p2" "$new" get upgraded
check "the older version reads what this one replaced" "$p2" "$old" get upgraded
check "this version deletes it" "deleted" "$new" delete upgraded
check "it is gone for the older version" "(none)" "$old" get upgraded

check "this version saves" "saved" "$new" set beside "$p1"
check "the older version reads it" "$p1" "$old" get beside
check "the older version replaces it" "saved" "$old" set beside "$p2"
check "this version reads the new one" "$p2" "$new" get beside
check "the older version deletes it" "deleted" "$old" delete beside
check "it is gone for this version" "(none)" "$new" get beside

# A bus of its own, at an address that stays the same when it is started again.
address="unix:path=$KEYCHAIN_TEST_HOME/run/bus-test"
bus() {
  rm -f "$KEYCHAIN_TEST_HOME/run/bus-test"
  bus_pid=$(dbus-daemon --session --fork --print-pid --address="$address" 3>&- 4<&-)
}
stop() {
  kill "$1" 2>/dev/null || true
  while kill -0 "$1" 2>/dev/null; do sleep 0.05; done
}
# The bus, and the daemon that was on it (a new one does not start beside it).
stop_bus() {
  local daemon
  daemon=$(keyring_pid)
  stop "$bus_pid"
  stop "$daemon"
}
keyring_pid() {
  dbus-send --session --print-reply=literal --dest=org.freedesktop.DBus / \
    org.freedesktop.DBus.GetConnectionUnixProcessID string:org.freedesktop.secrets | awk '{print $2}'
}

stop "$(keyring_pid)"
bus
export DBUS_SESSION_BUS_ADDRESS=$address
daemon

mkfifo "$KEYCHAIN_TEST_HOME/ask" "$KEYCHAIN_TEST_HOME/answer"
# start <keychain_entry>: one run that takes a line for each call, until `finish`.
start() {
  "$1" - <"$KEYCHAIN_TEST_HOME/ask" >"$KEYCHAIN_TEST_HOME/answer" &
  exec 3>"$KEYCHAIN_TEST_HOME/ask" 4<"$KEYCHAIN_TEST_HOME/answer"
}
finish() {
  exec 3>&- 4<&-
  wait
}
# ask <command>: one line for the run, and its answer.
ask() {
  local answer
  echo "$1" >&3
  read -r -t 20 answer <&4 || answer="no answer"
  echo "$answer"
}
# fails <what> <command>: the run says that the keychain failed.
fails() {
  local got
  got=$(ask "$2")
  case $got in
    failed*Failure*) echo "ok    $1" ;;
    *) echo "FAIL  $1: got '$got'" && failed=1 ;;
  esac
}

# The older version does not connect again. That it fails here shows that the connection is really
# lost each time, and that what works below is this version's doing.
start "$old"
check "one run of the older version saves" "saved" ask "set control first"
stop "$(keyring_pid)"
daemon
fails "it fails after the daemon was restarted" "get control"
finish
start "$old"
check "a new run of it reads" "first" ask "get control"
stop_bus
bus
daemon
fails "it fails after the bus was restarted" "get control"
finish

start "$new"
check "one run saves" "saved" ask "set run first"
stop "$(keyring_pid)"
daemon
check "it reads after the daemon was restarted" "first" ask "get run"
stop "$(keyring_pid)"
daemon
check "it saves after the daemon was restarted" "saved" ask "set run second"

stop_bus
fails "without a bus it says that the keychain failed" "get run"
bus
daemon
check "it reads once the bus is back" "second" ask "get run"
stop_bus
bus
daemon
check "it deletes after the bus was restarted" "deleted" ask "delete run"
check "it is gone" "(none)" ask "get run"
finish

exit "$failed"
