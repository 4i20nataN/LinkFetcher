package com.linkfetcher.app

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.util.concurrent.*
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.nio.file.Files

class MediaJobsTest {
    @Test fun queuedCancellationRejectsWithoutRunning() {
        val pool = Executors.newFixedThreadPool(2) as ThreadPoolExecutor
        val jobs = MediaJobs<Unit>(pool, pool) { error("nenhum processo criado") }
        val blocked = CountDownLatch(2)
        val release = CountDownLatch(1)
        try {
            repeat(2) { pool.execute { blocked.countDown(); release.await() } }
            assertTrue(blocked.await(3, TimeUnit.SECONDS))
            val ran = AtomicBoolean()
            val rejections = AtomicInteger()
            jobs.submit("queued", { rejections.incrementAndGet() }) { ran.set(true) }
            assertNotNull(jobs.active("queued"))
            assertThrows(IllegalStateException::class.java) { jobs.whileIdle("queued") { fail() } }
            assertTrue(jobs.cancel("queued", true))
            assertNull(jobs.active("queued"))
            assertFalse(jobs.cancel("queued", true))
            release.countDown()
            pool.shutdown()
            assertTrue(pool.awaitTermination(3, TimeUnit.SECONDS))
            assertFalse(ran.get())
            assertEquals(1, rejections.get())
        } finally {
            release.countDown()
            pool.shutdownNow()
        }
    }

    @Test fun cancellationDuringStartDoesNotKillResumeOrRunFallback() {
        val pool = Executors.newFixedThreadPool(2) as ThreadPoolExecutor
        val stops = Executors.newSingleThreadExecutor()
        val killed = LinkedBlockingQueue<String>()
        val attempts = AtomicInteger()
        val jobs = MediaJobs<Unit>(pool, stops) {
            if (attempts.incrementAndGet() == 1) false else killed.offer(it)
        }
        val started = LinkedBlockingQueue<String>()
        val release = CountDownLatch(1)
        val rejected = LinkedBlockingQueue<String>()
        val fallback = AtomicBoolean()
        try {
            jobs.submit("id", { rejected.offer(it) }) { job ->
                job.runNative { started.offer(it); release.await() }
                fallback.set(true)
            }
            val first = started.poll(3, TimeUnit.SECONDS)
            assertNotNull(first)
            assertTrue(jobs.cancel("id", false))
            jobs.submit("id", { rejected.offer(it) }) { job ->
                job.runNative { started.offer(it) }
                job.finish()
            }
            assertEquals(first, killed.poll(3, TimeUnit.SECONDS))
            assertTrue(started.isEmpty())
            release.countDown()
            val second = started.poll(3, TimeUnit.SECONDS)
            assertNotNull(second)
            assertNotEquals(first, second)
            pool.shutdown()
            assertTrue(pool.awaitTermination(3, TimeUnit.SECONDS))
            assertEquals(listOf("Operação cancelada"), rejected.toList())
            assertFalse(fallback.get())
            assertNull(jobs.active("id"))
        } finally {
            release.countDown()
            pool.shutdownNow()
            stops.shutdownNow()
        }
    }

    @Test fun onlyAcceptsReportedFinalFromSameJob() {
        val root = Files.createTempDirectory("lf-output").toFile()
        try {
            val a = MediaOutput(root, "../a")
            val b = MediaOutput(root, "b")
            val report = File(root, "report.txt").apply { createNewFile() }
            val argv = listOf("-o", "/old/título.%(ext)s", "--", "url")
            assertEquals(a.dir, MediaOutput(root, "../a").dir)
            assertEquals(root, a.dir.parentFile)
            assertNotEquals(a.dir, b.dir)
            assertTrue(a.arguments(argv, report).contains(File(a.dir, "título.%(ext)s").path))
            b.arguments(argv, report)
            val other = File(b.dir, "título.mp3").apply { writeText("outro") }
            assertNull(a.finalFile(report))
            report.writeText(other.path)
            assertNull(a.finalFile(report))
            val partial = File(a.dir, "título.mp3.part").apply { writeText("parcial") }
            report.writeText(partial.path)
            assertNull(a.finalFile(report))
            val mine = File(a.dir, "título.mp3").apply { createNewFile() }
            report.writeText(mine.path + "\n")
            assertNull(a.finalFile(report))
            mine.writeText("meu")
            assertEquals(mine.canonicalFile, a.finalFile(report))
            report.appendText(other.path)
            assertNull(a.finalFile(report))
        } finally {
            root.deleteRecursively()
        }
    }

