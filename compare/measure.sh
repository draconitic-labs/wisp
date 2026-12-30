#!/bin/bash
# measure.sh APP: builds one of the to-do apps from nothing and measures it.
set -eu
app=$1; cd "$(dirname "$0")/$app"; out=../out; mkdir -p $out
if [ "$app" = electron ]; then
  npm install --no-audit --no-fund --ignore-scripts >/dev/null
  node node_modules/electron/install.js
  crates=$(ls node_modules | grep -vc '^\.'); seconds=- ; cpu=-
  size=$(du -sb node_modules/electron/dist | cut -f1); libs=-
  run=(node_modules/electron/dist/electron --no-sandbox .)
else
  cargo fetch -q
  cargo tree -e normal,build --prefix none --target x86_64-unknown-linux-gnu | sed 's/ (.*//' | sort -u | grep -v "^todo-$app " > $out/$app.crates
  crates=$(wc -l < $out/$app.crates)
  TIMEFORMAT='%R %U'; { time cargo build --release --offline 2>$out/$app.build; } 2> $out/$app.time || { tail -40 $out/$app.build; exit 1; }
  read -r seconds cpu < $out/$app.time
  size=$(stat -c %s target/release/todo-$app); libs=$(ldd target/release/todo-$app | grep -c '=>')
  run=(target/release/todo-$app)
fi
"${run[@]}" >$out/$app.log 2>&1 & pid=$!
sleep 15
import -window root $out/$app.png
[ "$(magick $out/$app.png -unique-colors -format %w info: 2>/dev/null || convert $out/$app.png -unique-colors -format %w info:)" -gt 8 ] || { echo "$app showed no window"; cat $out/$app.log; exit 1; }
tree() { echo "$1"; for c in $(pgrep -P "$1"); do tree "$c"; done; }
kb=0; n=0; for p in $(tree $pid); do v=$(awk '/^Pss:/{print $2}' /proc/$p/smaps_rollup 2>/dev/null || echo 0); kb=$((kb+${v:-0})); n=$((n+1)); done
kill $pid 2>/dev/null || true
echo "$app crates=$crates seconds=$seconds cpu=$cpu bytes=$size shared_libraries=$libs processes=$n pss_kib=$kb" | tee $out/$app.txt
