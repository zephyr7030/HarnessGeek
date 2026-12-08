package com.harnessgeek.app

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.harnessgeek.ui.client.ClientState
import com.harnessgeek.ui.product.maintenance.MaintenanceReplies
import com.harnessgeek.ui.product.maintenance.MaintenanceState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject

data class RootUiState(
    val clientState: ClientState = ClientState.Connecting,
    /** The S-UI-017 maintenance facts; MaintenanceRecovery is the root while a blocker exists. */
    val maintenance: MaintenanceState? = null,
    val daemon: DaemonStatus? = null,
    /** Executions a lost Runtime left running, which keep a new one from starting. */
    val stranded: Int = 0,
) {
    /** The conversation opens only over a connected daemon whose Runtime is started. */
    val ready: Boolean get() = daemon?.started == true

    /** The backend state the drawer shows (architecture.md §6). */
    val backend: BackendStatus
        get() = when {
            daemon != null && daemon.versionCode != BuildConfig.VERSION_CODE.toLong() -> BackendStatus.Updated
            daemon != null -> if (daemon.started && daemon.moduleReady) BackendStatus.Normal else BackendStatus.Faulty
            clientState is ClientState.Unavailable ->
                if (clientState.reason == DaemonConnection.BACKEND_NOT_CONNECTED) BackendStatus.NotRunning else BackendStatus.Faulty
            else -> BackendStatus.Starting
        }
}

/** The backend's in-App update as `update.status` reports it (architecture.md §9.1). */
data class UpdateStatus(
    /** The daemon that reported it, and how many changes it had made: an answer that crossed a
     *  later event is older than that event. */
    val instance: String,
    val revision: Long,
    val supported: Boolean,
    val current: String,
    /** idle, checking, available, downloading, ready, installing or failed. */
    val phase: String,
    val latestVersion: String?,
    val changelog: String?,
    val received: Long,
    val total: Long?,
    /** The user chose to install without waiting for running work. */
    val now: Boolean,
    val error: String?,
) {
    /** A newer release is known; the drawer marks Settings for it. */
    val pending: Boolean get() = latestVersion != null

    companion object {
        fun parse(reply: JsonObject): UpdateStatus {
            val latest = reply["latest"] as? JsonObject
            return UpdateStatus(
                instance = reply.text("instance").orEmpty(),
                revision = reply.long("revision") ?: 0,
                supported = reply.bool("supported") == true,
                current = reply.text("current").orEmpty(),
                phase = reply.text("phase") ?: "idle",
                latestVersion = latest?.text("version"),
                changelog = latest?.text("changelog"),
                received = reply.long("received") ?: 0,
                total = reply.long("total"),
                now = reply.bool("now") == true,
                error = reply.text("error"),
            )
        }
    }
}

class RootViewModel(private val connection: DaemonConnection) : ViewModel() {
    private val maintenance = MutableStateFlow<MaintenanceState?>(null)
    private val stranded = MutableStateFlow(0)
    private val mutableUpdate = MutableStateFlow<UpdateStatus?>(null)
    val update: StateFlow<UpdateStatus?> = mutableUpdate.asStateFlow()

    val state: StateFlow<RootUiState> = combine(
        connection.state,
        maintenance,
        connection.daemon,
        stranded,
    ) { client, maintenance, daemon, stranded -> RootUiState(client, maintenance, daemon, stranded) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), RootUiState())

    init {
        viewModelScope.launch {
            connection.state.collect { client ->
                if (client is ClientState.Available || client is ClientState.Unavailable) refreshMaintenance()
                // Each time the App reaches the backend, the backend looks for an update (at most
                // hourly).
                if (client is ClientState.Available) callUpdate("update.check")
            }
        }
        viewModelScope.launch {
            connection.events.collect { event ->
                if (event.event == "update_changed") accept(UpdateStatus.parse(event.payload))
            }
        }
        viewModelScope.launch {
            connection.daemon.collect { daemon ->
                stranded.value = if (daemon != null && !daemon.started) {
                    runCatching { connection.strandedExecutions() }.getOrDefault(0)
                } else {
                    0
                }
            }
        }
    }

    /** Settles what a lost Runtime left running, after which the daemon starts a new one. */
    fun clearStranded() {
        viewModelScope.launch {
            runCatching { connection.clearStrandedExecutions() }
            connection.recheck()
        }
    }

    fun recheck() = connection.recheck()

    /** Downloads and installs the known update; [now] does not wait for running work. */
    fun installUpdate(now: Boolean) = callUpdate("update.install", "now", now)

    /** Looks for an update again, however recently the backend looked. */
    fun checkUpdate() = callUpdate("update.check", "force", true)

    private fun callUpdate(operation: String, key: String? = null, value: Boolean = false) {
        viewModelScope.launch {
            val payload = buildJsonObject { if (key != null) put(key, JsonPrimitive(value)) }
            runCatching { connection.call(operation, payload) }.getOrNull()
                ?.let { accept(UpdateStatus.parse(it)) }
        }
    }

    private fun accept(next: UpdateStatus) {
        mutableUpdate.update { current ->
            if (current == null || current.instance != next.instance || next.revision >= current.revision) next else current
        }
    }

    /** Requeries the daemon; without one the previous maintenance facts stay in place. */
    fun refreshMaintenance() {
        viewModelScope.launch {
            runCatching { connection.maintenanceState() }.getOrNull()
                ?.let(MaintenanceReplies::state)
                ?.let { maintenance.value = it }
        }
    }
}
