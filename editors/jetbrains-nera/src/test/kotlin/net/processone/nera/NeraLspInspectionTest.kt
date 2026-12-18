package net.processone.nera

import com.intellij.codeInspection.InspectionManager
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.util.TextRange
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import java.nio.file.Files
import java.nio.file.Path

class NeraLspInspectionTest : BasePlatformTestCase() {
    fun testLiveInspectionDoesNotRepeatNeraWarning() {
        // NERA-673: Nera emits one warning for this binding, but Problems showed two rows.
        val source = Files.readString(Path.of("../../tests/branch_export_warnings.erl"))
        val file = myFixture.addFileToProject("branch_export_warnings.erl", source)
        val binding = "UnusedPrimary"
        val start = source.indexOf(binding)
        val range = TextRange(start, start + binding.length)
        val message = "variable '$binding' is unused"
        val url = file.virtualFile.url
        val cache = project.getService(NeraLspDiagnosticCache::class.java)
        cache.startBatch(url)
        cache.add(url, NeraLspDiagnosticCache.Entry(
            range.startOffset, range.endOffset, HighlightSeverity.WEAK_WARNING, message, "[unused_variable] $message",
        ))
        cache.commitBatch(url)

        val inspection = NeraLspInspection()
        val manager = InspectionManager.getInstance(project)
        val batchProblem = inspection.checkFile(file, manager, false)?.single()
        assertNotNull("The existing batch inspection must still report the warning", batchProblem)
        assertEquals(message, batchProblem?.descriptionTemplate)
        assertEquals(range, batchProblem?.textRangeInElement)
        assertEmpty(inspection.checkFile(file, manager, true).orEmpty().toList())
    }
}
