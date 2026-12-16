package com.harnessgeek.ui.maintenance

import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import com.harnessgeek.ui.R
import com.harnessgeek.ui.client.RuntimeConnection
import com.harnessgeek.ui.product.maintenance.MaintenanceBlocker
import com.harnessgeek.ui.product.maintenance.MaintenanceReplies
import com.harnessgeek.ui.product.maintenance.MaintenanceState
import com.harnessgeek.ui.common.RefreshIndicator
import com.harnessgeek.ui.common.RouteError
import com.harnessgeek.ui.common.RouteLoading
import com.harnessgeek.ui.diagnostics.DiagnosticsExporter
import com.harnessgeek.ui.diagnostics.JSON_MIME
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class MaintenanceUiState(
    val maintenance: MaintenanceState? = null,
    val loading: Boolean = false,
    val loadFailed: Boolean = false,
    val confirming: Boolean = false,
    val resetting: Boolean = false,
    val resetError: String? = null,
    val exporting: Boolean = false,
    val exportError: String? = null,
    val exported: Boolean = false,
    val recovered: Boolean = false,
) {
    val working: Boolean get() = resetting || exporting
    val failed: Boolean get() = resetError != null || exportError != null
}

class MaintenanceViewModel(
    private val client: RuntimeConnection,
    private val exporter: DiagnosticsExporter,
) : ViewModel() {
    private val mutableState = MutableStateFlow(MaintenanceUiState())
    val state: StateFlow<MaintenanceUiState> = mutableState.asStateFlow()
    private var loadJob: Job? = null
    private var loadSeq = 0L

    fun load() {
        loadJob?.cancel()
        val seq = ++loadSeq
        mutableState.update { it.copy(loading = true, loadFailed = false) }
        loadJob = viewModelScope.launch {
            val reply = try {
                client.maintenanceState().let(MaintenanceReplies::state)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                null
            }
            if (seq != loadSeq) return@launch
            mutableState.update {
                it.copy(
                    maintenance = reply ?: it.maintenance,
                    loading = false,
                    loadFailed = reply == null && it.maintenance == null,
                )
            }
        }
    }

    fun fileName(): String = exporter.fileName()

    fun reportExportError(reason: String) {
        mutableState.update { it.copy(exporting = false, exportError = reason, exported = false) }
    }

    fun export(uri: Uri?, resolver: ContentResolver) {
        if (uri == null || mutableState.value.exporting) return
        mutableState.update { it.copy(exporting = true, exportError = null, exported = false) }
        viewModelScope.launch {
            val result = try {
                exporter.writeResult(uri, resolver)
            } catch (cancelled: CancellationException) {
                mutableState.update { it.copy(exporting = false) }
                throw cancelled
            }
            mutableState.update {
                it.copy(
                    exporting = false,
                    exportError = result.exceptionOrNull()?.let { err -> err.message?.ifBlank { null } ?: err.javaClass.simpleName },
                    exported = result.isSuccess,
                )
            }
        }
    }

    fun requestReset() = mutableState.update { it.copy(confirming = true, resetError = null, recovered = false) }

    fun dismissReset() = mutableState.update { it.copy(confirming = false) }

    fun consumeRecovered() = mutableState.update { it.copy(recovered = false) }

    fun confirmReset() {
        if (!mutableState.value.confirming || mutableState.value.resetting) return
        mutableState.update { it.copy(confirming = false, resetting = true, resetError = null) }
        viewModelScope.launch {
            val reply = try {
                client.resetRuntimeData()
            } catch (cancelled: CancellationException) {
                mutableState.update { it.copy(resetting = false) }
                throw cancelled
            } catch (failure: Exception) {
                val reason = failure.message?.ifBlank { null } ?: failure.javaClass.simpleName
                mutableState.update { it.copy(resetting = false, resetError = reason, recovered = false) }
                load()
                return@launch
            }
            val reset = MaintenanceReplies.resetSucceeded(reply)
            val reason = if (reset) null else (MaintenanceReplies.errorCode(reply) ?: "RESET_FAILED")
            mutableState.update { it.copy(resetting = false, resetError = reason, recovered = reset) }
            if (!reset) load()
        }
    }
}

/** Opens the system save dialog and writes a fresh diagnostics export to the file chosen there. */
@Composable
fun rememberDiagnosticsExport(viewModel: MaintenanceViewModel): () -> Unit {
    val context = LocalContext.current
    val resolver = context.contentResolver
    val createDocument = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument(JSON_MIME)) { uri ->
        viewModel.export(uri, resolver)
    }
    return {
        try {
            createDocument.launch(viewModel.fileName())
        } catch (failure: ActivityNotFoundException) {
            viewModel.reportExportError(failure.message?.ifBlank { null } ?: "No document picker available")
        } catch (failure: SecurityException) {
            viewModel.reportExportError(failure.message?.ifBlank { null } ?: "Storage access denied")
        }
    }
}

@Composable
fun DiagnosticsExportAction(viewModel: MaintenanceViewModel, defaultSupporting: String? = null) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val export = rememberDiagnosticsExport(viewModel)
    val supporting = when {
        state.exported && state.exportError == null -> stringResource(R.string.diagnostics_exported)
        else -> defaultSupporting
    }
    ListItem(
        headlineContent = { Text(stringResource(R.string.action_export_diagnostics)) },
        supportingContent = supporting?.let { { Text(it) } },
        trailingContent = { if (state.exporting) RefreshIndicator("diagnostics_export") },
        modifier = Modifier.clickable(enabled = !state.exporting, onClick = export).testTag("settings:export-diagnostics"),
    )
    state.exportError?.let { reason -> RouteError("maintenance:export", retry = export, reason = reason) }
}

