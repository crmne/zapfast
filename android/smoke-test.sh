#!/bin/bash
# Installs an APK on the running emulator and checks that ZapFast starts,
# draws, takes text and survives being sent to the background.
# Screenshots and the log go to the folder named second. A third argument of
# `android-demo` also opens a sample chat, scrolls it and types into it.
set -euo pipefail

apk=$1
out=$2
app=io.github.abhida.zapfast
mkdir -p "$out"

shot() {
    adb exec-out screencap -p > "$out/$1.png"
}

running() {
    adb shell pidof "$app" | tr -d '\r' || true
}

save_logs() {
    adb logcat -d > "$out/logcat.txt" || true
    adb logcat -d -b crash > "$out/crash.txt" || true
    adb shell dumpsys activity exit-info "$app" > "$out/exits.txt" || true
    adb shell dumpsys activity services "$app" > "$out/services.txt" || true
    # Google's emulator images let the shell become root, phones do not.
    adb root > /dev/null || true
    sleep 2
    for log in zapfast panic; do
        adb shell cat "/data/data/$app/files/state/zapfast/$log.log" > "$out/$log.log" 2>&1 || true
    done
}
trap save_logs EXIT

# The emulator is still busy starting when it says it has booted.
sleep 45
adb install -r "$apk"
adb shell pm grant "$app" android.permission.POST_NOTIFICATIONS || true
# Granted here, as its question would cover the screen.
adb shell dumpsys deviceidle whitelist "+$app" > /dev/null || true
# A slow emulator says its own launcher hangs, over whatever is tested.
adb shell settings put global hide_error_dialogs 1
adb logcat -c
adb shell am start -W -n "$app/.MainActivity"
sleep 20
adb shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS > /dev/null || true
sleep 5
shot 1-start
first=$(running)
[ -n "$first" ] || { echo "ZapFast is not running after its start"; exit 1; }

size=$(adb shell wm size | tail -1 | grep -oE '[0-9]+x[0-9]+')
width=${size%x*}
height=${size#*x}
# Taps at so many thousandths of the screen's width and height.
tap() {
    adb shell input tap $((width * $1 / 1000)) $((height * $2 / 1000))
    sleep 3
}
swipe() {
    adb shell input swipe $((width / 2)) $((height * $1 / 1000)) $((width / 2)) $((height * $2 / 1000)) 300
    sleep 3
}

type_text() {
    adb shell input text "$1"
    sleep 3
}
back() {
    adb shell input keyevent KEYCODE_BACK
    sleep 3
}

if [ "${3:-}" = android-demo ]; then
    # The last chat is already open.
    shot 2-chat
    swipe 400 700
    shot 3-scrolled
    adb shell input swipe $((width * 3 / 10)) $((height / 2)) $((width * 3 / 10)) $((height / 2)) 1200
    sleep 3
    shot 4-held
    back
    tap 450 930
    shot 5-keyboard
    type_text "Hello%sfrom%sAndroid"
    shot 6-typed
    back
    shot 7-back
    back
    shot 8-list
    tap 62 910
    shot 9-settings
    back
else
    # Only as far as the number: asking for a code would reach WhatsApp.
    tap 500 376
    shot 2-dialog
    type_text 1234567
    shot 3-typed
    back
    back
    shot 4-back
fi

adb shell input keyevent KEYCODE_HOME
sleep 8
[ "$(running)" = "$first" ] || { echo "ZapFast ended in the background"; exit 1; }
adb shell am start -W -n "$app/.MainActivity"
sleep 6
shot z-again
[ "$(running)" = "$first" ] || { echo "ZapFast restarted instead of coming back"; exit 1; }
if adb logcat -d | grep -E "FATAL EXCEPTION|Fatal signal|ANR in $app"; then
    echo "ZapFast crashed"
    exit 1
fi
echo "started, went to the background and came back as process $first ($size)"
