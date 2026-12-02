package com.harnessgeek.app

import com.harnessgeek.app.Markdown.Block
import com.harnessgeek.app.Markdown.Span
import com.harnessgeek.app.Markdown.Style
import org.junit.Assert.assertEquals
import org.junit.Test

class MarkdownTest {
    @Test
    fun blocks_are_recognised() {
        val blocks = Markdown.parse(
            """
            # Title
            First line
            second line

            - one
              - nested
            1. first

            ```sh
            echo hi
            ```
            > quoted
            | a | b |
            |---|---|
            | 1 | **2** |
            ---
            """.trimIndent(),
        )
        assertEquals(
            listOf(
                Block.Heading(1, listOf(Span("Title"))),
                Block.Paragraph(listOf(Span("First line\nsecond line"))),
                Block.Item("•", 0, listOf(Span("one"))),
                Block.Item("•", 1, listOf(Span("nested"))),
                Block.Item("1.", 0, listOf(Span("first"))),
                Block.Code("sh", "echo hi"),
                Block.Quote(listOf(Span("quoted"))),
                Block.Table(listOf("a", "b"), listOf(listOf("1", "**2**"))),
                Block.Rule,
            ),
            blocks,
        )
    }

    @Test
    fun a_long_plain_reply_parses_in_one_pass() {
        // Copying the rest of the text at every character made this take minutes and gigabytes.
        val text = "a".repeat(500_000) + " **b**"
        assertEquals(
            listOf(Span("a".repeat(500_000) + " "), Span("b", setOf(Style.Bold))),
            Markdown.inline(text),
        )
    }

    @Test
    fun an_unclosed_fence_runs_to_the_end_while_streaming() {
        assertEquals(listOf(Block.Code("", "partial\ncode")), Markdown.parse("```\npartial\ncode"))
    }

    @Test
    fun an_escaped_pipe_stays_in_its_cell() {
        val source = listOf("| cmd | note |", "|---|---|", "| a \\| b | c |").joinToString("\n")
        assertEquals(
            listOf(Block.Table(listOf("cmd", "note"), listOf(listOf("a \\| b", "c")))),
            Markdown.parse(source),
        )
        assertEquals(listOf(Span("a | b")), Markdown.inline("a \\| b"))
    }

    @Test
    fun a_code_line_that_starts_with_the_fence_stays_code() {
        val source = listOf("````md", "```kotlin", "val x = 1", "```", "````", "after").joinToString("\n")
        assertEquals(
            listOf(Block.Code("md", "```kotlin\nval x = 1\n```"), Block.Paragraph(listOf(Span("after")))),
            Markdown.parse(source),
        )
        val inline = listOf("```", "```not a close", "x", "```  ").joinToString("\n")
        assertEquals(listOf(Block.Code("", "```not a close\nx")), Markdown.parse(inline))
    }

    @Test
    fun inline_styles_nest_and_plain_text_survives() {
        assertEquals(
            listOf(
                Span("Run "),
                Span("ls -l", setOf(Style.Code)),
                Span(" then "),
                Span("bold ", setOf(Style.Bold)),
                Span("both", setOf(Style.Bold, Style.Italic)),
                Span(", "),
                Span("site", url = "https://example.com"),
                Span(" a_b_c 2*3*4 ~~"),
            ),
            Markdown.inline("Run `ls -l` then **bold _both_**, [site](https://example.com) a_b_c 2*3*4 ~~"),
        )
    }
}