    @Test fun cleanupAfterRestartOnlyRemovesPartialFilesInTheJobDirectory() {
        val root = Files.createTempDirectory("lf-parts").toFile()
        try {
            val dir = MediaOutput(root, "paused").dir.apply { mkdirs() }
            val keep = listOf("movie.mp4", "movie.part-Frag42.mp4", "song.part2.mp3", "notes.txt")
            val remove = listOf("movie.mp4.part", "movie.mp4.part-Frag12", "movie.mp4.ytdl")
            for (name in keep + remove) File(dir, name).writeText(name)
            val neighbor = File(MediaOutput(root, "other").dir.apply { mkdirs() }, "movie.mp4.part")
            neighbor.writeText("other")
            repeat(2) { MediaOutput(root, "paused").cleanupParts() }
            assertEquals(keep.sorted(), dir.list()!!.sorted())
            assertTrue(neighbor.exists())
        } finally {
            root.deleteRecursively()
        }
    }

    @Test fun concurrentCacheWritesAreAtomicAndClearDiscardsOldProbes() {
        val root = Files.createTempDirectory("lf-cache").toFile()
        val pool = Executors.newFixedThreadPool(3)
        try {
            val dir = File(root, "info-cache")
            val unrelated = File(root, "outside.json").apply { writeText("keep") }
            val cache = InfoCache(dir)
            val generation = cache.generation
            val a = "a".repeat(10000)
            val b = "b".repeat(10000)
            cache.write("url", a, generation)
            val readers = pool.submit {
                repeat(40) {
                    val snapshot = cache.read("url", 60000)
                    assertTrue(snapshot == a || snapshot == b)
                }
            }
            val writers = listOf(a, b).map { data ->
                pool.submit { repeat(10) { cache.write("url", data, generation) } }
            }
            for (task in writers + readers) task.get(5, TimeUnit.SECONDS)
            assertEquals(1, dir.list()!!.size)
            File(dir, "stale.json.tmp").writeText("old")
            cache.clear()
            cache.write("url", b, generation)
            assertTrue(dir.list()!!.isEmpty())
            assertNull(cache.read("url", 60000))
            assertTrue(unrelated.exists())
            cache.write("url", b, cache.generation)
            assertEquals(b, cache.read("url", 60000))
        } finally {
            pool.shutdownNow()
            root.deleteRecursively()
        }
    }

    private val mediaArgs = listOf(
        "--format", "140", "--write-subs", "--write-auto-subs", "--sub-langs", "pt,en",
        "--sub-format", "vtt", "--embed-subs", "--format-sort", "vcodec:h264", "--", "url"
    )

    @Test fun cacheThenBothFallbacksPreserveUrlAndOtherFlags() {
        val cached = listOf("--load-info-json", "probe.json")
        val retries = DownloadRetries(true, "bv")
        val tried = mutableListOf<List<String>>()
        retries.run(mediaArgs, cached, {}) { args ->
            tried.add(args)
            when (tried.size) {
                1 -> "Subtitle error in cache"
                2 -> "Unable to download subtitles"
                3 -> "Requested FORMAT IS NOT AVAILABLE"
                else -> null
            }
        }
        assertTrue(retries.droppedSubs)
        val stripped = listOf("--format", "140", "--format-sort", "vcodec:h264", "--", "url")
        assertEquals(listOf(cached, mediaArgs, stripped, stripped.map { if (it == "140") "bv" else it }), tried)
    }

    @Test fun eachFallbackRunsAtMostOnceAndFailurePropagates() {
        val retries = DownloadRetries(true, "best")
        val tried = mutableListOf<List<String>>()
        val failure = assertThrows(IllegalStateException::class.java) {
            retries.run(mediaArgs, null, {}) { args ->
                tried.add(args)
                if (tried.size == 1) "format is not available" else "subtitle unavailable"
            }
        }
        assertEquals("subtitle unavailable", failure.message)
        assertEquals(3, tried.size)
        assertEquals("best", tried.last()[1])
        assertFalse(tried.last().contains("--embed-subs"))
        for (message in listOf("subtitle failure", "format is not available", "no connection")) {
            var calls = 0
            assertThrows(IllegalStateException::class.java) {
                DownloadRetries(false, "140").run(mediaArgs, null, {}) { calls++; message }
            }
            assertEquals(1, calls)
        }
    }

    @Test fun successAndCancellationStopAllRetries() {
        for (cached in listOf(null, listOf("--load-info-json", "cache"))) {
            var calls = 0
            DownloadRetries(true, "best").run(mediaArgs, cached, {}) { calls++; null }
            assertEquals(1, calls)
            var cancelled = false
            assertThrows(IllegalStateException::class.java) {
                DownloadRetries(true, "best").run(mediaArgs, cached, { check(!cancelled) }) {
                    calls++
                    cancelled = true
                    "subtitle error"
                }
            }
            assertEquals(2, calls)
        }
    }
}
