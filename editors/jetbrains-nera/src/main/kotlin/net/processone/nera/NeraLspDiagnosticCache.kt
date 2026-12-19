package net.processone.nera

import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.components.Service
import com.intellij.openapi.project.Project
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList

/**
 * Keeps complete LSP batches for Inspect Code and mirrors errors for the live inspection.
 * Warnings shown live in Problems → File come from the native annotations, not this cache.
 * A pending batch is separate so an inspection never reads a partially rebuilt list.
 */
@Service(Service.Level.PROJECT)
class NeraLspDiagnosticCache(
    @Suppress("unused") private val project: Project,
) {
    /** One diagnostic entry ready for the inspection to consume. */
    data class Entry(
        val startOffset: Int,
        val endOffset: Int,
        val severity: HighlightSeverity,
        val message: String,
        val tooltip: String,
    ) {
        val isError: Boolean get() = severity >= HighlightSeverity.ERROR
    }

    /* Live store: file-url → list of diagnostics.  Read by NeraLspInspection. */
    private val store = ConcurrentHashMap<String, CopyOnWriteArrayList<Entry>>()

    /* Pending store: accumulates diagnostics during an annotation batch. */
    private val pendingStore = ConcurrentHashMap<String, CopyOnWriteArrayList<Entry>>()

    /** Begin a new pending batch for [fileUrl]. */
    fun startBatch(fileUrl: String) {
        pendingStore[fileUrl] = CopyOnWriteArrayList()
    }

    /** Append a single diagnostic to the pending batch of [fileUrl]. */
    fun add(fileUrl: String, entry: Entry) {
        pendingStore.getOrPut(fileUrl) { CopyOnWriteArrayList() }.add(entry)
    }

    /** Publish the full batch and report whether the on-the-fly inspection results changed. */
    fun commitBatch(fileUrl: String): Boolean {
        val pending = pendingStore.remove(fileUrl) ?: return false
        val previous = store.put(fileUrl, pending)
        return previous.orEmpty().filter(Entry::isError) != pending.filter(Entry::isError)
    }

    /** Return the committed diagnostics for [fileUrl], or `null`. */
    fun get(fileUrl: String): List<Entry>? = store[fileUrl]

    /** Remove all entries for [fileUrl]. */
    fun clearFile(fileUrl: String) {
        store.remove(fileUrl)
        pendingStore.remove(fileUrl)
    }
}
