#!/usr/bin/env python3
"""Generates the App Function metadata of SpatialVBox from the one table below.

Outputs (all committed):
  app-functions/src/main/assets/app_functions.xml      legacy static metadata
  app-functions/src/main/assets/app_functions_v2.xml   metadata with parameters and descriptions
  app-functions/src/main/java/com/spatialvbox/functions/FunctionTable.kt

The file format is the one androidx.appfunctions 1.0.0-alpha07 emits and the Android 16
AppFunctionManagerService on PICO OS 6 indexes (checked against a system app's assets on the
headset). Run it again after changing the table:  python3 tools/stage3/gen-app-functions.py
"""
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[2]
OWNER = "com.spatialvbox.functions.SpatialVBoxFunctions"
CATEGORY = "spatialvbox"
RESULT = "com.spatialvbox.functions.FunctionResult"

# AppFunctionDataTypeMetadata type codes.
BOOLEAN, OBJECT, INT, STRING, REFERENCE = 1, 3, 7, 8, 11

# name, description, [(parameter, type, required, description)]
FUNCTIONS = [
    ("getStatus", "Reports whether Linux is running, the power and network mode, the desktop, the Stage and the virtual machine.", []),
    ("startRuntime", "Starts the Linux runtime (the Ubuntu guest and its SSH entry).", []),
    ("stopRuntime", "Stops the Linux runtime. The resident service and the rescue SSH shell keep running.", []),
    ("openDesktop", "Starts the Linux desktop and opens its window. The desktop still starts when SpatialVBox is not in front; the window then opens the next time it is.", []),
    ("closeDesktop", "Closes the desktop window and keeps the desktop running headless. With stop=true the desktop itself is stopped too.",
     [("stop", BOOLEAN, False, "Also stop the desktop session instead of keeping it headless.")]),
    ("setPowerMode", "Switches the power mode.",
     [("mode", STRING, True, "LaptopSleep (freeze Linux when the display turns off) or StayAwake (keep Linux and SSH running).")]),
    ("setNetworkMode", "Switches the network mode.",
     [("mode", STRING, True, "Mirrored, Nat, Mesh or None.")]),
    ("openCodeServer", "Starts code-server (VS Code in the browser) and opens it in the system browser.", []),
    ("launchStage", "Shows the desktop on curved screens in Full Space. Needs SpatialVBox in front.",
     [("immersive", BOOLEAN, False, "Hide the surroundings completely instead of mixing them with the screens.")]),
    ("leaveStage", "Leaves Full Space and returns the desktop to its window.", []),
]


def data_type(kind, nullable=False, reference=None, indent="            "):
    lines = [f"{indent}<dataTypeMetadata>"]
    if reference:
        lines.append(f"{indent}    <dataTypeReference>{reference}</dataTypeReference>")
    lines += [f"{indent}    <id>unused</id>", f"{indent}    <isNullable>{str(nullable).lower()}</isNullable>", f"{indent}    <type>{kind}</type>", f"{indent}</dataTypeMetadata>"]
    return lines


def legacy():
    out = ['<?xml version="1.0" encoding="UTF-8" standalone="yes"?>', "<appfunctions>"]
    for name, _, _ in FUNCTIONS:
        out += [
            "    <appfunction>",
            f"        <function_id>{OWNER}#{name}</function_id>",
            f"        <schema_category>{CATEGORY}</schema_category>",
            f"        <schema_name>{CATEGORY}.{name}</schema_name>",
            "        <schema_version>1</schema_version>",
            "        <enabled_by_default>true</enabled_by_default>",
            "    </appfunction>",
        ]
    return "\n".join(out + ["</appfunctions>", ""])


