#!/usr/bin/env bash
# Runs ducttape on a virtual screen in a container, away from the desktop.
set -euo pipefail

usage() {
    cat >&2 <<'HELP'
usage: sandbox.sh up <name> [checkout]     start a sandbox for a checkout (default: this one)
       sandbox.sh build <name>             build the app
       sandbox.sh start <name> [photo...]  start the app again, with public example photos by default
       sandbox.sh run <name> <command>     run a shell command, such as 'xdotool mousemove 897 80 click 1'
       sandbox.sh shot <name> <file.png>   take a picture of the screen
       sandbox.sh down <name>              remove the sandbox and its build
       sandbox.sh list                     list the sandboxes
HELP
    exit 2
}

image=ducttape-sandbox
here="$(cd "$(dirname "$0")" && pwd)"
command="${1:-}"
if [ "$command" = list ]; then
    exec docker ps -a --filter "label=$image" --format '{{.Names}}  {{.Status}}'
fi
[ $# -ge 2 ] || usage
[[ "$2" =~ ^[a-z0-9][a-z0-9-]*$ ]] || { echo "sandbox: use lower case letters, digits and - in the name" >&2; exit 2; }
sandbox="$image-$2"
shift 2

case "$command" in
    up)
        checkout="$(git -C "${1:-.}" rev-parse --show-toplevel)"
        if docker container inspect "$sandbox" >/dev/null 2>&1; then
            echo "sandbox: $sandbox exists already; choose another name" >&2
            exit 1
        fi
        docker build -q -t "$image" "$here" >/dev/null
        docker volume create --label "$image" "$sandbox" >/dev/null
        docker run --rm -v "$sandbox:/work" "$image" chmod 777 /work
        docker run -d --init --name "$sandbox" --label "$image" \
            --user "$(id -u):$(id -g)" --cap-drop ALL --security-opt no-new-privileges \
            --memory 3g --cpus 4 --shm-size 256m \
            -v "$checkout:/src:ro" -v "$sandbox:/work" -w /src "$image" >/dev/null
        echo "$sandbox shows $checkout"
        ;;
    build)
        docker exec "$sandbox" cargo build --profile fast --locked -p ducttape
        ;;
    start)
        docker exec "$sandbox" sh -c 'pkill -x ducttape; while pgrep -x ducttape >/dev/null; do sleep 0.1; done; rm -rf /tmp/scans; mkdir /tmp/scans'
        if [ $# -eq 0 ]; then
            docker exec "$sandbox" sh -c 'cp /src/docs/example-husky-*er.jpg /tmp/scans/'
        fi
        for photo in "$@"; do
            docker cp -q "$photo" "$sandbox:/tmp/scans/"
        done
        docker exec -d "$sandbox" sh -c 'exec /work/target/fast/ducttape /tmp/scans/* >/tmp/app.log 2>&1'
        docker exec "$sandbox" timeout 30 xdotool search --sync --onlyvisible --class ducttape >/dev/null || {
            docker exec "$sandbox" cat /tmp/app.log >&2
            exit 1
        }
        ;;
    run)
        [ $# -ge 1 ] || usage
        docker exec "$sandbox" bash -c "$*"
        ;;
    shot)
        [ $# -eq 1 ] || usage
        docker exec "$sandbox" import -window root png:- >"$1"
        ;;
    down)
        docker rm -f "$sandbox" >/dev/null
        docker volume rm -f "$sandbox" >/dev/null
        ;;
    *) usage ;;
esac
