package com.harnessgeek.ui

import com.harnessgeek.ui.client.ClientState
import com.harnessgeek.ui.client.RuntimeSnapshot
import com.harnessgeek.ui.client.resolveContextRefresh
import org.junit.Assert.assertEquals
import org.junit.Test

class RuntimeSnapshotTest {
    @Test
    fun readsCurrentStatus() {
        val reply = """{"outcome":"success","result":{"version":1001,"sdk_int":37,"host_generation":3}}"""
        assertEquals(
            ClientState.Available(RuntimeSnapshot(version = 1001, sdkInt = 37, hostGeneration = 3)),
            resolveContextRefresh(reply.encodeToByteArray()),
        )
    }

    @Test
    fun distinguishesDaemonRefusalsFromInvalidOrMissingReplies() {
        val failure = """{"outcome":"error","error":{"code":"IO_ERROR"}}"""
        val incomplete = """{"outcome":"success","result":{"version":1001,"sdk_int":37}}"""
        assertEquals(ClientState.Unavailable("STORE_UNAVAILABLE"), resolveContextRefresh(failure.encodeToByteArray()))
        assertEquals(ClientState.Unavailable("PROTOCOL_MISMATCH"), resolveContextRefresh(incomplete.encodeToByteArray()))
        assertEquals(ClientState.Unavailable("RUNTIME_UNAVAILABLE"), resolveContextRefresh(null))
    }
}
