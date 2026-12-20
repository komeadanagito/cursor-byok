#!/bin/sh
# Verify the locally built image without publishing a port or contacting a login service.
set -eu
cd "$(dirname "$0")/../../.."
image=${1:-queryone-remote-relay:local}
docker image inspect "$image" >/dev/null
volume=$(docker volume create)
container=
cleanup() {
    if [ -n "$container" ]; then docker rm -f "$container" >/dev/null; fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT
trap 'exit 1' INT TERM

start_relay() {
    expected=$1
    shift
    container=$(docker run --pull=never --detach --network none --read-only \
        --cap-drop ALL --security-opt no-new-privileges:true \
        --mount "type=volume,source=$volume,target=/data" "$@" "$image")
    attempts=0
    while [ "$attempts" -lt 25 ]; do
        state=$(docker inspect --format '{{if .State.Running}}{{.State.Health.Status}}{{else}}exited{{end}}' "$container")
        if [ "$state" = "$expected" ]; then return; fi
        if [ "$state" = exited ]; then break; fi
        sleep 1
        attempts=$((attempts + 1))
    done
    docker logs "$container" >&2
    echo "Expected relay container to be $expected, got $state" >&2
    exit 1
}

public=QUERYONE_RELAY_PUBLIC_URL=https://relay.example.invalid:443/
auth=QUERYONE_RELAY_AUTH_URL=https://identity.example.invalid
start_relay exited --env "$public"
test "$(docker inspect --format '{{.State.ExitCode}}' "$container")" -ne 0
docker logs "$container" 2>&1 | grep -q QUERYONE_RELAY_AUTH_URL
docker rm "$container" >/dev/null
container=

start_relay healthy --env "$public" --env "$auth"
test "$(docker exec "$container" id -u)" = 10001
docker exec "$container" sh -ec '
    test -s /data/relay.sqlite3
    test -f /data/relay.lock
    test ! -e /usr/local/bin/cursor-server
    test ! -e /app/console/index.html
    test "$(curl --noproxy "*" -sS -o /dev/null -w "%{http_code}" http://127.0.0.1:8090/health)" = 403
'
check_asset() {
    docker exec "$container" curl --noproxy '*' -fsS -H 'Host: relay.example.invalid' \
        "http://127.0.0.1:8090$1" | cmp - "$2" || {
        echo "Relay asset $1 differs from $2" >&2
        exit 1
    }
}
check_asset / crates/remote-client/cloud/index.html
check_asset /connect/cloud.js crates/remote-client/cloud/cloud.js
check_asset /connect/icon-256.png apps/desktop/src-tauri/icons/linux-256x256.png
machine=/m/00000000000000000000000000000000
check_asset "$machine/" crates/remote-client/web/index.html
check_asset "$machine/manifest.webmanifest" crates/remote-client/web/manifest.webmanifest
for size in 256 512; do
    check_asset "$machine/icon-$size.png" "apps/desktop/src-tauri/icons/linux-${size}x${size}.png"
done
for provider in cursor antigravity; do
    check_asset "$machine/$provider.svg" "apps/desktop/src/shared/assets/icons/$provider.svg"
done

database=$(docker exec "$container" stat -c %i /data/relay.sqlite3)
docker stop --time 5 "$container" >/dev/null
test "$(docker inspect --format '{{.State.ExitCode}}' "$container")" = 0
docker rm "$container" >/dev/null
container=
start_relay healthy --env QUERYONE_RELAY_PUBLIC_URL=http://127.0.0.1:8090 \
    --env QUERYONE_RELAY_LISTEN=0.0.0.0:18090 --env "$auth"
test "$(docker exec "$container" stat -c %i /data/relay.sqlite3)" = "$database"
echo "Relay container passed startup, asset, origin and volume checks."
