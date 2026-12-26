#!/usr/bin/env bash
# The OpenSSH server the connection layer is tested against, as upstream's tests/openssh runs
# it (hack/e2e/containers/openssh is its container, unchanged). The tests are ignored unless
# asked for:
#
#   eval "$(hack/e2e/openssh.sh up)"
#   hack/cargo-gate.sh test -p muxus-ssh --lib connection::tests::openssh -- --ignored
#   hack/e2e/openssh.sh down
#
#   hack/e2e/openssh.sh up [name]     build the image, start the container, print the
#                                     environment the tests read
#   hack/e2e/openssh.sh down [name]   remove the container and the keys copied out of it
#
# The container is named muxusrs-openssh-test unless a name is given, and its sshd is published
# on a free port of 127.0.0.1. The keys and certificates it makes at start are copied to
# ${MUXUS_OPENSSH_DIR:-${TMPDIR:-/tmp}/<name>}/fixtures: nothing of the person running the
# tests is used or changed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
image=muxusrs-openssh-test
name="${2:-muxusrs-openssh-test}"
dir="${MUXUS_OPENSSH_DIR:-${TMPDIR:-/tmp}/$name}"
# Builds write to DOCKER_CONFIG; give them a writable one when the default is not.
if [[ -z "${DOCKER_CONFIG:-}" ]] && ! { mkdir -p "$HOME/.docker/buildx" 2>/dev/null && [[ -w "$HOME/.docker/buildx" ]]; }; then
  export DOCKER_CONFIG="${TMPDIR:-/tmp}/muxusrs-e2e-docker"
  mkdir -p "$DOCKER_CONFIG"
fi

down() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$dir/fixtures"
  rmdir "$dir" 2>/dev/null || true
}

up() {
  down
  docker build -q -t "$image" "$here/containers/openssh" >/dev/null
  docker run -d --rm --name "$name" -p 127.0.0.1::22 "$image" >/dev/null
  local port deadline=$((SECONDS + 60))
  port="$(docker port "$name" 22 | head -n 1)"
  port="${port##*:}"
  # The entrypoint makes the keys first; sshd answers once they are there.
  until docker exec "$name" test -f /fixtures/ready 2>/dev/null \
    && (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; do
    ((SECONDS < deadline)) || { echo "the OpenSSH container did not come up" >&2; down; exit 1; }
    sleep 0.25
  done
  mkdir -p "$dir"
  docker cp "$name:/fixtures" "$dir" >/dev/null
  # ssh-add refuses private keys others could read.
  chmod 600 "$dir"/fixtures/*
  echo "export MUXUS_OPENSSH_CONTAINER=$name"
  echo "export MUXUS_OPENSSH_PORT=$port"
  echo "export MUXUS_OPENSSH_FIXTURES=$dir/fixtures"
}

case "${1:-}" in
  up) up ;;
  down) down ;;
  *) sed -n '2,17p' "$0"; exit 2 ;;
esac
