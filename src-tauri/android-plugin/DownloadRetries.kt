package com.linkfetcher.app

// Uma execução mantém o mesmo registro na fila até esgotar as alternativas.
// Um resultado null de attempt indica sucesso, inclusive se faltar o arquivo:
// só o chamador valida o after_move e jamais repete nessa condição.
internal class DownloadRetries(
    private val retryWithoutSubs: Boolean,
    private val fallbackFormat: String?
) {
    var droppedSubs = false
        private set

    fun run(
        argv: List<String>,
        cached: List<String>?,
        checkActive: () -> Unit,
        attempt: (List<String>) -> String?
    ) {
        if (cached != null) {
            checkActive()
            if (attempt(cached) == null) return
        }
        var args = argv
        var changedFormat = false
        while (true) {
            checkActive()
            val failure = attempt(args) ?: return
            checkActive()
            if (retryWithoutSubs && !droppedSubs && failure.contains("subtitle", ignoreCase = true)) {
                val stripped = withoutSubtitles(args)
                if (stripped.size != args.size) {
                    droppedSubs = true
                    args = stripped
                    continue
                }
            }
            if (!changedFormat && !fallbackFormat.isNullOrBlank() &&
                failure.contains("format is not available", ignoreCase = true)) {
                val i = args.indexOf("--format")
                val end = args.lastIndexOf("--").takeIf { it >= 0 } ?: args.size
                if (i >= 0 && i + 1 < end && args[i + 1] != fallbackFormat) {
                    args = args.toMutableList().apply { this[i + 1] = fallbackFormat }
                    changedFormat = true
                    continue
                }
            }
            error(failure)
        }
    }

    private fun withoutSubtitles(argv: List<String>): List<String> {
        val out = mutableListOf<String>()
        var i = 0
        while (i < argv.size) {
            when (val arg = argv[i++]) {
                "--" -> {
                    out.addAll(argv.subList(i - 1, argv.size))
                    break
                }
                "--write-subs", "--write-auto-subs", "--embed-subs" -> Unit
                "--sub-langs", "--sub-format" -> i++
                else -> out.add(arg)
            }
        }
        return out
    }
}
