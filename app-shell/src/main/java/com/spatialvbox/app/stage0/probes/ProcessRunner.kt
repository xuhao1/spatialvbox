package com.spatialvbox.app.stage0.probes

import java.io.File
import java.util.concurrent.TimeUnit

data class ExecResult(val exitCode: Int?, val output: String, val error: String?, val elapsedMs: Long) {
    val succeeded: Boolean get() = error == null && exitCode == 0
    fun describe(): String = error ?: "exit=$exitCode in ${elapsedMs}ms"
}

/** Runs child processes for the exec gates. stdout and stderr are merged. */
object ProcessRunner {
    fun exec(
        command: List<String>,
        env: Map<String, String> = emptyMap(),
        timeoutMs: Long = 20_000,
        workDir: File? = null,
    ): ExecResult {
        val start = System.nanoTime()
        fun elapsed() = (System.nanoTime() - start) / 1_000_000
        val process =
            try {
                ProcessBuilder(command)
                    .redirectErrorStream(true)
                    .apply {
                        environment().putAll(env)
                        workDir?.let { directory(it) }
                    }
                    .start()
            } catch (e: Exception) {
                // execve() refusals (EACCES under W^X) surface here as IOException.
                return ExecResult(null, "", "${e.javaClass.simpleName}: ${e.message}", elapsed())
            }
        val output = StringBuilder()
        val reader = Thread { process.inputStream.bufferedReader().forEachLine { output.appendLine(it) } }
        reader.start()
        val finished = process.waitFor(timeoutMs, TimeUnit.MILLISECONDS)
        if (!finished) process.destroyForcibly()
        reader.join(2_000)
        return if (finished) {
            ExecResult(process.exitValue(), output.toString().trim(), null, elapsed())
        } else {
            ExecResult(null, output.toString().trim(), "timeout after ${timeoutMs}ms", elapsed())
        }
    }
}
