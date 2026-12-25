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

adb install -r "$apk"
adb shell pm grant "$app" android.permission.POST_NOTIFICATIONS || true
adb logcat -c
adb shell am start -W -n "$app/.MainActivity"
sleep 25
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

if [ "${3:-}" = android-demo ]; then
    tap 600 300
    shot 2-chat
    swipe 400 750
    shot 3-scrolled
    tap 450 935
    shot 4-keyboard
    adb shell input text "Hello%sfrom%sAndroid"
    sleep 2
    shot 5-typed
    adb shell input keyevent KEYCODE_BACK
    sleep 2
    shot 6-back
    adb shell input keyevent KEYCODE_BACK
    sleep 2
    shot 7-back-again
fi

adb shell input keyevent KEYCODE_HOME
sleep 8
[ "$(running)" = "$first" ] || { echo "ZapFast ended in the background"; exit 1; }
adb shell am start -W -n "$app/.MainActivity"
sleep 6
shot 8-again
[ "$(running)" = "$first" ] || { echo "ZapFast restarted instead of coming back"; exit 1; }
if adb logcat -d | grep -E "FATAL EXCEPTION|Fatal signal|ANR in $app"; then
    echo "ZapFast crashed"
    exit 1
fi
echo "started, went to the background and came back as process $first ($size)"
