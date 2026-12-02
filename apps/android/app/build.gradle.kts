plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "dev.orbit.mobile"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }

    defaultConfig {
        applicationId = "dev.orbit.mobile"
        minSdk = 29
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }
}

// The Rust core (crates/orbit-mobile): the `.so` per ABI and the Kotlin
// bindings, both from `boltffi pack android`. `-Porbit.skipCore=true` uses
// what `scripts/mobile/build-core.sh android` already built.
val repoRoot = rootDir.resolve("../..")
val buildRustCore = tasks.register<Exec>("buildRustCore") {
    group = "build"
    description = "Builds the Rust core and its Kotlin bindings."
    onlyIf { !project.hasProperty("orbit.skipCore") || project.property("orbit.skipCore") != "true" }
    workingDir = repoRoot
    commandLine("bash", "scripts/mobile/build-core.sh", "android")
    inputs.dir(repoRoot.resolve("crates/orbit-mobile/src"))
    inputs.dir(repoRoot.resolve("crates/orbit-net/src"))
    inputs.dir(repoRoot.resolve("crates/orbit-proto/src"))
    inputs.file(repoRoot.resolve("Cargo.lock"))
    outputs.dir(file("src/main/jniLibs"))
    inputs.file(repoRoot.resolve("crates/orbit-mobile/boltffi.toml"))
    outputs.dir(file("src/main/java/dev/orbit/core"))
}
tasks.named("preBuild") { dependsOn(buildRustCore) }

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2026.11.01")
    implementation(composeBom)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.11.1")
    implementation("androidx.lifecycle:lifecycle-process:2.11.1")
    implementation("androidx.core:core-ktx:1.19.1")
    // BoltFFI's Kotlin bindings deliver the core's streams as Flows.
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    testImplementation("junit:junit:4.13.2")

    androidTestImplementation(composeBom)
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.test:runner:1.7.0")
}
