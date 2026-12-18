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
import java.nio.file.Files
import java.nio.file.Path

class NeraLspWarningHighlightTest : BasePlatformTestCase() {
    @Suppress("DEPRECATION")
    fun testUnusedBindingKeepsOneVisibleWarningWithTooltip() {
        // NERA-673: the native warning must still underline the binding without the inspection copy.
        val source = Files.readString(Path.of("../../tests/branch_export_warnings.erl"))
        val file = myFixture.configureByText("branch_export_warnings.erl", source)
        val message = "variable 'UnusedPrimary' is unused"
        val diagnostic = Diagnostic(Range(Position(165, 19), Position(165, 32)), message, DiagnosticSeverity.Warning, "nera")
        diagnostic.setCode("unused_variable")
        diagnostic.tags = listOf(DiagnosticTag.Unnecessary)
        val start = myFixture.editor.document.getLineStartOffset(165)
        val range = TextRange(start + 19, start + 32)
        val holder = AnnotationHolderImpl(AnnotationSession(file), false)
        val diagnostics = NeraLspServerDescriptor(project).lspCustomization.diagnosticsCustomizer as LspDiagnosticsSupport
        holder.runAnnotatorWithContext(file) { _, annotations ->
            diagnostics.createAnnotation(annotations, diagnostic, range, emptyList())
        }

        val highlight = HighlightInfo.fromAnnotation(holder.single(), myFixture.editor.document)
        assertEquals(HighlightSeverity.WEAK_WARNING, highlight.severity)
        assertEquals(range.startOffset, highlight.startOffset)
        assertEquals(range.endOffset, highlight.endOffset)
        assertEquals(message, highlight.description)
        assertTrue(highlight.toolTip.orEmpty().contains("[unused_variable]</b> $message"))
        val scheme = myFixture.editor.colorsScheme
        val warningStyle = scheme.getAttributes(CodeInsightColors.WEAK_WARNING_ATTRIBUTES)
        val rendered = highlight.getTextAttributes(file, scheme)
        assertNotNull("The theme's warning style has a visible underline", warningStyle.effectColor)
        assertEquals(warningStyle.effectColor, rendered?.effectColor)
        assertEquals(warningStyle.effectType, rendered?.effectType)
    }
}
