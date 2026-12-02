plugins {
    // AGP 9 compiles Kotlin itself; the Compose compiler plugin matches the
    // Kotlin version it bundles.
    id("com.android.application") version "9.5.1" apply false
    id("org.jetbrains.kotlin.plugin.compose") version "2.2.10" apply false
}
