package com.harnessgeek.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.harnessgeek.ui.client.ClientState
import com.harnessgeek.ui.common.ReasonText
import kotlinx.coroutines.delay

/** How often the gate asks the daemon again while it waits for the Runtime. */
private const val GATE_RECHECK_MILLIS = 2_000L

/**
 * Stands in for the conversation until the root backend is connected and its Runtime started:
 * without it no message can run a single tool. When it is not coming, diagnostics can be saved.
 */
@Composable
fun BackendGate(
    state: RootUiState,
    recheck: () -> Unit,
    export: () -> Unit,
    exportError: String? = null,
    exported: Boolean = false,
) {
    LaunchedEffect(Unit) {
        while (true) {
            recheck()
            delay(GATE_RECHECK_MILLIS)
        }
    }
    val status = state.backend
    val animationsDisabled = animationsOff()
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
        Column(
            Modifier.safeDrawingPadding().padding(32.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Icon(
                painterResource(R.drawable.ic_launcher_monochrome),
                contentDescription = null,
                tint = MaterialTheme.colorScheme.primary,
                modifier = Modifier.size(96.dp),
            )
            Spacer(Modifier.height(16.dp))
            Text(
                stringResource(
                    when (status) {
                        BackendStatus.NotRunning -> R.string.gate_not_running
                        BackendStatus.Updated -> R.string.gate_updated
                        BackendStatus.Faulty -> R.string.gate_not_started
                        else -> R.string.gate_connecting
                    },
                ),
                style = MaterialTheme.typography.titleLarge,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(8.dp))
            val detail = when (status) {
                BackendStatus.NotRunning -> stringResource(R.string.gate_not_running_detail)
                BackendStatus.Updated -> stringResource(R.string.gate_updated_detail)
                BackendStatus.Faulty -> {
                    val token = state.daemon?.startFailure ?: (state.clientState as? ClientState.Unavailable)?.reason
                    if (token != null) {
                        val mapped = ReasonText.resource(token)
                        if (mapped != com.harnessgeek.ui.R.string.state_error) {
                            stringResource(mapped)
                        } else {
                            stringResource(R.string.gate_reason, token)
                        }
                    } else {
                        null
                    }
                }
                else -> null
            }
            if (detail.isNullOrEmpty() && status != BackendStatus.Faulty) {
                if (!animationsDisabled) CircularProgressIndicator(Modifier.padding(top = 8.dp))
            } else {
                Text(
                    detail?.ifEmpty { null } ?: stringResource(R.string.gate_no_reason),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
            Spacer(Modifier.height(24.dp))
            Button(onClick = recheck) { Text(stringResource(R.string.gate_retry)) }
            if (status == BackendStatus.Faulty || status == BackendStatus.NotRunning || status == BackendStatus.Updated) {
                OutlinedButton(onClick = export, modifier = Modifier.padding(top = 8.dp)) {
                    Text(stringResource(com.harnessgeek.ui.R.string.action_export_diagnostics))
                }
                if (exportError != null) {
                    Text(
                        exportError,
                        color = MaterialTheme.colorScheme.error,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.padding(top = 8.dp),
                    )
                } else if (exported) {
                    Text(
                        stringResource(com.harnessgeek.ui.R.string.diagnostics_exported),
                        color = MaterialTheme.colorScheme.primary,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.padding(top = 8.dp),
                    )
                }
            }
        }
    }
}
