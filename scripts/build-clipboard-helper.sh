#!/usr/bin/env bash
set -euo pipefail
umask 077

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}
: "${sdk:?Set ANDROID_SDK_ROOT to an SDK with Android 36 and Build Tools 36.0.0.}"
tools="$sdk/build-tools/36.0.0"
android="$sdk/platforms/android-36/android.jar"
java_home=${JAVA_HOME:?Set JAVA_HOME to JDK 17 or newer.}
export JAVA_HOME="$java_home"
export PATH="$JAVA_HOME/bin:$PATH"

work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
mkdir -- "$work/classes"
javac --release 17 -classpath "$android" -d "$work/classes" \
    "$root/clipboard/src/org/redroid/clipboard/ClipboardTool.java"
jar --create --file "$work/clipboard.jar" -C "$work/classes" .
"$tools/d8" --release --min-api 33 --lib "$android" --output "$work" "$work/clipboard.jar"
install -m 0644 "$work/classes.dex" "$root/assets/redroid-clipboard.dex"
