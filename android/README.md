# ZapFast for Android

This branch runs [ZapFast](https://github.com/crmne/zapfast) on Android. The
interface, the WhatsApp protocol and the encrypted archive are the desktop
app's own code. Only what a desktop provides was replaced.

ZapFast is a linked device, like WhatsApp Web. The official WhatsApp app has to
stay installed on a phone, which can be this one.

**Using an unofficial client may be against WhatsApp's terms, and WhatsApp can
suspend an account for it.**

## Install

It needs an arm64 phone with Android 11 or newer.

1. Open the newest successful run under **Actions > Android** and download
   `zapfast-android` from its artifacts. The zip holds the APK.
2. Open the APK on the phone and allow installing from that source.

To link the phone ZapFast runs on:

1. Tap **Link with phone number** and enter your number with its country code.
2. In WhatsApp, open **Linked devices > Link a device > Link with phone number
   instead**, and type the code ZapFast shows.

## What differs from the desktop

- With **Keep running in the background** on, Android shows a permanent
  notification and messages keep arriving. Swiping ZapFast away in the recent
  apps ends it, and nothing arrives until it is opened again.
- Saved files go to `Download/ZapFast`.
- Enter starts a new line; the button sends.
- The phone's camera is not used yet: a video call shows the other person and
  sends no picture.
- There is no tray, no start at login and no updating itself.

## How it fits together

| Part | Where |
|---|---|
| Calls between Rust and Java | `src/android.rs`, `MainActivity.java` |
| Event loop, and the app without a window | `src/android/run.rs` |
| Soft keyboard | `src/android/keyboard.rs`, `TextInput.java` |
| File picker and saving | `src/android/dialog.rs` |
| Notifications and the background service | `Notifications.java`, `MessageService.java` |

## Build it yourself

With the Android SDK (platform 35), NDK 28 and
[cargo-ndk](https://github.com/bbqsrc/cargo-ndk), from the repository's root:

```sh
rustup target add aarch64-linux-android
cargo ndk --target arm64-v8a --platform 30 \
  --output-dir android/app/src/main/jniLibs build --release --lib
cp "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so \
  android/app/src/main/jniLibs/arm64-v8a/
gradle -p android assembleRelease
```

## Keep one signing key

Android installs an update over the app only when both have the same signature.
The workflow makes a key and keeps it in GitHub's cache, which is emptied after
a week without a build. A new key then means uninstalling first, which deletes
the archive on the phone. To keep one key for good, make it once:

```sh
keytool -genkeypair -keystore zapfast.jks -alias zapfast -keyalg RSA -keysize 3072 -validity 10000
base64 -w0 zapfast.jks
```

Then add these under **Settings > Secrets and variables > Actions**:

- secret `ANDROID_KEYSTORE_BASE64`: the second command's output
- secret `ANDROID_KEYSTORE_PASSWORD`: the password you chose
- variable `ANDROID_KEY_IN_SECRETS`: `true`
