package com.harnessgeek.app

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionNotificationsTest {
    @Test
    fun notification_destinations_use_canonical_session_ids() {
        assertTrue(isSessionId("00abc000-0000-4000-8000-000000000001"))
        assertFalse(isSessionId("00ABC000-0000-4000-8000-000000000001"))
        assertFalse(isSessionId("00abc000-0000-1000-8000-000000000001"))
        assertFalse(isSessionId("00abc000-0000-4000-0000-000000000001"))
        assertFalse(isSessionId("1-0-4000-8000-1"))
    }
}