@Composable
fun RuntimeResetAction(viewModel: MaintenanceViewModel, onReset: () -> Unit, supporting: String? = null) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val onResetCurrent by rememberUpdatedState(onReset)
    LaunchedEffect(state.recovered) {
        if (state.recovered) {
            viewModel.consumeRecovered()
            onResetCurrent()
        }
    }
    ListItem(
        headlineContent = { Text(stringResource(R.string.data_reset_runtime_data)) },
        supportingContent = supporting?.let { { Text(it) } },
        trailingContent = { if (state.resetting) RefreshIndicator("runtime_reset") },
        modifier = Modifier
            .clickable(enabled = !state.resetting, onClick = viewModel::requestReset)
            .testTag("settings:reset-runtime-data"),
    )
    state.resetError?.let { reason -> RouteError("maintenance:action", retry = null, reason = reason) }
    RuntimeResetDialog(state.confirming, viewModel)
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
fun MaintenanceRecoveryRoute(viewModel: MaintenanceViewModel, onRecovered: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val export = rememberDiagnosticsExport(viewModel)
    val onRecoveredCurrent by rememberUpdatedState(onRecovered)
    LaunchedEffect(Unit) { viewModel.load() }
    LaunchedEffect(state.recovered) {
        if (state.recovered) {
            viewModel.consumeRecovered()
            onRecoveredCurrent()
        }
    }
    // If the maintenance blocker was cleared externally, leave recovery instead of deadlocking.
    LaunchedEffect(state.maintenance) {
        val m = state.maintenance
        if (m != null && !m.recoveryRequired) onRecoveredCurrent()
    }
    Scaffold(
        modifier = Modifier.testTag("route:MaintenanceRecovery"),
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.maintenance_recovery_title)) },
                actions = { if (state.working) RefreshIndicator("maintenance") },
            )
        },
    ) { padding ->
        val maintenance = state.maintenance
        Box(Modifier.fillMaxSize()) {
            when {
                maintenance == null && state.loadFailed -> Box(Modifier.fillMaxSize().padding(padding)) {
                    RouteError("maintenance", viewModel::load)
                }
                maintenance == null -> Box(Modifier.fillMaxSize().padding(padding)) {
                    RouteLoading("maintenance")
                }
                else -> LazyColumn(Modifier.fillMaxSize(), contentPadding = padding) {
                    item {
                        ListItem(
                            headlineContent = { Text(stringResource(reason(maintenance))) },
                            leadingContent = { Icon(painterResource(R.drawable.ic_status_error), contentDescription = null) },
                            modifier = Modifier.testTag("maintenance:reason"),
                        )
                    }
                    item {
                        ListItem(
                            headlineContent = { Text(stringResource(R.string.action_export_diagnostics)) },
                            supportingContent = if (state.exported && state.exportError == null) {
                                { Text(stringResource(R.string.diagnostics_exported)) }
                            } else {
                                null
                            },
                            leadingContent = { Icon(painterResource(R.drawable.ic_download), contentDescription = null) },
                            trailingContent = { if (state.exporting) RefreshIndicator("maintenance:export") },
                            modifier = Modifier
                                .clickable(enabled = !state.exporting, onClick = export)
                                .testTag("maintenance:export"),
                        )
                    }
                    state.exportError?.let { reason ->
                        item { RouteError("maintenance:export", retry = export, reason = reason) }
                    }
                    if (maintenance.resetAvailable) {
                        item {
                            ListItem(
                                headlineContent = { Text(stringResource(R.string.data_reset_runtime_data)) },
                                trailingContent = { if (state.resetting) RefreshIndicator("maintenance:reset") },
                                modifier = Modifier
                                    .clickable(enabled = !state.resetting, onClick = viewModel::requestReset)
                                    .testTag("maintenance:reset"),
                            )
                        }
                    }
                    state.resetError?.let { reason ->
                        item { RouteError("maintenance:action", retry = null, reason = reason) }
                    }
                }
            }
        }
    }
    RuntimeResetDialog(state.confirming, viewModel)
}

@Composable
private fun RuntimeResetDialog(confirming: Boolean, viewModel: MaintenanceViewModel) {
    if (!confirming) return
    AlertDialog(
        onDismissRequest = viewModel::dismissReset,
        title = { Text(stringResource(R.string.dialog_reset_runtime_title)) },
        text = { Text(stringResource(R.string.dialog_reset_runtime_body)) },
        confirmButton = {
            TextButton(onClick = viewModel::confirmReset, modifier = Modifier.testTag("maintenance:reset:confirm")) {
                Text(stringResource(R.string.action_confirm))
            }
        },
        dismissButton = {
            TextButton(onClick = viewModel::dismissReset, modifier = Modifier.testTag("maintenance:reset:cancel")) {
                Text(stringResource(R.string.action_cancel))
            }
        },
    )
}

/** S-UI-017 MaintenanceRecovery reason: cleanup uncertainty first, then the blocker's own reason. */
@StringRes
internal fun reason(maintenance: MaintenanceState): Int = when {
    !maintenance.cleanupVerified -> R.string.reason_cleanup_unverified
    maintenance.blocker == MaintenanceBlocker.StoreCorrupt -> R.string.reason_store_unavailable
    else -> R.string.reason_runtime_unavailable
}

