package com.harnessgeek.ui.client

import kotlinx.coroutines.flow.StateFlow

/**
 * The one way the UI reaches the Runtime host of its edition. Every reply is the host's own JSON
 * text in the shape the product parsers read; a transport failure throws.
 */
interface RuntimeConnection {
    val state: StateFlow<ClientState>

    /** Rereads the Runtime status now. */
    fun recheck()

    suspend fun submit(envelope: ByteArray): ByteArray

    /** The S-UI-017 `{schema_version,blocker,cleanup}` reply or `{error}`. */
    suspend fun maintenanceState(): String

    /** The S-UI-017 live diagnostics snapshot. */
    suspend fun diagnosticsSnapshot(): String

    /** Returns only after a fresh Runtime instance is active or the reset failed. */
    suspend fun resetRuntimeData(): String

    suspend fun strandedExecutions(): Int

    suspend fun clearStrandedExecutions(): String
}
