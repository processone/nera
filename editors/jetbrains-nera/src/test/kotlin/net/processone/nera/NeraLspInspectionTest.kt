package net.processone.nera

import com.intellij.codeInspection.InspectionManager
import com.intellij.codeInspection.ProblemDescriptor
import com.intellij.codeInspection.ProblemHighlightType
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.util.TextRange
import com.intellij.testFramework.fixtures.BasePlatformTestCase

class NeraLspInspectionTest : BasePlatformTestCase() {
    // NERA-673: Nera emits an unused macro, an unused variable and an undefined function for this file.
    private val source = """
        -module(warning_preview).
        -export([preview/1, fail/0]).
        -define(SPARE, 0).

        preview(primary) ->
            Unused = 200,
            200;
        preview(primary) -> 503;
        preview(_) -> 400.

        fail() -> missing().
    """.trimIndent()

    private val warning = entry("-define(SPARE, 0).", "macro 'SPARE' is unused", HighlightSeverity.WARNING)
    private val weakWarning = entry("Unused", "variable 'Unused' is unused", HighlightSeverity.WEAK_WARNING)
    private val error = entry("missing", "function 'missing/0' is undefined", HighlightSeverity.ERROR)

    fun testLiveInspectionMirrorsOnlyErrorsAndBatchKeepsWarnings() {
        val file = myFixture.addFileToProject("warning_preview.erl", source)
        commit(file.virtualFile.url, warning, weakWarning, error)
        val inspection = NeraLspInspection()
        val manager = InspectionManager.getInstance(project)

        val live = inspection.checkFile(file, manager, isOnTheFly = true).orEmpty().toList()
        val batch = inspection.checkFile(file, manager, isOnTheFly = false).orEmpty().toList()
        assertSize(1, live)
        assertProblem(live.single(), error, ProblemHighlightType.ERROR)
        assertSize(3, batch)
        assertProblem(batch[0], warning, ProblemHighlightType.WARNING)
        assertProblem(batch[1], weakWarning, ProblemHighlightType.WEAK_WARNING)
        assertProblem(batch[2], error, ProblemHighlightType.ERROR)
    }

    fun testOnlyChangesToCachedLiveErrorsRequestRestart() {
        val url = myFixture.addFileToProject("restart/warning_preview.erl", source).virtualFile.url

        assertFalse("Warnings alone are handled by native annotations", commit(url, warning, weakWarning))
        assertTrue("Adding a live error changes inspection results", commit(url, warning, weakWarning, error))
        assertFalse("Removing only a warning leaves live inspection results intact", commit(url, warning, error))
        assertTrue("The last mirrored error must be removed", commit(url, warning))
    }

    private fun entry(span: String, message: String, severity: HighlightSeverity): NeraLspDiagnosticCache.Entry {
        val range = TextRange.from(source.indexOf(span), span.length)
        return NeraLspDiagnosticCache.Entry(range.startOffset, range.endOffset, severity, message, message)
    }

    private fun commit(url: String, vararg entries: NeraLspDiagnosticCache.Entry): Boolean {
        val cache = project.getService(NeraLspDiagnosticCache::class.java)
        cache.startBatch(url)
        entries.forEach { cache.add(url, it) }
        return cache.commitBatch(url)
    }

    private fun assertProblem(
        descriptor: ProblemDescriptor,
        entry: NeraLspDiagnosticCache.Entry,
        type: ProblemHighlightType,
    ) {
        assertEquals(entry.message, descriptor.descriptionTemplate)
        assertEquals(TextRange(entry.startOffset, entry.endOffset), descriptor.textRangeInElement)
        assertEquals(type, descriptor.highlightType)
    }
}
