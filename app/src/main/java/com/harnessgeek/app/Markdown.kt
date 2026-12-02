package com.harnessgeek.app

/**
 * The Markdown subset model replies use: headings, paragraphs, fenced code, quotes, lists, rules
 * and tables (shown as written), with inline code, bold, italic, strikethrough and links. Anything
 * else stays as its source text, so nothing the model wrote is lost.
 */
object Markdown {
    sealed interface Block {
        data class Heading(val level: Int, val text: List<Span>) : Block
        data class Paragraph(val text: List<Span>) : Block
        data class Code(val language: String, val text: String) : Block
        data class Quote(val text: List<Span>) : Block
        data class Item(val marker: String, val depth: Int, val text: List<Span>) : Block
        /** A pipe table: its header cells, then each row's cells, as written. */
        data class Table(val header: List<String>, val rows: List<List<String>>) : Block
        data object Rule : Block
    }

    enum class Style { Plain, Code, Bold, Italic, Strike }

    data class Span(val text: String, val styles: Set<Style> = emptySet(), val url: String? = null)

    fun parse(source: String): List<Block> {
        val lines = source.replace("\r\n", "\n").split('\n')
        val blocks = ArrayList<Block>()
        val paragraph = ArrayList<String>()
        fun flush() {
            if (paragraph.isNotEmpty()) blocks += Block.Paragraph(inline(paragraph.joinToString("\n")))
            paragraph.clear()
        }
        var index = 0
        while (index < lines.size) {
            val line = lines[index]
            val trimmed = line.trimStart()
            val fence = FENCE.matchEntire(trimmed)
            when {
                fence != null -> {
                    flush()
                    val marker = fence.groupValues[1]
                    val body = ArrayList<String>()
                    index++
                    // An unclosed fence runs to the end, as it does while a reply is streaming.
                    while (index < lines.size && !closes(lines[index], marker)) body += lines[index++]
                    blocks += Block.Code(fence.groupValues[2].trim(), body.joinToString("\n"))
                }
                trimmed.isEmpty() -> flush()
                HEADING.matches(trimmed) -> {
                    flush()
                    val match = HEADING.matchEntire(trimmed)!!
                    blocks += Block.Heading(match.groupValues[1].length, inline(match.groupValues[2].trim()))
                }
                RULE.matches(trimmed) -> {
                    flush()
                    blocks += Block.Rule
                }
                trimmed.startsWith(">") -> {
                    flush()
                    val quoted = ArrayList<String>()
                    while (index < lines.size && lines[index].trimStart().startsWith(">")) {
                        quoted += lines[index++].trimStart().removePrefix(">").removePrefix(" ")
                    }
                    blocks += Block.Quote(inline(quoted.joinToString("\n")))
                    continue
                }
                trimmed.startsWith("|") -> {
                    flush()
                    val rows = ArrayList<List<String>>()
                    while (index < lines.size && lines[index].trimStart().startsWith("|")) {
                        val row = lines[index++].trim()
                        if (!TABLE_RULE.matches(row)) rows += cells(row)
                    }
                    if (rows.isNotEmpty()) blocks += Block.Table(rows.first(), rows.drop(1))
                    continue
                }
                ITEM.matches(line) -> {
                    flush()
                    val match = ITEM.matchEntire(line)!!
                    val marker = match.groupValues[2].let { if (it.last().isDigit() || it.endsWith(".") || it.endsWith(")")) it else "•" }
                    blocks += Block.Item(marker, match.groupValues[1].length / 2, inline(match.groupValues[3]))
                }
                else -> paragraph += line
            }
            index++
        }
        flush()
        return blocks
    }

