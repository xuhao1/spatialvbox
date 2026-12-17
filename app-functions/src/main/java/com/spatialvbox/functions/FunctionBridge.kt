package com.spatialvbox.functions

import android.content.Context

/**
 * Outcome of one function, in the shape PICO's own App Functions return: `success`, a numeric
 * `code` (0 = done), a human-readable `message` and details as a JSON string in `extra`.
 */
data class FunctionResult(val success: Boolean, val code: Int, val message: String, val extra: String = "{}") {
    companion object {
        /** The request was understood but an argument is missing or not one of the allowed values. */
        const val CODE_INVALID_ARGUMENT = 400
        /** The request is valid but cannot be carried out in the app's current state. */
        const val CODE_PRECONDITION = 1001
        /** The function is not one this app registers. */
        const val CODE_NOT_FOUND = 1003
        const val CODE_FAILED = 3

        fun done(message: String, extra: String = "{}") = FunctionResult(true, 0, message, extra)

        fun failed(code: Int, message: String, extra: String = "{}") = FunctionResult(false, code, message, extra)
    }
}

/** What a function does. Implemented by the app shell, which owns the runtime and the windows. */
fun interface FunctionHandler {
    /** Runs on a worker thread; may block for a few seconds. Arguments are already type-checked. */
    fun execute(context: Context, function: FunctionTable.Function, arguments: Map<String, Any>): FunctionResult
}

/** Connects the system-facing service in this module to the app shell. */
object FunctionBridge {
    @Volatile var handler: FunctionHandler? = null

    /**
     * Checks `raw` against the function's declared parameters: required ones are present, and
     * each value has the declared type (strings are accepted for booleans and numbers, since
     * shell callers pass JSON loosely). Returns the cleaned arguments or an error message.
     */
    fun checkArguments(function: FunctionTable.Function, raw: Map<String, Any?>): Result<Map<String, Any>> {
        val clean = HashMap<String, Any>()
        for (parameter in function.parameters) {
            val value = raw[parameter.name]
            if (value == null) {
                if (parameter.required) return Result.failure(IllegalArgumentException("missing parameter '${parameter.name}'"))
                continue
            }
            val typed: Any? =
                when (parameter.type) {
                    FunctionTable.ParameterType.STRING -> (value as? String)?.takeIf { it.isNotEmpty() }
                    FunctionTable.ParameterType.BOOLEAN ->
                        when (value) {
                            is Boolean -> value
                            is String -> value.lowercase().toBooleanStrictOrNull()
                            else -> null
                        }
                    FunctionTable.ParameterType.INT ->
                        when (value) {
                            is Number -> value.toLong()
                            is String -> value.toLongOrNull()
                            else -> null
                        }
                }
            clean[parameter.name] = typed ?: return Result.failure(IllegalArgumentException("parameter '${parameter.name}' must be a ${parameter.type.name.lowercase()}"))
        }
        val unknown = raw.keys - function.parameters.map { it.name }.toSet()
        if (unknown.isNotEmpty()) return Result.failure(IllegalArgumentException("unknown parameter(s): ${unknown.sorted().joinToString()}"))
        return Result.success(clean)
    }
}
