package net.processone.nera

import com.intellij.codeInsight.daemon.impl.AnnotationHolderImpl
import com.intellij.codeInsight.daemon.impl.HighlightInfo
import com.intellij.lang.annotation.AnnotationSession
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.editor.colors.CodeInsightColors
import com.intellij.openapi.util.TextRange
import com.intellij.platform.lsp.api.customization.LspDiagnosticsSupport
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import org.eclipse.lsp4j.Diagnostic
import org.eclipse.lsp4j.DiagnosticSeverity
import org.eclipse.lsp4j.DiagnosticTag
import org.eclipse.lsp4j.Position
import org.eclipse.lsp4j.Range

class NeraLspWarningHighlightTest : BasePlatformTestCase() {
    @Suppress("DEPRECATION")
    fun testUnusedBindingKeepsUnderlineAndDimmingWithOneWarning() {
        // NERA-673: preserve both editor cues without a second Problems row or tooltip.
        val binding = "Unused"
        val source = """
            -module(unused_warning_presentation).
            -export([preview/0]).
            preview() ->
                $binding = 200,
                ok.
        """.trimIndent()
        val file = myFixture.configureByText("unused_warning_presentation.erl", source)
        val document = myFixture.editor.document
        val range = TextRange.from(source.indexOf(binding), binding.length)
        val line = document.getLineNumber(range.startOffset)
        val column = range.startOffset - document.getLineStartOffset(line)
        val message = "variable '$binding' is unused"
        val diagnostic = Diagnostic(
            Range(Position(line, column), Position(line, column + binding.length)), message, DiagnosticSeverity.Warning, "nera",
        )
        diagnostic.setCode("unused_variable")
        diagnostic.tags = listOf(DiagnosticTag.Unnecessary)
        val holder = AnnotationHolderImpl(AnnotationSession(file), false)
        val diagnostics = NeraLspServerDescriptor(project).lspCustomization.diagnosticsCustomizer as LspDiagnosticsSupport
        holder.runAnnotatorWithContext(file) { _, annotations ->
            diagnostics.createAnnotation(annotations, diagnostic, range, emptyList())
        }

        assertSize(1, holder)
        val warning = HighlightInfo.fromAnnotation(holder.single(), document)
        assertEquals(HighlightSeverity.WEAK_WARNING, warning.severity)
        assertEquals(range, TextRange(warning.startOffset, warning.endOffset))
        assertEquals(message, warning.description)
        assertTrue(warning.toolTip.orEmpty().contains("[unused_variable]</b> $message"))
        val scheme = myFixture.editor.colorsScheme
        val warningStyle = scheme.getAttributes(CodeInsightColors.WEAK_WARNING_ATTRIBUTES)
        assertNotNull("The theme's warning style has a visible underline", warningStyle.effectColor)
        val rendered = warning.getTextAttributes(file, scheme)
        assertEquals(warningStyle.effectColor, rendered?.effectColor)
        assertEquals(warningStyle.effectType, rendered?.effectType)

        val unusedStyle = scheme.getAttributes(CodeInsightColors.NOT_USED_ELEMENT_ATTRIBUTES)
        assertNotNull("The theme supplies a distinct foreground for unused text", unusedStyle.foregroundColor)
        assertEquals(unusedStyle.foregroundColor, rendered?.foregroundColor)
    }
}
