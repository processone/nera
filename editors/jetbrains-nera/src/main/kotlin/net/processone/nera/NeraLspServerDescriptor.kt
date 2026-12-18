package net.processone.nera

import com.intellij.codeInsight.daemon.DaemonCodeAnalyzer
import com.intellij.codeInsight.intention.IntentionAction
import com.intellij.codeInspection.ProblemHighlightType
import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.lang.annotation.AnnotationBuilder
import com.intellij.lang.annotation.AnnotationHolder
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.editor.DefaultLanguageHighlighterColors
import com.intellij.openapi.editor.colors.CodeInsightColors
import com.intellij.openapi.editor.colors.EditorColorsManager
import com.intellij.openapi.editor.colors.TextAttributesKey
import com.intellij.openapi.editor.markup.TextAttributes
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.TextRange
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.platform.lsp.api.ProjectWideLspServerDescriptor
import com.intellij.platform.lsp.api.customization.LspCompletionCustomizer
import com.intellij.platform.lsp.api.customization.LspCompletionSupport
import com.intellij.platform.lsp.api.customization.LspCustomization
import com.intellij.platform.lsp.api.customization.LspDiagnosticsCustomizer
import com.intellij.platform.lsp.api.customization.LspDiagnosticsSupport
import com.intellij.platform.lsp.api.customization.LspFormattingCustomizer
import com.intellij.platform.lsp.api.customization.LspFormattingSupport
import com.intellij.platform.lsp.api.customization.LspSemanticTokensCustomizer
import com.intellij.platform.lsp.api.customization.LspSemanticTokensSupport
import com.intellij.problems.WolfTheProblemSolver
import com.intellij.psi.PsiManager
import org.eclipse.lsp4j.Diagnostic
import org.eclipse.lsp4j.DiagnosticSeverity
import org.eclipse.lsp4j.DiagnosticTag
import java.lang.ref.WeakReference
import java.util.concurrent.ConcurrentHashMap

class NeraLspServerDescriptor(project: Project) : ProjectWideLspServerDescriptor(project, "Nera") {

