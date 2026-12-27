#!/bin/sh
# A `rex` that answers like the real one, for a backend reading this computer (FAKE_REX_CLI of
# tests/unit/server/rex-hosts.test.ts). The server it speaks of is the test's fake one: its
# socket is named in $HOME/rex-socket, and it runs while $HOME/rex-running exists.
case "$*" in
  *"server status"*)
    if [ -f "$HOME/rex-running" ]; then
      printf '{"endpoint":"unix://%s","rex_version":"1.0.2-test","session_count":0}\n' "$(cat "$HOME/rex-socket")"
    else
      echo "Error: rex server is not running" >&2
      exit 1
    fi
    ;;
  *"server start"*)
    : > "$HOME/rex-running"
    echo "Rex server running"
    ;;
  *) exit 2 ;;
esac
