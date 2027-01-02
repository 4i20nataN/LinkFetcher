package com.linkfetcher.app

import java.io.File
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.Executor
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

// O ID da interface é reutilizado na retomada. Cada execução nativa recebe
// outro ID, para que uma interrupção tardia não mate a nova tentativa.
internal class MediaJobs<P>(
    private val pool: ThreadPoolExecutor,
    private val stopPool: Executor,
    private val destroy: (String) -> Boolean
) {
    private val current = mutableMapOf<String, Job>()

    private class Gate {
        val lock = ReentrantLock()
        var users = 0
    }
    private val gates = mutableMapOf<String, Gate>()

    @Synchronized private fun release(job: Job) {
        if (current[job.id] === job) current.remove(job.id)
        releaseGate(job.id)
    }

    @Synchronized private fun acquireGate(id: String) =
        gates.getOrPut(id) { Gate() }.also { it.users++ }

    @Synchronized private fun releaseGate(id: String) {
        if (--gates.getValue(id).users == 0) gates.remove(id)
    }

    fun whileIdle(id: String, action: () -> Unit) {
        check(active(id) == null) { "Download em andamento" }
        val gate = acquireGate(id)
        try {
            gate.lock.withLock {
                check(active(id) == null) { "Download retomado" }
                action()
            }
        } finally {
            releaseGate(id)
        }
    }

    inner class Job(val id: String, val reject: (String) -> Unit) {
        lateinit var task: Runnable
        @Volatile var cancelled = false
        @Volatile var cleanup = false
        @Volatile var nativeId: String? = null
        @Volatile var progress: P? = null
        @Volatile var processing = false

        fun checkActive() = check(!cancelled) { "Operação cancelada" }

        fun <T> runNative(run: (String) -> T): T {
            val token = UUID.randomUUID().toString()
            nativeId = token
            try {
                checkActive()
                return run(token).also { checkActive() }
            } finally {
                nativeId = null
            }
        }

        // O registro terminal e a remoção são uma transição única para o poll.
        fun finish(record: () -> Unit = {}) = synchronized(this@MediaJobs) {
            checkActive()
            check(current[id] === this)
            record()
            current.remove(id)
            Unit
        }
    }

    @Synchronized fun active(id: String) = current[id]?.takeUnless { it.cancelled }

    @Synchronized fun submit(
        id: String, reject: (String) -> Unit, onStart: () -> Unit = {}, run: (Job) -> Unit
    ) {
        val previous = current[id]
        if (previous != null && !previous.cancelled) {
            reject("Operação já em andamento")
            return
        }
        // Uma retomada aguarda o processo anterior liberar o .part.
        val gate = acquireGate(id)
        val job = Job(id, reject)
        job.task = Runnable {
            try {
                gate.lock.withLock {
                    job.checkActive()
                    run(job)
                }
            } catch (e: Exception) {
                reject(if (job.cancelled) "Operação cancelada" else e.message ?: "Operação falhou")
            } finally {
                release(job)
            }
        }
        onStart()
        current[id] = job
        try {
            pool.execute(job.task)
        } catch (e: Exception) {
            release(job)
            reject(e.message ?: "Fila indisponível")
        }
    }

    @Synchronized fun cancel(id: String, cleanup: Boolean): Boolean {
        val job = active(id) ?: return false
        job.cleanup = cleanup
        job.cancelled = true
        if (pool.remove(job.task)) {
            release(job)
            job.reject("Operação cancelada")
        } else {
            // A biblioteca registra o processo depois de entrar em execute.
            // Cobre esse intervalo sem esperar no thread que recebeu o IPC.
            job.nativeId?.let { token ->
                stopPool.execute {
                    while (job.nativeId == token) {
                        if (destroy(token)) break
                        Thread.sleep(50)
                    }
                }
            }
        }
        return true
    }
}

internal class MediaOutput(root: File, id: String) {
    // Retomadas encontram o mesmo .part, inclusive após reiniciar o app.
    val dir = File(root, MessageDigest.getInstance("SHA-256").digest(id.toByteArray())
        .joinToString("") { "%02x".format(it) })

    fun arguments(argv: List<String>, report: File): List<String> {
        val i = argv.indexOf("-o")
        require(i >= 0 && i + 1 < argv.size) { "Falta o destino de saída" }
        check(dir.mkdirs() || dir.isDirectory) { "Pasta do download indisponível" }
        val out = argv.toMutableList()
        out[i + 1] = File(dir, File(argv[i + 1]).name).absolutePath
        // Um comprovante novo por rodada, inclusive no fallback do info-cache.
        return listOf("--print-to-file", "after_move:%(filepath)s", report.absolutePath) + out
    }

    fun cleanupParts() {
        if (!dir.exists()) return
        val files = dir.listFiles() ?: error("Pasta indisponível")
        val failures = files.count { it.isFile && isTemp(it.name) && !it.delete() && it.exists() }
        check(failures == 0) { "Falha ao remover parciais" }
    }

    private fun isTemp(name: String) = name.endsWith(".part") || name.endsWith(".ytdl") ||
        name.endsWith(".temp") || name.endsWith(".tmp") || name.endsWith(".new") ||
        name.endsWith(".cuttmp") || name.substringAfterLast(".part-Frag", "").toLongOrNull() != null

    fun finalFile(report: File): File? {
        val path = report.readLines().singleOrNull() ?: return null
        val f = File(path).canonicalFile
        return f.takeIf { it.parentFile == dir.canonicalFile && !isTemp(it.name) && it.isFile && it.length() > 0 }
    }
}
