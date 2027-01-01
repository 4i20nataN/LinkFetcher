// Extrai o zipapp do yt-dlp para diretório no 1º uso e aponta o caminho
// estático que o youtubedl-android executa para essa cópia. O zipimport da
// lib recompila/interpreta os .py a cada processo Python (~1s+ por comando no
// aparelho); rodando de diretório o Python grava __pycache__ e os próximos
// probe/download só importam bytecode. É só Android (plugin Kotlin).
package com.linkfetcher.app

import android.content.Context
import android.util.Log
import com.yausername.youtubedl_android.YoutubeDL
import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.util.zip.ZipInputStream

internal object YtDlpFast {
    private const val TAG = "YtDlpFast"
    private const val CACHE_DIR = "ytdlp-fast"
    private const val MAX_SOURCE_BYTES = 32 * 1024 * 1024L
    // Mesmos nomes usados por YoutubeDL.init (youtubedl-android 0.18.1):
    // <noBackup>/youtubedl-android/yt-dlp/yt-dlp.
    private const val YTDLP_BASE = "youtubedl-android"
    private const val YTDLP_DIR = "yt-dlp"
    private const val YTDLP_BIN = "yt-dlp"

    @Volatile
    private var appliedKey: String? = null
    @Volatile
    private var appliedDir: File? = null
    // No 1º sucesso do processo não há job antigo usando outra versão:
    // pode limpar tudo que não seja o diretório ativo. Trocas no meio da
    // sessão (update) mantêm a versão anterior até o próximo boot.
    private var firstApplyDone = false

    /** Garante o diretório rápido para o yt-dlp atual; nunca lança. */
    @Synchronized
    fun prepare(context: Context): File? {
        val appCtx = context.applicationContext
        val source = File(File(File(appCtx.noBackupFilesDir, YTDLP_BASE), YTDLP_DIR), YTDLP_BIN)
        if (!source.isFile) return appliedDir
        val len = source.length()
        if (len <= 0L || len > MAX_SOURCE_BYTES) return appliedDir
        val key = "$len-${source.lastModified()}"
        if (key == appliedKey) return appliedDir
        val cacheRoot = File(appCtx.filesDir, CACHE_DIR).apply { mkdirs() }
        val target = File(cacheRoot, key)
        if (!File(target, "__main__.py").isFile) {
            try {
                val t0 = System.currentTimeMillis()
                extractZipApp(source, target, cacheRoot)
                Log.i(TAG, "yt-dlp extraído para $target em ${System.currentTimeMillis() - t0}ms")
            } catch (e: Throwable) {
                Log.w(TAG, "falha ao extrair yt-dlp (mantendo caminho atual): ${e.message}")
                return appliedDir
            }
        }
        if (!applyPath(target)) return appliedDir
        appliedKey = key
        appliedDir = target
        if (!firstApplyDone) {
            firstApplyDone = true
            pruneAllExcept(cacheRoot, target)
        } else {
            pruneOld(cacheRoot, target)
        }
        Log.i(TAG, "yt-dlp rápido ativo: $target")
        return target
    }

    // O campo `ytdlpPath` é private static no YoutubeDL (Kotlin object) e o
    // executeImpl lê esse campo a cada comando. O proguard mantém o pacote
    // com.yausername.youtubedl_android.** sem rename (regra do projeto).
    private fun applyPath(target: File): Boolean {
        return try {
            val field = YoutubeDL::class.java.getDeclaredField("ytdlpPath")
            field.isAccessible = true
            field.set(null, target)
            true
        } catch (e: Throwable) {
            Log.w(TAG, "campo ytdlpPath indisponível; usando zipapp original: ${e.message}")
            false
        }
    }

    private fun extractZipApp(source: File, target: File, cacheRoot: File) {
        val bytes = source.inputStream().use { it.readBytes() }
        val zipStart = findZipStart(bytes)
        if (zipStart < 0) throw IOException("zipapp sem assinatura ZIP")
        val tmp = File(cacheRoot, "${target.name}.tmp-${System.nanoTime()}")
        tmp.mkdirs()
        try {
            val rootCanonical = tmp.canonicalPath + File.separator
            var files = 0
            ZipInputStream(ByteArrayInputStream(bytes, zipStart, bytes.size - zipStart)).use { zis ->
                while (true) {
                    val entry = zis.nextEntry ?: break
                    if (!entry.isDirectory) {
                        val out = File(tmp, entry.name)
                        if (!out.canonicalPath.startsWith(rootCanonical)) {
                            throw IOException("entrada fora da pasta: ${entry.name}")
                        }
                        out.parentFile?.mkdirs()
                        out.outputStream().use { fos ->
                            val buf = ByteArray(16 * 1024)
                            while (true) {
                                val n = zis.read(buf)
                                if (n <= 0) break
                                fos.write(buf, 0, n)
                            }
                        }
                        files++
                    }
                    zis.closeEntry()
                }
            }
            if (files == 0 || !File(tmp, "__main__.py").isFile) {
                throw IOException("zipapp sem __main__.py")
            }
            if (target.exists()) deleteRecursively(target)
            if (!tmp.renameTo(target)) throw IOException("rename falhou: $tmp -> $target")
        } catch (e: Throwable) {
            deleteRecursively(tmp)
            throw e
        }
    }

    private fun findZipStart(bytes: ByteArray): Int {
        for (i in 0..bytes.size - 4) {
            if ((bytes[i].toInt() and 0xFF) == 0x50 &&
                (bytes[i + 1].toInt() and 0xFF) == 0x4B &&
                (bytes[i + 2].toInt() and 0xFF) == 0x03 &&
                (bytes[i + 3].toInt() and 0xFF) == 0x04
            ) return i
        }
        return -1
    }

    private fun pruneAllExcept(cacheRoot: File, current: File) {
        try {
            val keep = current.canonicalFile
            cacheRoot.listFiles()?.forEach { f ->
                try {
                    if (f.canonicalFile != keep) deleteRecursively(f)
                } catch (_: Throwable) { /* best-effort */ }
            }
        } catch (_: Throwable) { /* poda best-effort */ }
    }

    // Trocas no mesmo processo (update do yt-dlp): mantém a versão anterior
    // por 24h; nunca apaga a versão em uso.
    private fun pruneOld(cacheRoot: File, current: File) {
        try {
            val cutoff = System.currentTimeMillis() - 24L * 60 * 60 * 1000
            cacheRoot.listFiles()?.forEach { f ->
                if (f.name != current.name && f.lastModified() < cutoff) {
                    deleteRecursively(f)
                }
            }
        } catch (_: Throwable) { /* poda best-effort */ }
    }

    private fun deleteRecursively(f: File) {
        try {
            if (f.isDirectory) f.listFiles()?.forEach { deleteRecursively(it) }
            f.delete()
        } catch (_: Throwable) { /* best-effort */ }
    }
}
