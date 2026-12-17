package com.spatialvbox.functions

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class FunctionTableTest {
    private fun asset(name: String): String =
        listOf(File("src/main/assets/$name"), File("app-functions/src/main/assets/$name")).first { it.exists() }.readText()

    /** The metadata the system indexes and the table the service dispatches on are one list. */
    @Test
    fun metadataListsExactlyTheFunctionsOfTheTable() {
        val ids = FunctionTable.functions.map { it.id }
        assertEquals(ids.size, ids.toSet().size)
        val legacy = Regex("<function_id>(.*?)</function_id>").findAll(asset("app_functions.xml")).map { it.groupValues[1] }.toList()
        val v2 = Regex("<functionId>(.*?)</functionId>").findAll(asset("app_functions_v2.xml")).map { it.groupValues[1] }.toList()
        assertEquals(ids, legacy)
        assertEquals(ids, v2)
    }

    @Test
    fun everyParameterOfTheTableIsDescribedInTheMetadata() {
        val v2 = asset("app_functions_v2.xml")
        for (function in FunctionTable.functions) {
            val block = v2.substringAfter("<id>${function.id}</id>").substringBefore("</appfunction>")
            val names = Regex("<name>(.*?)</name>").findAll(block).map { it.groupValues[1] }.toList()
            assertEquals(function.name, function.parameters.map { it.name }, names)
        }
        assertTrue(v2.contains("<objectQualifiedName>${FunctionTable.RESULT_TYPE}</objectQualifiedName>"))
    }

    @Test
    fun functionsAreFoundByFullIdOrByName() {
        assertNotNull(FunctionTable.find("${FunctionTable.OWNER}#setPowerMode"))
        assertNotNull(FunctionTable.find("launchStage"))
        assertEquals(null, FunctionTable.find("formatDisk"))
    }

    @Test
    fun argumentsAreCheckedAgainstTheDeclaration() {
        val power = FunctionTable.find("setPowerMode")!!
        assertEquals(mapOf("mode" to "StayAwake"), FunctionBridge.checkArguments(power, mapOf("mode" to "StayAwake")).getOrThrow())
        assertTrue(FunctionBridge.checkArguments(power, emptyMap()).exceptionOrNull()!!.message!!.contains("missing parameter 'mode'"))
        assertTrue(FunctionBridge.checkArguments(power, mapOf("mode" to 3L)).isFailure)
        assertTrue(FunctionBridge.checkArguments(power, mapOf("mode" to "StayAwake", "force" to true)).exceptionOrNull()!!.message!!.contains("unknown parameter"))

        val stage = FunctionTable.find("launchStage")!!
        assertEquals(emptyMap<String, Any>(), FunctionBridge.checkArguments(stage, emptyMap()).getOrThrow())
        assertEquals(mapOf("immersive" to true), FunctionBridge.checkArguments(stage, mapOf("immersive" to "true")).getOrThrow())
        assertTrue(FunctionBridge.checkArguments(stage, mapOf("immersive" to "maybe")).isFailure)
    }
}
