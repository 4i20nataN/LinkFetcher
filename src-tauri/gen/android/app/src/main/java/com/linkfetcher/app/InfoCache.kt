package com.linkfetcher.app

import java.io.File
import java.security.MessageDigest

// Publicação e limpeza são serializadas. A leitura não bloqueia a gravação:
// o rename no mesmo diretório troca o arquivo completo de uma só vez.
internal class InfoCache(private val dir: File) {
    @Volatile var generation = 0L
        private set

    private fun file(url: String): File {
        val key = MessageDigest.getInstance("SHA-256").digest(url.toByteArray())
            .take(16).joinToString("") { "%02x".format(it) }
        return File(dir, "$key.json")
    }

    fun fresh(url: String, maxAgeMs: Long): File? = try {
        file(url).takeIf { it.isFile && System.currentTimeMillis() - it.lastModified() <= maxAgeMs }
    } catch (_: Exception) { null }

    fun read(url: String, maxAgeMs: Long): String? = try {
        fresh(url, maxAgeMs)?.readText()
    } catch (_: Exception) { null }

    @Synchronized fun write(url: String, dump: String, probeGeneration: Long) {
        // Um probe iniciado antes de "limpar" não pode repovoar o cache.
        if (probeGeneration != generation) return
        val clean = dump.trim()
        if (clean.isEmpty() || clean.length > 8_000_000 || '\n' in clean) return
        check(dir.mkdirs() || dir.isDirectory) { "Cache indisponível" }
        val tmp = File.createTempFile("probe-", ".tmp", dir)
        try {
            tmp.writeText(clean)
            check(tmp.renameTo(file(url))) { "Falha ao publicar o cache" }
        } finally {
            tmp.delete()
        }
        val now = System.currentTimeMillis()
        val files = dir.listFiles()?.filter { it.isFile } ?: return
        for (f in files) if (now - f.lastModified() > 6 * 3600_000L) f.delete()
        for (f in files.filter { it.isFile }.sortedByDescending { it.lastModified() }.drop(40)) f.delete()
    }

    @Synchronized fun clear() {
        generation++
        if (!dir.exists()) return
        val files = dir.listFiles() ?: error("Cache indisponível")
        val failures = files.count { it.isFile && !it.delete() && it.exists() }
        check(failures == 0) { "Falha ao limpar o cache" }
    }
}
