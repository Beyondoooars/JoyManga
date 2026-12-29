# Tauri & JNI ProGuard rules
-keepattributes SourceFile,LineNumberTable
-keepattributes *Annotation*

-keep class app.tauri.** { *; }
-keep class com.joymanga.app.MainActivity { public <init>(); }
-keep class com.joymanga.app.DownloadService { public <init>(); }
-keepclasseswithmembernames class * {
    native <methods>;
}
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
