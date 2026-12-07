package com.harnessgeek.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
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
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.material3.TextButton
import androidx.compose.material3.AlertDialog
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

/** How often the gate asks the daemon again while it waits for the Runtime. */
private const val GATE_RECHECK_MILLIS = 2_000L

/**
 * Stands in for the conversation until the root backend is connected and its Runtime started:
 * without it no message can run a single tool.
 */
@Composable
fun BackendGate(state: RootUiState, recheck: () -> Unit, clearStranded: () -> Unit) {
    LaunchedEffect(Unit) {
        while (true) {
            recheck()
            delay(GATE_RECHECK_MILLIS)
        }
    }
    val status = state.backend
    var confirming by remember { mutableStateOf(false) }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text(stringResource(R.string.gate_clear_stranded_title)) },
            text = { Text(pluralStringResource(R.plurals.gate_clear_stranded_detail, state.stranded, state.stranded)) },
            confirmButton = {
                TextButton(onClick = {
                    confirming = false
                    clearStranded()
                }) { Text(stringResource(R.string.gate_clear_stranded)) }
            },
            dismissButton = { TextButton(onClick = { confirming = false }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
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
                BackendStatus.Faulty -> listOfNotNull(
                    state.daemon?.startFailure?.let { stringResource(R.string.gate_reason, it) },
                    if (state.stranded > 0) stringResource(R.string.gate_stranded, state.stranded) else null,
                ).joinToString("\n")
                else -> null
            }
            if (detail.isNullOrEmpty() && status != BackendStatus.Faulty) {
                CircularProgressIndicator(Modifier.padding(top = 8.dp))
            } else {
                Text(
                    detail?.ifEmpty { null } ?: stringResource(R.string.gate_no_reason),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
            Spacer(Modifier.height(24.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (status == BackendStatus.Faulty && state.stranded > 0) {
                    Button(onClick = { confirming = true }) { Text(stringResource(R.string.gate_clear_stranded)) }
                } else {
                    Button(onClick = recheck) { Text(stringResource(R.string.gate_retry)) }
                }
            }
        }
    }
}