    /**
     * A table row's cells, split at pipes that are not escaped (GFM tables): `\|` stays in its
     * cell, where the inline parser shows it as a pipe.
     */
    private fun cells(row: String): List<String> {
        val cells = ArrayList<String>()
        val cell = StringBuilder()
        var index = if (row.startsWith("|")) 1 else 0
        val end = if (row.length > index && row.endsWith("|") && !row.endsWith("\\|")) row.length - 1 else row.length
        while (index < end) {
            val c = row[index]
            when {
                c == '\\' && index + 1 < end -> {
                    cell.append(c).append(row[index + 1])
                    index += 2
                    continue
                }
                c == '|' -> {
                    cells += cell.toString().trim()
                    cell.clear()
                }
                else -> cell.append(c)
            }
            index++
        }
        cells += cell.toString().trim()
        return cells
    }

    /**
     * Whether [line] closes a fence opened with [marker]: the same character, at least as many,
     * and nothing after them but spaces (CommonMark 0.31.2, fenced code blocks). A code line
     * that starts with the marker and goes on is code.
     */
    private fun closes(line: String, marker: String): Boolean {
        val trimmed = line.trimStart()
        val run = trimmed.takeWhile { it == marker[0] }.length
        return run >= marker.length && trimmed.substring(run).isBlank()
    }

    fun inline(text: String): List<Span> {
        val spans = ArrayList<Span>()
        val plain = StringBuilder()
        fun emit(span: Span) {
            if (plain.isNotEmpty()) spans += Span(plain.toString())
            plain.clear()
            spans += span
        }
        var index = 0
        while (index < text.length) {
            // Only a marker character can open a span: plain text is copied without a regex
            // attempt or a copy of the rest, so a long reply parses in linear time.
            val marker = text[index] in MARKERS
            val code = if (marker) CODE.matchAt(text, index) else null
            val link = if (marker) LINK.matchAt(text, index) else null
            val strong = if (marker) STRONG.matchAt(text, index) else null
            val strike = if (marker) STRIKE.matchAt(text, index) else null
            val emphasis = if (marker) EMPHASIS.matchAt(text, index) else null
            when {
                code != null -> {
                    emit(Span(code.groupValues[1], setOf(Style.Code)))
                    index += code.value.length
                }
                link != null -> {
                    inline(link.groupValues[1]).forEach { emit(it.copy(url = link.groupValues[2])) }
                    index += link.value.length
                }
                strong != null -> {
                    val content = strong.groupValues[2]
                    inline(content).forEach { emit(it.copy(styles = it.styles + Style.Bold)) }
                    index += strong.value.length
                }
                strike != null -> {
                    inline(strike.groupValues[1]).forEach { emit(it.copy(styles = it.styles + Style.Strike)) }
                    index += strike.value.length
                }
                emphasis != null && (index == 0 || !text[index - 1].isLetterOrDigit()) -> {
                    inline(emphasis.groupValues[2]).forEach { emit(it.copy(styles = it.styles + Style.Italic)) }
                    index += emphasis.value.length
                }
                text[index] == '\\' && index + 1 < text.length && text[index + 1] in ESCAPABLE -> {
                    plain.append(text[index + 1])
                    index += 2
                }
                else -> {
                    plain.append(text[index])
                    index++
                }
            }
        }
        if (plain.isNotEmpty()) spans += Span(plain.toString())
        return spans
    }

    private val TABLE_RULE = Regex("""\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?""")
    private val FENCE = Regex("""(`{3,}|~{3,})(.*)""")
    private val HEADING = Regex("""(#{1,6})\s+(.*)""")
    private val RULE = Regex("""(-{3,}|\*{3,}|_{3,})""")
    private val ITEM = Regex("""( *)([-*+]|\d{1,3}[.)])\s+(.*)""")
    private val CODE = Regex("""`([^`\n]+)`""")
    private val LINK = Regex("""\[([^\]\n]+)]\((https?://[^)\s]+)\)""")
    private val STRONG = Regex("""(\*\*|__)(?=\S)(.+?)(?<=\S)\1""")
    private val STRIKE = Regex("""~~(?=\S)(.+?)(?<=\S)~~""")
    private val EMPHASIS = Regex("""([*_])(?=\S)([^*_\n]+?)(?<=\S)\1(?![\p{L}\p{N}])""")
    private const val MARKERS = "`[*_~"
    private const val ESCAPABLE ="\\`*_{}[]()#+-.!|~>"
}
