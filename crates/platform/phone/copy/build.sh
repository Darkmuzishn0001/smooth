#!/bin/sh
# Builds copy.apk in target/phone: the entry "Copy" in the window for sharing of the phone. ANDROID_HOME must be set.
# Install it with `adb install -r target/phone/copy.apk`. It is signed with a key for trials, made here the first time; whoever
# has it on the phone can only put a version over it that is signed with the same one.
set -e
cd "$(dirname "$0")"
tools="$ANDROID_HOME/build-tools/36.0.0"
android="$ANDROID_HOME/platforms/android-36/android.jar"
mkdir -p ../../../../target/phone
out=../../../../target/phone/copy
rm -rf "$out"
mkdir -p "$out/classes"
"$tools/aapt2" compile --dir res -o "$out/res.zip"
"$tools/aapt2" link -o "$out/bare.apk" -I "$android" --manifest AndroidManifest.xml --java "$out/r" "$out/res.zip"
javac -nowarn -source 11 -target 11 -encoding UTF-8 -cp "$android" -d "$out/classes" Copy.java Files.java "$out/r/smooth/copy/R.java"
java -cp "$tools/lib/d8.jar" com.android.tools.r8.D8 --release --min-api 30 --lib "$android" --output "$out" "$out"/classes/smooth/copy/*.class
(cd "$out" && jar uf bare.apk classes.dex)
"$tools/zipalign" -f 4 "$out/bare.apk" "$out/even.apk"
key=../../../../target/phone/trial.keystore
[ -f "$key" ] || keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias trial -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Smooth trial"
java -jar "$tools/lib/apksigner.jar" sign --ks "$key" --ks-pass pass:android --out ../../../../target/phone/copy.apk "$out/even.apk"
