package com.spatialvbox.app.ui.model

import androidx.annotation.StringRes

/**
 * Text a pure model hands to the UI without touching Android resources: a string resource id
 * with its format arguments (which may be [UiText] themselves), or text that is already final
 * (a path, a value reported by the core). Composables resolve it with `stringResource`, so the
 * models stay unit-testable on the JVM and every visible sentence lives in `strings.xml`.
 */
sealed interface UiText {
    data class Res(@StringRes val id: Int, val args: List<Any> = emptyList()) : UiText

    data class Plain(val text: String) : UiText

    companion object {
        fun of(@StringRes id: Int, vararg args: Any): UiText = Res(id, args.toList())

        fun plain(text: String): UiText = Plain(text)
    }
}
