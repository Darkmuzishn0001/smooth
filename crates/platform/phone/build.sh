#!/bin/sh
# Builds copied.jar, which is kept here so that only whoever changes the programs in it needs the Android SDK.
# ANDROID_HOME must be set; the stubs stand in for two classes that are on the phone with the server of scrcpy.
set -e
cd "$(dirname "$0")"
android="$ANDROID_HOME/platforms/android-36/android.jar"
mkdir -p ../../../target/phone
out=../../../target/phone
rm -rf "$out/classes"
javac -nowarn -source 11 -target 11 -encoding UTF-8 -cp "$android" -sourcepath stubs -d "$out/classes" Copied.java Notice.java
java -cp "$ANDROID_HOME/build-tools/36.0.0/lib/d8.jar" com.android.tools.r8.D8 --release --min-api 30 --lib "$android" --output "$out/copied.jar" "$out"/classes/smooth/*.class
cp "$out/copied.jar" copied.jar
