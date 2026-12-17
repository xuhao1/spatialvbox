package com.spatialvbox.app.ui.model

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

/**
 * English (`values/strings.xml`, the default) and Simplified Chinese (`values-zh/strings.xml`)
 * must stay in step: the same keys, the same format placeholders, nothing empty. The app follows
 * the system language, so a key missing in one file is a sentence in the wrong language.
 */
class UiLocalizationTest {
    private val res: File = listOf(File("src/main/res"), File("app-shell/src/main/res")).first { it.isDirectory }

    private fun strings(folder: String): Map<String, String> {
        val document = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File(res, "$folder/strings.xml"))
        val nodes = document.getElementsByTagName("string")
        val result = LinkedHashMap<String, String>()
        for (index in 0 until nodes.length) {
            val element = nodes.item(index) as Element
            if (element.getAttribute("translatable") == "false") continue
            assertFalse("duplicate key ${element.getAttribute("name")} in $folder", element.getAttribute("name") in result)
            result[element.getAttribute("name")] = element.textContent
        }
        return result
    }

    private val english = strings("values")
    private val chinese = strings("values-zh")
    private val placeholder = Regex("%(\\d+\\$)?[sdf]|%%")

    private fun placeholders(text: String): List<String> = placeholder.findAll(text).map { it.value }.filter { it != "%%" }.sorted().toList()

    @Test
    fun bothLanguagesHaveExactlyTheSameKeys() {
        assertEquals("missing in Chinese", emptySet<String>(), english.keys - chinese.keys)
        assertEquals("missing in English", emptySet<String>(), chinese.keys - english.keys)
        assertTrue(english.size > 400)
    }

    @Test
    fun noStringIsEmpty() {
        for ((language, table) in listOf("en" to english, "zh" to chinese)) {
            for ((key, value) in table) assertTrue("$language/$key is empty", value.isNotBlank())
        }
    }

    @Test
    fun formatPlaceholdersMatchAcrossLanguages() {
        for ((key, text) in english) {
            assertEquals("placeholders of $key", placeholders(text), placeholders(chinese.getValue(key)))
        }
    }

    @Test
    fun placeholdersArePositionalAndPercentSignsAreEscaped() {
        for ((language, table) in listOf("en" to english, "zh" to chinese)) {
            for ((key, text) in table) {
                val rest = placeholder.replace(text, "")
                assertFalse("$language/$key has a stray % sign", rest.contains('%'))
                for (found in placeholders(text)) assertTrue("$language/$key uses a non-positional placeholder", found.contains('$'))
            }
        }
    }

    @Test
    fun chineseCopyUsesTheGlossary() {
        // Words the product glossary replaced; they must not come back.
        val banned = listOf("客体", "客户机", "隐藏保活", "曲面巨幕", "清晰度建议", "离线自证", "笔记本休眠", "远程保活", "放行名单", "接缝徽标", "梯级", "附着", "遥测", "样例数据", "回到平面", "踢出连接", "捕获指针")
        for ((key, text) in chinese) for (word in banned) assertFalse("zh/$key contains '$word'", text.contains(word))
        // "软限制" / "硬限制" are the glossary's terms; the bare short forms are not used.
        for ((key, text) in chinese) assertFalse("zh/$key", Regex("[软硬]限(?!制)").containsMatchIn(text))
        assertEquals("运行中", chinese["status_running"])
        assertEquals("后台运行", chinese["status_headless"])
        assertEquals("曲面屏", chinese["curved_screen"])
        assertEquals("智能休眠", chinese["power_smart_sleep"])
        assertEquals("停靠位置", chinese["dock_position"])
        assertEquals("快捷设置", chinese["quick_settings"])
        assertEquals("预览数据", chinese["badge_preview"])
    }

    @Test
    fun englishCopyUsesTheGlossary() {
        assertEquals("Running", english["status_running"])
        assertEquals("Headless", english["status_headless"])
        assertEquals("Run in Background", english["action_run_in_background"])
        assertEquals("Curved Screen", english["curved_screen"])
        assertEquals("Smart Sleep", english["power_smart_sleep"])
        assertEquals("Keep Awake", english["power_keep_awake"])
        assertEquals("Dock Position", english["dock_position"])
        assertEquals("Quick Settings", english["quick_settings"])
        assertEquals("Preview Data", english["badge_preview"])
        assertEquals("Follows System (English / 中文)", english["language_follows_system"])
    }

    @Test
    fun technicalTermsStayAsTheyAreInChinese() {
        for (term in listOf("Mirrored", "NAT", "Mesh", "None", "MangoHud", "Turnip", "SSH", "FEX", "Wayland")) {
            assertTrue("no Chinese string keeps '$term'", chinese.values.any { it.contains(term) })
        }
    }
}
