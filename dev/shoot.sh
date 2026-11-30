#!/usr/bin/env bash
set -e
cd "$(dirname "$0")/.."

ROOT="$(pwd -W 2>/dev/null || pwd)"
OUT="$ROOT/dev/preview/.out"
APP="$OUT/app"

CHROME=""
for c in "/c/Program Files/Google/Chrome/Application/chrome.exe" \
         "/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe" \
         "/c/Program Files/Microsoft/Edge/Application/msedge.exe"; do
  [ -x "$c" ] && CHROME="$c" && break
done
[ -n "$CHROME" ] || { echo "no Chrome or Edge found — install one or edit dev/shoot.sh"; exit 1; }

PHOENIX_PREVIEW=1 bun run build:frontend

rm -rf "$OUT"/profile-*
mkdir -p "$APP"
cp dist/index.html dist/app.js dist/style.css "$APP/"
cp dev/preview/stub.js dev/preview/drive.js "$APP/"
[ -d "$APP/fonts" ] || cp -r dist/fonts "$APP/fonts"
sed -i 's|<script src="app.js"></script>|<script src="stub.js"></script>\n  <script src="app.js"></script>\n  <script src="drive.js"></script>|' "$APP/index.html"

SIZE="${SIZE:-825,740}"
SCREENS="${*:-main main:open yours setup settings:general settings:launch settings:files autoexec options confirm confirm:keep confirm:restore confirm:restore2 dest dest:flat dest:warn dest:bad gd gd:resume gd:run verify manage update whatsnew whatsnew:launcher sources files files:modified files:kept files:doomed files:onlyextras}"
QUERY=""; SUFFIX=""
[ -n "$UILANG" ] && QUERY="?lang=$UILANG" && SUFFIX="-$UILANG"

i=0
for s in $SCREENS; do
  i=$((i + 1))
  name=$(echo "$s" | tr ':' '-')
  "$CHROME" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --user-data-dir="$OUT/profile-$i" --window-size="$SIZE" --virtual-time-budget=15000 \
    --screenshot="$OUT/$name$SUFFIX.png" "file:///$APP/index.html$QUERY#$s" 2>&1 | tail -1
done