def v2():
    out = ['<?xml version="1.0" encoding="UTF-8" standalone="yes"?>', "<appfunctions>"]
    for name, description, parameters in FUNCTIONS:
        out += ["    <appfunction>", f"        <id>{OWNER}#{name}</id>", "        <enabledByDefault>true</enabledByDefault>", f"        <description>{escape(description)}</description>"]
        for parameter, kind, required, text in parameters:
            out.append("        <parameters>")
            out += data_type(kind, nullable=not required)
            out += ["            <id>unused</id>", f"            <isRequired>{str(required).lower()}</isRequired>", f"            <name>{parameter}</name>", f"            <description>{escape(text)}</description>", "        </parameters>"]
        out += [
            "        <response>",
            "            <id>unused</id>",
            "            <valueType>",
            f"                <dataTypeReference>{RESULT}</dataTypeReference>",
            "                <id>unused</id>",
            "                <isNullable>false</isNullable>",
            f"                <type>{REFERENCE}</type>",
            "            </valueType>",
            "            <description>Outcome: success, code (0 = done), message, and details as JSON in extra.</description>",
            "        </response>",
            f"        <schemaCategory>{CATEGORY}</schemaCategory>",
            f"        <schemaName>{CATEGORY}.{name}</schemaName>",
            "        <schemaVersion>1</schemaVersion>",
            f"        <functionId>{OWNER}#{name}</functionId>",
            "    </appfunction>",
        ]
    out += ["    <AppFunctionComponentMetadataDocument>", "        <dataTypes>", "            <dataTypeMetadata>", "                <id>unused</id>", "                <isNullable>true</isNullable>", f"                <objectQualifiedName>{RESULT}</objectQualifiedName>"]
    for field, kind in (("success", BOOLEAN), ("code", INT), ("message", STRING), ("extra", STRING)):
        out.append("                <properties>")
        out += data_type(kind, indent="                    ")
        out += ["                    <id>unused</id>", f"                    <name>{field}</name>", "                </properties>"]
    out += [f"                <required>{field}</required>" for field in ("success", "code", "message", "extra")]
    out += [f"                <type>{OBJECT}</type>", "            </dataTypeMetadata>", "            <id>unused</id>", f"            <name>{RESULT}</name>", "        </dataTypes>", "        <id>unused</id>", "    </AppFunctionComponentMetadataDocument>", "</appfunctions>", ""]
    return "\n".join(out)


def kotlin():
    def quoted(text):
        return '"' + text.replace("\\", "\\\\").replace('"', '\\"').replace("$", "\\$") + '"'

    kinds = {BOOLEAN: "BOOLEAN", STRING: "STRING", INT: "INT"}
    rows = []
    for name, description, parameters in FUNCTIONS:
        params = ", ".join(f"Parameter({quoted(p)}, ParameterType.{kinds[k]}, {str(r).lower()})" for p, k, r, _ in parameters)
        rows.append(f"            Function({quoted(name)}, {quoted(description)}, listOf({params})),")
    return "\n".join([
        "// Generated by tools/stage3/gen-app-functions.py together with the metadata in src/main/assets.",
        "// Do not edit: change the table in that script and run it again.",
        "package com.spatialvbox.functions",
        "",
        "/** The App Functions SpatialVBox registers with the system (pure Kotlin, unit-tested). */",
        "object FunctionTable {",
        f"    const val OWNER = {quoted(OWNER)}",
        f"    const val RESULT_TYPE = {quoted(RESULT)}",
        "",
        "    enum class ParameterType { BOOLEAN, STRING, INT }",
        "",
        "    data class Parameter(val name: String, val type: ParameterType, val required: Boolean)",
        "",
        "    data class Function(val name: String, val description: String, val parameters: List<Parameter>) {",
        "        val id: String get() = \"$OWNER#$name\"",
        "    }",
        "",
        "    val functions: List<Function> =",
        "        listOf(",
        *rows,
        "        )",
        "",
        "    /** The function with this identifier (the full id, or just its name). */",
        "    fun find(id: String): Function? = functions.firstOrNull { it.id == id || it.name == id }",
        "}",
        "",
    ])


def main():
    assets = ROOT / "app-functions/src/main/assets"
    assets.mkdir(parents=True, exist_ok=True)
    (assets / "app_functions.xml").write_text(legacy(), encoding="utf-8")
    (assets / "app_functions_v2.xml").write_text(v2(), encoding="utf-8")
    (ROOT / "app-functions/src/main/java/com/spatialvbox/functions/FunctionTable.kt").write_text(kotlin(), encoding="utf-8")
    print(f"{len(FUNCTIONS)} functions written")


if __name__ == "__main__":
    main()
