package com.harnessgeek.app

import android.app.Application
import com.harnessgeek.ui.diagnostics.DiagnosticsExporter
import com.harnessgeek.ui.product.about.LicenseEntry
import com.harnessgeek.ui.product.about.ProductInfo
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

class RootApplication : Application() {
    lateinit var graph: AppGraph
        private set

    override fun onCreate() {
        super.onCreate()
        graph = AppGraph(this)
        graph.connection.start()
    }
}

/** The one process-wide object set of the frontend; the daemon behind [connection] owns all state. */
class AppGraph(application: Application) {
    private val notifications = SessionNotifications(application)
    private val webSearch = BrowserSearch(application)
    val connection = DaemonConnection(
        packageName = application.packageName,
        socketName = "harnessgeek.${application.packageName}.u0.v1",
        resources = application.resources,
        reverseRequest = { operation, payload, visible ->
            if (operation == BrowserSearch.OPERATION) webSearch.handle(payload)
            else notifications.handle(operation, payload, visible)
        },
    )

    val versionName: String =
        application.packageManager.getPackageInfo(application.packageName, 0).versionName.orEmpty()

    /** Packaged release provenance for Licenses, excluding build-only tools. */
    val licenses: List<LicenseEntry> by lazy {
        application.assets.open(ProductInfo.INVENTORY_ASSET).bufferedReader().use { reader ->
            ProductInfo.licenses(reader.readText())
        }
    }

    /** The exact packaged third-party notices text for the About dialog. */
    val thirdPartyNotices: String by lazy {
        application.assets.open(ProductInfo.NOTICES_ASSET).bufferedReader().use { it.readText() }
    }

    val diagnosticsExporter: DiagnosticsExporter by lazy {
        val packageInfo = application.packageManager.getPackageInfo(application.packageName, 0)
        DiagnosticsExporter(
            client = connection,
            readFaultFiles = { connection.faultFiles() },
            productVersions = buildJsonObject {
                put("frontend_version_name", packageInfo.versionName.orEmpty())
                put("frontend_version_code", packageInfo.longVersionCode)
            },
            releaseIdentifiers = buildJsonObject {
                put("application_id", application.packageName)
                put("build_type", BuildConfig.BUILD_TYPE)
            },
        )
    }
}
