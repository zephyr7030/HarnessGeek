import org.gradle.work.DisableCachingByDefault
import org.gradle.api.tasks.TaskAction
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.Input
import org.gradle.api.provider.Property
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.DefaultTask
import javax.inject.Inject
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.process.ExecOperations
import java.io.File
import java.net.URI
import java.net.HttpURLConnection
import groovy.json.JsonSlurper
import groovy.json.JsonOutput
import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget
import org.gradle.api.tasks.Copy
import org.gradle.api.tasks.Exec
import org.gradle.api.tasks.Sync
import org.gradle.api.tasks.bundling.Jar
import org.gradle.api.tasks.bundling.Zip
import org.gradle.api.tasks.compile.JavaCompile
import org.gradle.jvm.toolchain.JavaLanguageVersion
import org.gradle.jvm.toolchain.JavaToolchainService

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
}

val releaseConfig = Properties().apply {
    rootProject.file("release-config.properties").inputStream().use(::load)
}

/** The root edition's version; the frontend APK, module.prop and the daemon carry it. */
val productVersionName = providers.gradleProperty("harnessgeekVersionName").get()
val productVersionCode = providers.gradleProperty("harnessgeekVersionCode").get().toInt()
val rustWorkspaceVersion = Regex("""(?m)^version = "([^"]+)"""")
    .find(rootProject.file("rust/Cargo.toml").readText())
    ?.groupValues
    ?.get(1)
check(rustWorkspaceVersion == productVersionName) {
    "rust/Cargo.toml version $rustWorkspaceVersion does not carry the product version $productVersionName"
}
// The daemon derives its versionCode from the crate version (daemon VERSION_CODE) and refuses a
// module.prop with another one, so the code stamped here must be the same derivation.
val derivedVersionCode = productVersionName.split('.').map(String::toInt).let { (major, minor, patch) ->
    major * 1_000_000 + minor * 1_000 + patch
}
check(derivedVersionCode == productVersionCode) {
    "harnessgeekVersionCode $productVersionCode is not $derivedVersionCode, the code the daemon derives from $productVersionName"
}

fun quoted(value: String): String = "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""

android {
    namespace = "com.harnessgeek.app"
    compileSdk = 37
    buildToolsVersion = "36.0.0"
    // The module's daemon is built with this NDK.
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "com.harnessgeek"
        minSdk = 33
        targetSdk = 37
        versionCode = productVersionCode
        versionName = productVersionName
        buildConfigField("String", "GITHUB_OWNER", quoted(releaseConfig.getProperty("github_owner")))
        buildConfigField("String", "GITHUB_REPO", quoted(releaseConfig.getProperty("github_repo")))
        // The module that installs this App is arm64-only.
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }

    buildFeatures {
        buildConfig = true
        compose = true
    }

    androidResources {
        generateLocaleConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets.named("main") {
        assets.srcDir(layout.buildDirectory.dir("generated/productInfoAssets").get().asFile)
        assets.srcDir(layout.buildDirectory.dir("generated/chatWeb").get().asFile)
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    implementation(project(":ui-common"))
    implementation(libs.androidx.webkit)
    implementation(libs.compose.material.icons.extended)
    implementation(libs.navigation3.runtime)
    implementation(libs.navigation3.ui)
    implementation(libs.lifecycle.viewmodel.navigation3)

    debugImplementation(libs.compose.ui.tooling)

    testImplementation(libs.junit4)
}

@DisableCachingByDefault(because = "Runs npm ci against web/chat lockfile")
abstract class BuildChatWebTask @Inject constructor(
    private val execOperations: ExecOperations,
) : DefaultTask() {
    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val buildConfigs: ConfigurableFileCollection

    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sourceDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:Internal
    abstract val webRootDir: DirectoryProperty

    @TaskAction
    fun build() {
        val workDir = webRootDir.get().asFile
        val outChatDir = outputDir.get().asFile.resolve("chat")
        val isWindows = System.getProperty("os.name").lowercase().contains("win")
        val npm = if (isWindows) "npm.cmd" else "npm"
        execOperations.exec {
            workingDir = workDir
            commandLine(npm, "ci")
        }
        execOperations.exec {
            workingDir = workDir
            commandLine("node", "build.mjs", "--outdir=${outChatDir.absolutePath}")
        }
    }
}

val buildChatWeb by tasks.registering(BuildChatWebTask::class) {
    group = "build"
    description = "Builds the chat WebView assets from web/chat."
    val webDir = rootProject.file("web/chat")
    webRootDir.set(webDir)
    sourceDir.set(webDir.resolve("src"))
    buildConfigs.from(
        webDir.resolve("package.json"),
        webDir.resolve("package-lock.json"),
        webDir.resolve("tsconfig.json"),
        webDir.resolve("build.mjs"),
        webDir.resolve(".node-version"),
    )
    outputDir.set(layout.buildDirectory.dir("generated/chatWeb"))
}

// Licenses and third-party notices ship from the same provenance the release checks use.
val copyProductInfoAssets by tasks.registering(Copy::class) {
    from(rootProject.file("tools/third-party-direct.tsv"))
    from(rootProject.file("THIRD_PARTY_NOTICES.txt"))
    into(layout.buildDirectory.dir("generated/productInfoAssets"))
}

tasks.named("preBuild").configure {
    dependsOn(copyProductInfoAssets)
    dependsOn(buildChatWeb)
}

val sdkPath = androidComponents.sdkComponents.sdkDirectory.get().asFile
val ndkPath = androidComponents.sdkComponents.ndkDirectory.get().asFile.absolutePath
val androidBuildTools = sdkPath.resolve("build-tools/" + android.buildToolsVersion)
val d8Binary = if (System.getProperty("os.name").startsWith("Windows")) "d8.bat" else "d8"
val javaBinary = if (System.getProperty("os.name").startsWith("Windows")) "java.exe" else "java"
val buildJava = File(System.getProperty("java.home"), "bin/$javaBinary")

val helperCommonSources = rootProject.file("magisk/framework-src/common")
val java17Compiler = extensions.getByType(JavaToolchainService::class.java).compilerFor {
    languageVersion.set(JavaLanguageVersion.of(17))
}
val helperJars = (33..37).associateWith { api ->
    val classesDirectory = layout.buildDirectory.dir("generated/magiskFramework/api$api/classes")
    val compileHelper = tasks.register<JavaCompile>("compileMagiskFrameworkApi$api") {
        val stubs = rootProject.file("magisk/framework-stubs/api$api")
        source(
            fileTree(helperCommonSources) { include("**/*.java") },
            fileTree(rootProject.file("magisk/framework-src/api$api")) { include("**/*.java") },
        )
        inputs.dir(stubs)
        classpath = files(sdkPath.resolve("platforms/android-$api/android.jar"))
        options.sourcepath = files(stubs)
        options.compilerArgs.add("-implicit:none")
        destinationDirectory.set(classesDirectory)
        javaCompiler.set(java17Compiler)
        sourceCompatibility = "17"
        targetCompatibility = "17"
        options.encoding = "UTF-8"
    }
    val classesJarDirectory = layout.buildDirectory.dir("generated/magiskFramework/api$api")
    val classesJar = classesJarDirectory.map { it.file("classes.jar") }
    val jarHelper = tasks.register<Jar>("jarMagiskFrameworkApi$api") {
        dependsOn(compileHelper)
        from(classesDirectory)
        archiveFileName.set("classes.jar")
        destinationDirectory.set(classesJarDirectory)
    }
    val dexDirectory = layout.buildDirectory.dir("generated/magiskFramework/api$api/dex")
    val dexHelper = tasks.register<Exec>("dexMagiskFrameworkApi$api") {
        dependsOn(jarHelper)
        inputs.file(classesJar)
        outputs.dir(dexDirectory)
        commandLine(
            androidBuildTools.resolve(d8Binary).absolutePath,
            "--min-api", "33",
            "--output", dexDirectory.get().asFile.absolutePath,
            classesJar.get().asFile.absolutePath,
        )
    }
    tasks.register<Zip>("packageMagiskFrameworkApi$api") {
        dependsOn(dexHelper)
        from(dexDirectory.map { it.file("classes.dex") })
        archiveFileName.set("harnessgeek-framework-api$api.jar")
        destinationDirectory.set(layout.buildDirectory.dir("generated/magiskFramework/jars"))
    }
}

/**
 * The model catalog the agent fills a provider's model list from (architecture.md §4.1):
 * models.dev's provider-neutral model facts (MIT, github.com/anomalyco/models.dev), reduced to
 * the fields HarnessGeek reads. A refreshing task fetches on every run, so a stable module always
 * carries the newest catalog and fails to build without one; otherwise the last fetch is reused.
 */
@DisableCachingByDefault(because = "the catalog is fetched from the network")
abstract class FetchModelCatalog : DefaultTask() {
    @get:Input
    abstract val source: Property<String>

    @get:Input
    abstract val refresh: Property<Boolean>

    @get:OutputFile
    abstract val output: RegularFileProperty

    init {
        outputs.upToDateWhen { !refresh.get() }
    }

    @TaskAction
    fun fetch() {
        val connection = URI(source.get()).toURL().openConnection() as HttpURLConnection
        connection.connectTimeout = 20_000
        connection.readTimeout = 60_000
        connection.setRequestProperty("User-Agent", "HarnessGeek-build")
        check(connection.responseCode == 200) { "model catalog: ${source.get()} answered ${connection.responseCode}" }
        val text = connection.inputStream.use { it.readBytes().decodeToString() }
        @Suppress("UNCHECKED_CAST")
        val models = JsonSlurper().parseText(text) as Map<String, Map<String, Any?>>
        val reduced = models.values.mapNotNull { model ->
            val id = model["id"] as? String ?: return@mapNotNull null
            val limit = model["limit"] as? Map<*, *>
            val inputs = (model["modalities"] as? Map<*, *>)?.get("input") as? List<*>
            linkedMapOf(
                "id" to id,
                "context" to (limit?.get("context") as? Number)?.toLong(),
                "output" to (limit?.get("output") as? Number)?.toLong(),
                "vision" to inputs?.any { it.toString().startsWith("image") },
                "reasoning" to model["reasoning"] as? Boolean,
            ).filterValues { it != null }
        }.sortedBy { it["id"] as String }
        check(reduced.size >= MIN_CATALOG_MODELS) { "model catalog: only ${reduced.size} models, refusing it" }
        val file = output.get().asFile
        file.parentFile.mkdirs()
        file.writeText(JsonOutput.toJson(mapOf("source" to source.get(), "models" to reduced)) + "\n")
    }

    private companion object {
        /** Fewer models than this means the source changed shape, not that models vanished. */
        const val MIN_CATALOG_MODELS = 100
    }
}

// The full license text of every third-party component the module ships (architecture.md §5.1).
// The chat page's node_modules come from buildChatWeb's `npm ci`.
val thirdPartyLicenses = layout.buildDirectory.file("generated/licenses/THIRD_PARTY_LICENSES.txt")
val collectThirdPartyLicenses = tasks.register<Exec>("collectThirdPartyLicenses") {
    dependsOn(buildChatWeb)
    inputs.file(rootProject.file("tools/collect-licenses.py"))
    inputs.dir(rootProject.file("tools/licenses"))
    inputs.files(rootProject.file("rust/Cargo.lock"), rootProject.file("web/chat/package-lock.json"))
    outputs.file(thirdPartyLicenses)
    commandLine(
        "python", rootProject.file("tools/collect-licenses.py").absolutePath,
        "--root", rootProject.projectDir.absolutePath,
        "--output", thirdPartyLicenses.get().asFile.absolutePath,
    )
}

/**
 * The module of one build identity. The debug module carries this build's debug frontend; the
 * stable module is staged without it, because the release tooling adds the frontend only once
 * it is signed.
 */
fun registerMagiskModule(variant: String, debugModule: Boolean) {
    val capitalized = variant.replaceFirstChar(Char::uppercase)
    val rustTarget = layout.buildDirectory.dir("generated/magiskRust/$variant")
    val rustTargetPath = rustTarget.get().asFile.absolutePath
    val buildRust = tasks.register<Exec>("build${capitalized}MagiskRust") {
        workingDir(rootProject.file("rust"))
        inputs.files(rootProject.fileTree("rust/crates") { include("**/*.rs", "**/Cargo.toml", "daemon/src/tools/schema.json") })
        inputs.files(
            rootProject.file("rust/Cargo.toml"),
            rootProject.file("rust/Cargo.lock"),
            rootProject.file("rust/rust-toolchain.toml"),
        )
        inputs.files(rootProject.fileTree("build/i0-cache/libpcap-1.10.6-android-arm64") { include("libpcap.a") })
        outputs.dir(rustTarget)
        val features = if (debugModule) listOf("--features", "daemon/debug-module") else emptyList()
        commandLine(
            listOf(
                "cargo", "ndk", "-t", "arm64-v8a", "--platform", "33", "build", "--locked", "--release",
                "-p", "daemon", "-p", "supervisor", "--bins",
            ) + features,
        )
        environment("ANDROID_NDK_HOME", ndkPath)
        environment("ANDROID_NDK_ROOT", ndkPath)
        environment("CARGO_TARGET_DIR", rustTargetPath)
    }
    val staging = layout.buildDirectory.dir("generated/magiskModule/$variant")
    val stampedVersionName = productVersionName
    val stampedVersionCode = productVersionCode
    val frontendPackage = if (debugModule) "com.harnessgeek.debug" else "com.harnessgeek"
    val catalog = tasks.register<FetchModelCatalog>("fetch${capitalized}ModelCatalog") {
        source.set("https://models.dev/models.json")
        refresh.set(!debugModule)
        output.set(layout.buildDirectory.file("generated/modelCatalog/$variant/models.json"))
    }
    val stageModule = tasks.register<Sync>("stage${capitalized}MagiskModule") {
        dependsOn(buildRust)
        inputs.property("versionName", stampedVersionName)
        inputs.property("versionCode", stampedVersionCode)
        inputs.property("frontendPackage", frontendPackage)
        from(catalog.flatMap { it.output }) {
            into("catalog")
        }
        dependsOn(helperJars.values)
        from(rootProject.file("magisk")) {
            exclude("framework-src/**")
            exclude("framework-stubs/**")
            // The release manifest is served from the repository and names this zip's hash.
            exclude("update.json")
            if (debugModule) exclude("module.prop")
        }
        from(rootProject.file("THIRD_PARTY_NOTICES.txt"))
        from(collectThirdPartyLicenses.map { thirdPartyLicenses.get() })
        from(rustTarget.map { it.file("aarch64-linux-android/release/harnessgeek-supervisor") }) {
            into("bin")
        }
        from(rustTarget.map { it.file("aarch64-linux-android/release/harnessgeekd") }) {
            into("bin")
        }
        helperJars.forEach { (api, task) ->
            from(task.flatMap { it.archiveFile }) {
                into("framework")
                rename { "harnessgeek-framework-api$api.jar" }
            }
        }
        if (debugModule) {
            dependsOn("assembleDebug")
            from(layout.buildDirectory.file("outputs/apk/debug/app-debug.apk")) {
                rename { "frontend.apk" }
            }
        }
        into(staging)
        val template = rootProject.file("magisk/module.prop")
        doLast {
            // The staged module.prop carries the one product version, written with LF endings
            // because the module ZIP is byte-checked and its scripts are LF-only.
            val lines = if (debugModule) {
                listOf(
                    "id=harnessgeek_debug",
                    "name=HarnessGeek Debug",
                    "version=",
                    "versionCode=",
                    "author=HarnessGeek",
                    "description=HarnessGeek debug root backend",
                )
            } else {
                template.readLines()
            }
            val stamped = lines.map { line ->
                when {
                    line.startsWith("version=") -> "version=$stampedVersionName"
                    line.startsWith("versionCode=") -> "versionCode=$stampedVersionCode"
                    else -> line
                }
            }
            staging.get().file("module.prop").asFile
                .writeText(stamped.joinToString("\n", postfix = "\n"))
            staging.get().file("frontend.package").asFile.writeText("$frontendPackage\n")
        }
    }
    tasks.register<Zip>("assemble${capitalized}MagiskModule") {
        dependsOn(stageModule)
        from(staging)
        archiveFileName.set("harnessgeek-$variant-magisk.zip")
        destinationDirectory.set(layout.buildDirectory.dir("outputs/magisk"))
    }
}

registerMagiskModule("stable", false)
registerMagiskModule("debug", true)

// The unsigned stable archive remains available for build validation without the release key.
val releaseInputApk = layout.buildDirectory.file("outputs/apk/release/app-release-unsigned.apk")
val stableModuleInput = layout.buildDirectory.file("outputs/magisk/harnessgeek-stable-magisk.zip")
val signedModuleOutput = layout.buildDirectory.file("outputs/magisk/harnessgeek-stable-signed-magisk.zip")
val packageReleaseScript = rootProject.file("tools/package-release.py")
val releaseHome = File(System.getProperty("user.home"), ".harnessgeek/release-keys")
tasks.register<Exec>("assembleSignedStableMagiskModule") {
    dependsOn("assembleRelease", "assembleStableMagiskModule")
    inputs.files(releaseInputApk, stableModuleInput, packageReleaseScript, androidBuildTools.resolve("lib/apksigner.jar"))
    inputs.file(releaseHome.resolve("harnessgeek-release.p12"))
    inputs.property("certificate", releaseConfig.getProperty("apk_signer_sha256"))
    outputs.file(signedModuleOutput)
    commandLine(
        "python", packageReleaseScript.absolutePath,
        "--apk", releaseInputApk.get().asFile.absolutePath,
        "--module", stableModuleInput.get().asFile.absolutePath,
        "--output", signedModuleOutput.get().asFile.absolutePath,
        "--build-tools", androidBuildTools.absolutePath,
        "--java", buildJava.absolutePath,
        "--keys", releaseHome.absolutePath,
        "--certificate", releaseConfig.getProperty("apk_signer_sha256"),
    )
}
