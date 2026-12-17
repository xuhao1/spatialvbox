package com.spatialvbox.functions

import android.app.appfunctions.AppFunctionException
import android.app.appfunctions.AppFunctionService
import android.app.appfunctions.ExecuteAppFunctionRequest
import android.app.appfunctions.ExecuteAppFunctionResponse
import android.app.appsearch.GenericDocument
import android.content.pm.SigningInfo
import android.os.CancellationSignal
import android.os.OutcomeReceiver
import android.util.Log
import java.util.concurrent.Executors

/**
 * The service the Android 16 `AppFunctionManagerService` binds to run one of the functions in
 * [FunctionTable]. It only translates: request document to arguments, [FunctionResult] to the
 * response document. The work is done by the [FunctionHandler] the app shell installs.
 */
class SpatialVBoxFunctionService : AppFunctionService() {
    override fun onExecuteFunction(
        request: ExecuteAppFunctionRequest,
        callingPackage: String,
        callingPackageSigningInfo: SigningInfo,
        cancellationSignal: CancellationSignal,
        callback: OutcomeReceiver<ExecuteAppFunctionResponse, AppFunctionException>,
    ) {
        val id = request.functionIdentifier
        val function = FunctionTable.find(id)
        if (function == null) {
            callback.onError(AppFunctionException(AppFunctionException.ERROR_FUNCTION_NOT_FOUND, "SpatialVBox has no function '$id'"))
            return
        }
        val arguments = FunctionBridge.checkArguments(function, properties(request.parameters))
        Log.i(TAG, "$callingPackage calls ${function.name}")
        worker.execute {
            val result =
                arguments.fold(
                    onSuccess = { clean ->
                        val handler = FunctionBridge.handler
                        if (handler == null) {
                            FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "SpatialVBox is still starting")
                        } else {
                            runCatching { handler.execute(applicationContext, function, clean) }
                                .getOrElse { FunctionResult.failed(FunctionResult.CODE_FAILED, "${it.javaClass.simpleName}: ${it.message}") }
                        }
                    },
                    onFailure = { FunctionResult.failed(FunctionResult.CODE_INVALID_ARGUMENT, it.message ?: "invalid arguments") },
                )
            if (cancellationSignal.isCanceled) {
                callback.onError(AppFunctionException(AppFunctionException.ERROR_CANCELLED, "cancelled"))
                return@execute
            }
            Log.i(TAG, "${function.name}: ${if (result.success) "done" else "failed ${result.code}"} · ${result.message}")
            callback.onResult(ExecuteAppFunctionResponse(response(result)))
        }
    }

    /** Top-level properties of the request document as plain values (first element of each). */
    private fun properties(document: GenericDocument): Map<String, Any?> =
        document.propertyNames.associateWith { name ->
            when (val value = document.getProperty(name)) {
                is Array<*> -> value.firstOrNull()
                is BooleanArray -> value.firstOrNull()
                is LongArray -> value.firstOrNull()
                is DoubleArray -> value.firstOrNull()
                else -> value
            }
        }

    private fun response(result: FunctionResult): GenericDocument {
        val value =
            GenericDocument.Builder<GenericDocument.Builder<*>>("", "", FunctionTable.RESULT_TYPE)
                .setPropertyBoolean("success", result.success)
                .setPropertyLong("code", result.code.toLong())
                .setPropertyString("message", result.message)
                .setPropertyString("extra", result.extra)
                .build()
        return GenericDocument.Builder<GenericDocument.Builder<*>>("", "", "")
            .setPropertyDocument(ExecuteAppFunctionResponse.PROPERTY_RETURN_VALUE, value)
            .build()
    }

    private companion object {
        const val TAG = "SVBoxFn"
        val worker = Executors.newSingleThreadExecutor { Thread(it, "app-functions") }
    }
}
