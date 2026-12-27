#!/usr/bin/env bash
# Saves, reads, replaces and deletes passwords in a real Secret Service (GNOME Keyring), with the
# keychain code of this tree and with that of an older release, each reading what the other one
# saved: an upgrade must find the saved passwords, and two versions can be on one machine.
#
# Usage: keychain-test.sh <old keychain_entry> <new keychain_entry>
#   (crates/core/examples/keychain_entry.rs, built with the code of each)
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
# Makes the login keyring, the default one, with this password and unlocks it.
printf 'keychain-test' | gnome-keyring-daemon --daemonize --unlock --components=secrets >/dev/null

failed=0
# check <what> <expected answer> <command...>
check() {
  local what=$1 want=$2 got
  shift 2
  got=$(timeout 20 "$@" 2>&1) || got="failed ($?): $got"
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

exit "$failed"
