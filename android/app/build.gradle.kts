import org.gradle.api.tasks.testing.logging.TestExceptionFormat

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.roborazzi)
}

// One version for the desktop and the phone: the one in the root Cargo.toml.
val rustleVersion: String =
    providers.fileContents(rootProject.layout.projectDirectory.file("../Cargo.toml")).asText.get()
        .lineSequence()
        .first { it.startsWith("version") }
        .substringAfter('"')
        .substringBefore('"')

// The part of rustls that asks Android itself whether to trust a mail server. Its Kotlin half
// must be the version of the Rust half in Cargo.lock.
val rustlsVerifierVersion: String =
    providers.fileContents(rootProject.layout.projectDirectory.file("../Cargo.lock")).asText.get()
        .substringAfter("name = \"rustls-platform-verifier-android\"")
        .substringAfter('"')
        .substringBefore('"')

// Which processors to build for. Phones are arm64-v8a; the emulator needs -Prustle.abis=x86_64.
val rustAbis: List<String> = providers.gradleProperty("rustle.abis").getOrElse("arm64-v8a").split(',')

// The Rust core. Cargo knows best what changed, so this always runs and is quick when nothing did.
abstract class BuildRust @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:Internal abstract val script: RegularFileProperty
    @get:Input abstract val abis: ListProperty<String>
    @get:OutputDirectory abstract val libraries: DirectoryProperty
    @get:OutputDirectory abstract val kotlin: DirectoryProperty

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        exec.exec {
            commandLine(
                listOf("bash", script.get().asFile.path, libraries.get().asFile.path, kotlin.get().asFile.path) + abis.get()
            )
        }
    }
}

val buildRust = tasks.register<BuildRust>("buildRust") {
    script = rootProject.layout.projectDirectory.file("../scripts/android-native.sh")
    abis = rustAbis
    libraries = layout.buildDirectory.dir("rustJniLibs")
    kotlin = layout.buildDirectory.dir("generated/uniffi")
}

// 0.5.0 becomes 5000 and 1.2.3 becomes 1002003. Android only installs an equal or higher number.
fun versionCodeOf(version: String): Int {
    val parts = version.substringBefore('-').split('.').map(String::toInt)
    require(parts.size == 3 && parts[1] < 1000 && parts[2] < 1000) { "No version code for $version" }
    return parts[0] * 1_000_000 + parts[1] * 1_000 + parts[2]
}

android {
    namespace = "com.j3vb.rustle"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }

    defaultConfig {
        // Never change this: Android would see another app, and everyone's mail stays in the old one.
        applicationId = "com.j3vb.rustle"
        minSdk = 29
        targetSdk = 36
        versionCode = versionCodeOf(rustleVersion)
        versionName = rustleVersion
        ndk { abiFilters += rustAbis }
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        // A test build sits next to the real app, because the two have different signatures.
        debug {
            applicationIdSuffix = ".debug"
            versionNameSuffix = "-debug"
            manifestPlaceholders["appLabel"] = "Rustle debug"
        }
        // Comes out unsigned: the release workflow signs it in a job of its own.
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            manifestPlaceholders["appLabel"] = "Rustle"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }

    testOptions {
        unitTests.isIncludeAndroidResources = true
        // The whole reason of a failed test goes in the log.
        unitTests.all { it.testLogging.exceptionFormat = TestExceptionFormat.FULL }
        // ./gradlew phoneDebugAndroidTest starts this phone, runs the tests on it and stops it.
        managedDevices.localDevices.create("phone") {
            device = "Pixel 6"
            apiLevel = 34
            systemImageSource = "aosp"
        }
    }
}

androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addGeneratedSourceDirectory(buildRust, BuildRust::libraries)
        variant.sources.kotlin?.addGeneratedSourceDirectory(buildRust, BuildRust::kotlin)
    }
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.ui.tooling.preview)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.viewmodel.compose)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.coroutines.android)
    implementation(libs.webkit)
    implementation(libs.camera.camera2)
    implementation(libs.camera.lifecycle)
    implementation(libs.camera.view)
    implementation(libs.zxing)
    implementation(libs.work.runtime)
    implementation(variantOf(libs.jna) { artifactType("aar") })
    implementation("org.rustls:rustls-platform-verifier:$rustlsVerifierVersion")

    debugImplementation(libs.compose.ui.tooling)
    debugImplementation(libs.compose.ui.test.manifest)

    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.junit)
    testImplementation(libs.coroutines.test)
    testImplementation(libs.robolectric)
    testImplementation(libs.compose.ui.test.junit4)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)

    androidTestImplementation(libs.test.ext.junit)
    androidTestImplementation(libs.test.runner)
}
