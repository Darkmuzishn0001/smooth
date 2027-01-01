package com.genymobile.scrcpy; public class FakeContext extends android.content.ContextWrapper { FakeContext() { super(null); } public static FakeContext get() { return null; } }
