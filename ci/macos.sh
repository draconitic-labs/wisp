#!/bin/bash
# Run the probe (ci/probe) against wisp's macOS backend and check, from its
# log, that real input reached the app as the events it should be. Then run
# the form app and inspect it from another process through the
# accessibility API, as a screen reader would (ci/probe/src/bin/ax.rs), and
# check wisp::desktop's panels, notifications and opening of files and links
# (ci/probe/src/bin/desk.rs).
# Output: probe.log, form.log, ax.log, desk.log and screenshots in shots/.
set -u
mkdir -p shots
export WISP_PROBE_SHOTS="$PWD/shots"
cargo build --manifest-path ci/probe/Cargo.toml || exit 1
bin="${CARGO_TARGET_DIR:-ci/probe/target}/debug"
"$bin/probe" > probe.log 2>&1 &
pid=$!
# macOS has no timeout(1): give the probe 90 seconds.
for _ in $(seq 1 90); do
    sleep 1
    kill -0 "$pid" 2>/dev/null || break
done
if kill -0 "$pid" 2>/dev/null; then
    echo "the probe did not finish in 90 s"
    kill "$pid"
fi
cat probe.log
fail=0
# check NAME TEXT [LOG]: the log (probe.log) has a line with TEXT.
check() {
    if grep -qF -- "$2" "${3:-probe.log}"; then echo "ok   $1"; else echo "FAIL $1 (no line with: $2)"; fail=1; fi
}
check "window configured" "event Configure"
check "window focused" ", true)"
check "pointer down" "kind: Down(Left)"
check "pointer up" "kind: Up(Left)"
check "wheel" "kind: Wheel"
check "key a with its text" "key: Char('a'), text: Some(\"a\")"
check "key b through the input method" "key: Char('b'), text: Some(\"b\")"
check "dead key composes" "Preedit { text: \"´\""
check "dead key commits" "Commit(\"é\")"
check "arrow after a dead key moves" "key: Left, text: None"
check "arrow after a dead key commits it" "Commit(\"´\")"
check "clipboard to pbpaste" "pbpaste gives Ok(\"wisp-out\")"
check "clipboard from pbcopy" "clipboard holds Some(\"from-pbcopy\")"
check "drag over the window" "event DragOver("
check "text dropped" "Text(\"dragged text\")"
check "file dropped" "wisp-probe-drop.txt\"])"
check "drop taken" "drag ended: taken=true"
check "refused drag left" "event DragLeave("
check "refused drop not taken" "drag ended: taken=false"
check "dropped after leaving the window" "Text(\"round trip\")"
if grep -qF "Text(\"refused text\")" probe.log; then echo "FAIL refused text was dropped"; fail=1; else echo "ok   refused text not dropped"; fi
check "waker" "woke with no event"
check "maximized" "maximized: true"
check "command-q asks to close" "close requested"

# Accessibility, from another process.
"$bin/form" > form.log 2>&1 &
form=$!
sleep 3
"$bin/ax" "$form" > ax.log 2>&1
ax=$?
kill "$form" 2>/dev/null
cat ax.log
grep -E "^(ok|FAIL)" ax.log >/dev/null || { echo "FAIL the accessibility client checked nothing"; fail=1; }
[ "$ax" = 0 ] || fail=1
cat form.log
check "button press reached the app" "msg Inc" form.log
check "check box press reached the app" "msg Check(true)" form.log
check "slider value reached the app" "msg Volume(7.0)" form.log
check "slider step reached the app" "msg Volume(8.0)" form.log
check "typing into the focused field" "msg Name(\"hello\")" form.log
check "typing into the password field" "msg Secret of 2 characters" form.log

# Desktop integration.
"$bin/desk" > desk.log 2>&1 &
desk=$!
for _ in $(seq 1 150); do
    sleep 1
    kill -0 "$desk" 2>/dev/null || break
done
if kill -0 "$desk" 2>/dev/null; then
    echo "desk did not finish in 150 s"
    kill "$desk"
fi
cat desk.log
# TEMPORARY: what the notification system made of AppleScript's requests.
log show --last 5m --style compact --predicate 'process == "usernoted" OR process == "NotificationCenter" OR process == "osascript"' 2>&1 | grep -i -E "script|notif|author|denied|deliver" | tail -80 > notify.log
check "notification shown" "notify: Ok(1)" desk.log
check "notification without a body" "notify, summary only: Ok(7)" desk.log
check "save panel answered" "wisp-desk/saved.txt\"))" desk.log
check "save panel cancelled" "save cancelled: Ok(None)" desk.log
check "open panel answered" "wisp-desk/pick.txt\"])" desk.log
check "open panel cancelled" "open cancelled: Ok([])" desk.log
check "modal panel on the main thread" "modal open: Ok([])" desk.log
check "a missing file is not found" "open missing file: Err(NotFound)" desk.log
check "an unknown scheme has no application" "open unknown scheme: Err(" desk.log
check "a file opens" "open file: Ok(())" desk.log
exit $fail
