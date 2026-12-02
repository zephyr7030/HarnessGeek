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
import kotlinx.coroutines.launch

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

class RootViewModel(private val connection: DaemonConnection) : ViewModel() {
    private val maintenance = MutableStateFlow<MaintenanceState?>(null)
    private val stranded = MutableStateFlow(0)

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

    /** Requeries the daemon; without one the previous maintenance facts stay in place. */
    fun refreshMaintenance() {
        viewModelScope.launch {
            runCatching { connection.maintenanceState() }.getOrNull()
                ?.let(MaintenanceReplies::state)
                ?.let { maintenance.value = it }
        }
    }
}
