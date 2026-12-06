package com.harnessgeek.app

import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Test

class FailureTextTest {
    @Test
    fun daemonRefusalShowsItsReasonAndPeerDetail() {
        assertEquals("no such model\nHTTP 404", failureText(LinkRefusal("NOT_FOUND", "no such model", "HTTP 404")))
        assertEquals("NOT_FOUND", failureText(LinkRefusal("NOT_FOUND", "")))
    }

    @Test
    fun otherFailuresShowTheirMessageOrType() {
        assertEquals("disk full", failureText(IOException("disk full")))
        assertEquals("java.io.IOException", failureText(IOException()))
    }
}