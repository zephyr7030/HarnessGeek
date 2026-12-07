package com.harnessgeek.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test

class PageStringsTest {
    @Test
    fun the_app_sends_every_text_the_page_asks_for() {
        val source = File("../web/chat/src/strings.ts").readText()
        val list = source.substringAfter("export const TEXT_KEYS = [").substringBefore("] as const")
        val pageKeys = Regex(""""(\w+)"""").findAll(list).map { it.groupValues[1] }.toSet()
        assertEquals(pageKeys, PAGE_TEXTS.keys)
    }
}
