package net.processone.nera

import com.intellij.codeInsight.daemon.impl.AnnotationHolderImpl
import com.intellij.codeInsight.daemon.impl.HighlightInfo
import com.intellij.codeInspection.InspectionManager
import com.intellij.codeInspection.ProblemHighlightType
import com.intellij.lang.annotation.AnnotationSession
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.editor.colors.CodeInsightColors
import com.intellij.openapi.editor.colors.EditorColorsManager
import com.intellij.openapi.editor.colors.impl.EditorColorsSchemeImpl
import com.intellij.openapi.util.TextRange
import com.intellij.platform.lsp.api.customization.LspDiagnosticsSupport
import com.intellij.psi.PsiFile
import com.intellij.testFramework.PlatformTestUtil
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import org.eclipse.lsp4j.Diagnostic
import org.eclipse.lsp4j.DiagnosticSeverity
import org.eclipse.lsp4j.DiagnosticTag
import org.eclipse.lsp4j.Position
import org.eclipse.lsp4j.Range
import java.awt.Color

class NeraLspWarningHighlightTest : BasePlatformTestCase() {
    fun testUnusedBindingKeepsOneStyledLiveWarningAndAWeakBatchWarning() {
        // NERA-673: retain live warning severity and both editor cues on one marker.
        val binding = "Unused"
        val source = """
            -module(unused_warning_presentation).
            -export([preview/0]).
            preview() ->
                $binding = 200,
                ok.
        """.trimIndent()
        val file = myFixture.configureByText("unused_warning_presentation.erl", source)
        val range = TextRange.from(source.indexOf(binding), binding.length)
        val message = "variable '$binding' is unused"
        val scheme = EditorColorsManager.getInstance().globalScheme
        val warningStyle = scheme.getAttributes(CodeInsightColors.WEAK_WARNING_ATTRIBUTES)
        val unusedKey = CodeInsightColors.NOT_USED_ELEMENT_ATTRIBUTES
        val unusedStyle = scheme.getAttributes(unusedKey)
        val customUnusedStyle = unusedStyle.clone().apply {
            effectType = warningStyle.effectType
            effectColor = Color(0xD16969)
        }
        scheme.setAttributes(unusedKey, customUnusedStyle)
        val warning = try {
            annotate(file, range, "unused_variable", message, listOf(DiagnosticTag.Unnecessary))
        } finally {
            scheme.setAttributes(unusedKey, unusedStyle)
        }
        assertEquals(HighlightSeverity.WARNING, warning.severity)
        assertEquals(range, TextRange(warning.startOffset, warning.endOffset))
        assertEquals(message, warning.description)
        assertTrue(warning.toolTip.orEmpty().contains("[unused_variable]</b> $message"))
        assertNotNull("The theme's warning style has a visible underline", warningStyle.effectColor)
        val rendered = warning.getTextAttributes(file, myFixture.editor.colorsScheme)
        assertEquals("The unused-symbol style must not replace the warning underline", warningStyle.effectColor, rendered?.effectColor)
        assertEquals(warningStyle.effectType, rendered?.effectType)

        assertNotNull("The theme supplies a distinct foreground for unused text", unusedStyle.foregroundColor)
        assertEquals(unusedStyle.foregroundColor, rendered?.foregroundColor)

        PlatformTestUtil.dispatchAllInvocationEventsInIdeEventQueue()
        val batch = NeraLspInspection().checkFile(file, InspectionManager.getInstance(project), isOnTheFly = false).orEmpty().toList()
        assertSize(1, batch)
        assertEquals(message, batch.single().descriptionTemplate)
        assertEquals(range, batch.single().textRangeInElement)
        assertEquals(ProblemHighlightType.WEAK_WARNING, batch.single().highlightType)
    }

    fun testShadowedBindingKeepsTheEditorSchemeOnOneWarning() {
        // NERA-673: keep the editor's appearance when restoring live rows for shadowing diagnostics.
        val source = """
            -module(shadowed_warning_presentation).
            -export([preview/1]).
            preview(Code) -> (fun(Code) -> Code end)(Code).
        """.trimIndent()
        val file = myFixture.configureByText("shadowed_warning_presentation.erl", source)
        val range = TextRange.from(source.indexOf("fun(Code)") + "fun(".length, "Code".length)
        val message = "variable 'Code' in fun clause shadows outer variable"
        val warning = annotate(file, range, "shadowed_variable", message)
        val key = CodeInsightColors.WEAK_WARNING_ATTRIBUTES
        val editorScheme = EditorColorsSchemeImpl(myFixture.editor.colorsScheme)
        val editorUnderline = Color(0x5FAEB8)
        editorScheme.setAttributes(key, editorScheme.getAttributes(key).clone().apply { effectColor = editorUnderline })

        assertEquals(HighlightSeverity.WARNING, warning.severity)
        assertEquals(range, TextRange(warning.startOffset, warning.endOffset))
        assertEquals(message, warning.description)
        assertTrue(warning.toolTip.orEmpty().contains("[shadowed_variable]</b> $message"))
        assertEquals(editorUnderline, warning.getTextAttributes(file, editorScheme)?.effectColor)
    }

    @Suppress("DEPRECATION")
    private fun annotate(
        file: PsiFile,
        range: TextRange,
        code: String,
        message: String,
        tags: List<DiagnosticTag> = emptyList(),
    ): HighlightInfo {
        val document = myFixture.editor.document
        val line = document.getLineNumber(range.startOffset)
        val column = range.startOffset - document.getLineStartOffset(line)
        val diagnostic = Diagnostic(
            Range(Position(line, column), Position(line, column + range.length)), message, DiagnosticSeverity.Warning, "nera",
        )
        diagnostic.setCode(code)
        diagnostic.tags = tags
        val holder = AnnotationHolderImpl(AnnotationSession(file), false)
        val diagnostics = NeraLspServerDescriptor(project).lspCustomization.diagnosticsCustomizer as LspDiagnosticsSupport
        holder.runAnnotatorWithContext(file) { _, annotations ->
            diagnostics.createAnnotation(annotations, diagnostic, range, emptyList())
        }
        assertSize(1, holder)
        return HighlightInfo.fromAnnotation(holder.single(), document)
    }
}
