#!/usr/bin/env bash
# Close the desktop window the way a user does, while a chat is open in the
# background. Nothing may stay behind: that browser is signed in.
#
#   xvfb-run -a scripts/ci-close-window.sh <teachflow-desktop>
set -euo pipefail

app="$1"
work="$(mktemp -d)"
echo '<title>Test chat</title><textarea></textarea>' > "$work/index.html"
python3 -m http.server --bind 127.0.0.1 --directory "$work" 8765 > /dev/null 2>&1 &
site=$!
openbox > /dev/null 2>&1 &
manager=$!
trap 'kill $site $manager 2> /dev/null || true' EXIT

helpers() { pgrep -fc "$work/home/.teachflow" || true; }
wait_until() {
  for _ in $(seq 1 60); do
    if eval "$2"; then return; fi
    sleep 0.5
  done
  echo "error: $1"
  pgrep -af teachflow || true
  exit 1
}

"$app" --workspace "$work/home" --chat-url http://127.0.0.1:8765/ &
pid=$!
wait_until "the window did not open" 'wmctrl -l | grep -q Teachflow'
wait_until "Chrome did not start in the background" 'pgrep -f "user-data-dir=$work/home" > /dev/null'
sleep 2
# Chrome's own windows belong on the hidden display.
if wmctrl -l | grep -qi 'chrome\|test chat'; then
  echo "error: Chrome shows a window on the user's screen"
  wmctrl -l
  exit 1
fi
echo "open: $(helpers) helper processes"
wmctrl -c Teachflow
wait "$pid"
wait_until "helpers are still running after the window was closed" '[ "$(helpers)" -eq 0 ]'
echo "closed: nothing left behind"