    override val lspCustomization: LspCustomization = object : LspCustomization() {
        override val formattingCustomizer: LspFormattingCustomizer = object : LspFormattingSupport() {
            override fun shouldFormatThisFileExclusivelyByServer(
                file: VirtualFile,
                ideCanFormatThisFileItself: Boolean,
                serverExplicitlyWantsToFormatThisFile: Boolean
            ): Boolean = true
        }

        override val completionCustomizer: LspCompletionCustomizer = object : LspCompletionSupport() {
            override fun isTriggerCharacterRespected(c: Char): Boolean {
                // In Erlang, "." is a statement terminator, not a member access operator
                if (c == '.') return false
                return super.isTriggerCharacterRespected(c)
            }
        }

        override val diagnosticsCustomizer: LspDiagnosticsCustomizer = object : LspDiagnosticsSupport() {
            // An annotation session is the batch boundary for a file.
            private var lastSession: WeakReference<Any>? = null

            /** Files with a pending invokeLater restart check (deduplication). */
            private val pendingFiles: MutableSet<String> = ConcurrentHashMap.newKeySet()

            override fun getHighlightSeverity(diagnostic: Diagnostic): HighlightSeverity = when (diagnostic.severity) {
                DiagnosticSeverity.Error -> HighlightSeverity.ERROR
                DiagnosticSeverity.Information, DiagnosticSeverity.Hint -> HighlightSeverity.INFORMATION
                else -> HighlightSeverity.WARNING
            }

            private fun usesWeakWarningStyle(diagnostic: Diagnostic): Boolean =
                when (diagnostic.code?.get()?.toString()) {
                    "unused_variable", "unused_function", "shadowed_variable" -> true
                    else -> false
                }

            private fun isUnusedWarning(diagnostic: Diagnostic): Boolean =
                diagnostic.severity == DiagnosticSeverity.Warning &&
                    diagnostic.tags?.contains(DiagnosticTag.Unnecessary) == true

            override fun getSpecialHighlightType(diagnostic: Diagnostic): ProblemHighlightType? =
                if (isUnusedWarning(diagnostic)) null else super.getSpecialHighlightType(diagnostic)

            private fun warningAttributes(diagnostic: Diagnostic): TextAttributes? {
                if (diagnostic.severity != DiagnosticSeverity.Warning) return null
                val unused = isUnusedWarning(diagnostic)
                val weakStyle = usesWeakWarningStyle(diagnostic)
                if (!unused && !weakStyle) return null

                // Keep the weaker appearance without lowering the severity used by Problems → File.
                val scheme = EditorColorsManager.getInstance().globalScheme
                val key = if (weakStyle) CodeInsightColors.WEAK_WARNING_ATTRIBUTES else CodeInsightColors.WARNINGS_ATTRIBUTES
                val style = scheme.getAttributes(key) ?: return null
                if (!unused) return style

                val dimForeground = scheme.getAttributes(CodeInsightColors.NOT_USED_ELEMENT_ATTRIBUTES)?.foregroundColor
                    ?: return style
                // An unused-symbol effect can overwrite the warning underline; borrow only its foreground.
                return style.clone().apply { foregroundColor = dimForeground }
            }

            override fun getTooltip(diagnostic: Diagnostic): String {
                val code = diagnostic.code?.get()?.toString()
                val prefix = if (code != null) "<b>[$code]</b> " else ""
                // Nera puts label and hint on separate lines in the message
                val html = diagnostic.message
                    .replace("&", "&amp;")
                    .replace("<", "&lt;")
                    .replace(">", "&gt;")
                    .replace("\n", "<br>")
                return "$prefix$html"
            }

            override fun createAnnotation(
                holder: AnnotationHolder,
                diagnostic: Diagnostic,
                textRange: TextRange,
                quickFixes: List<IntentionAction>,
            ) {
                // A separate styling highlight can lose to an overlapping semantic token.
                val attributes = warningAttributes(diagnostic)
                val styledHolder = if (attributes != null) {
                    object : AnnotationHolder by holder {
                        override fun newAnnotation(severity: HighlightSeverity, message: String): AnnotationBuilder =
                            holder.newAnnotation(severity, message).enforcedTextAttributes(attributes)
                    }
                } else {
                    holder
                }
                super.createAnnotation(styledHolder, diagnostic, textRange, quickFixes)

                // Keep the full batch for Inspect Code and file problem tracking.
                val file = holder.currentAnnotationSession.file
                val fileUrl = file.virtualFile?.url ?: return
                val cache = project.getService(NeraLspDiagnosticCache::class.java)

                // Detect a new annotation session (= new file batch) and
                // start a new pending batch.  The live store is untouched
                // so NeraLspInspection always sees a complete previous batch.
                val session = holder.currentAnnotationSession
                if (lastSession?.get() !== session) {
                    cache.startBatch(fileUrl)
                    lastSession = WeakReference(session)
                }

                val liveSeverity = getHighlightSeverity(diagnostic)
                val inspectionSeverity = if (liveSeverity == HighlightSeverity.WARNING && usesWeakWarningStyle(diagnostic)) {
                    HighlightSeverity.WEAK_WARNING
                } else {
                    liveSeverity
                }
                cache.add(
                    fileUrl,
                    NeraLspDiagnosticCache.Entry(
                        startOffset = textRange.startOffset,
                        endOffset   = textRange.endOffset,
                        severity    = inspectionSeverity,
                        message     = diagnostic.message,
                        tooltip     = getTooltip(diagnostic),
                    ),
                )

                // Defer publication until the annotation batch is ready. Restart only when
                // the errors mirrored by the live inspection change, including their removal.
                val virtualFile = file.virtualFile ?: return
                if (pendingFiles.add(fileUrl)) {
                    ApplicationManager.getApplication().invokeLater {
                        pendingFiles.remove(fileUrl)
                        if (project.isDisposed) return@invokeLater

                        if (cache.commitBatch(fileUrl)) {
                            val psiFile = PsiManager.getInstance(project).findFile(virtualFile)
                            if (psiFile != null) {
                                DaemonCodeAnalyzer.getInstance(project).restart(psiFile)
                            }
                        }

                        // Report to WolfTheProblemSolver so files with problems
                        // are highlighted in the Project View and tracked in
                        // "Project Errors".  Wolf requires a background thread.
                        val entries = cache.get(fileUrl)
                        val source = this
                        ApplicationManager.getApplication().executeOnPooledThread {
                            if (project.isDisposed) return@executeOnPooledThread
                            val wolf = WolfTheProblemSolver.getInstance(project)
                            if (!entries.isNullOrEmpty()) {
                                wolf.reportProblemsFromExternalSource(virtualFile, source)
                            } else {
                                wolf.clearProblemsFromExternalSource(virtualFile, source)
                            }
                        }
                    }
                }
            }
        }

        override val semanticTokensCustomizer: LspSemanticTokensCustomizer = object : LspSemanticTokensSupport() {
            override fun shouldAskServerForSemanticTokens(psiFile: com.intellij.psi.PsiFile): Boolean = true

            override fun getTextAttributesKey(tokenType: String, modifiers: List<String>): TextAttributesKey? {
                return when (tokenType) {
                    // Function names — custom key with explicit blue color via colorSchemes/*.xml
                    "function" -> ErlangSyntaxHighlighter.FUNCTION_KEY
                    // Erlang macros (?MODULE, ?MY_MACRO) — use CONSTANT for a distinct color
                    "macro" -> DefaultLanguageHighlighterColors.CONSTANT
                    // Record field names — use INSTANCE_FIELD for property-like rendering
                    "property" -> DefaultLanguageHighlighterColors.INSTANCE_FIELD
                    // Module names in remote calls (io:format) — use CLASS_NAME instead of plain IDENTIFIER
                    "namespace" -> DefaultLanguageHighlighterColors.CLASS_NAME
                    // Type names in -spec, -type, -opaque, -callback — custom key with teal/cyan color
                    "type" -> ErlangSyntaxHighlighter.TYPE_KEY
                    // Variables — distinguish fresh bindings from bound variables (used for matching)
                    "variable" -> if ("definition" in modifiers) {
                        ErlangSyntaxHighlighter.VARIABLE_KEY
                    } else {
                        ErlangSyntaxHighlighter.BOUND_VARIABLE_KEY
                    }
                    else -> super.getTextAttributesKey(tokenType, modifiers)
                }
            }
        }
    }

    override fun isSupportedFile(file: VirtualFile): Boolean {
        return file.extension in setOf("erl", "hrl", "xrl", "yrl", "escript", "app") ||
               file.name.endsWith(".app.src")
    }

    override fun createCommandLine(): GeneralCommandLine {
        val configured = NeraSettings.getInstance().neraPath
        val binary = configured.ifBlank { System.getenv("NERA_PATH") ?: "nera" }
        val cmd = GeneralCommandLine(binary, "lsp", "--transport", "stdio")
        project.basePath?.let { cmd.withWorkDirectory(it) }
        return cmd
    }
}
