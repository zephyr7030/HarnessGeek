package com.harnessgeek.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.OutputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

internal val InputShape = RoundedCornerShape(26.dp)
internal val InputButtonSize = 36.dp

/** The frame every text input shares (ui.md §1): rounded, tinted, with a hairline edge. */
@Composable
internal fun Modifier.inputFrame(): Modifier = clip(InputShape)
    .background(MaterialTheme.colorScheme.surfaceContainerHigh)
    .border(1.dp, MaterialTheme.colorScheme.outlineVariant, InputShape)

/** What an input is changing, worded the same way wherever text is edited in place. */
@Composable
internal fun InputCaption(text: String, modifier: Modifier = Modifier) {
    Text(text, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary, modifier = modifier)
}

@Composable
internal fun InputField(
    state: TextFieldState,
    hint: String,
    modifier: Modifier = Modifier,
    lineLimits: TextFieldLineLimits = TextFieldLineLimits.SingleLine,
    keyboardType: KeyboardType = KeyboardType.Text,
    readOnly: Boolean = false,
    monospace: Boolean = false,
    revealPassword: Boolean = false,
    imeAction: ImeAction = ImeAction.Unspecified,
    onDone: (() -> Unit)? = null,
) {
    val colors = MaterialTheme.colorScheme
    val style = MaterialTheme.typography.bodyLarge.copy(
        color = colors.onSurface,
        fontFamily = if (monospace) FontFamily.Monospace else MaterialTheme.typography.bodyLarge.fontFamily,
    )
    Box(modifier) {
        if (state.text.isEmpty()) {
            Text(hint, style = style, color = colors.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        BasicTextField(
            state = state,
            modifier = if (lineLimits is TextFieldLineLimits.SingleLine) Modifier.fillMaxWidth() else Modifier.fillMaxSize(),
            textStyle = style,
            cursorBrush = SolidColor(colors.primary),
            lineLimits = lineLimits,
            readOnly = readOnly,
            keyboardOptions = KeyboardOptions(keyboardType = keyboardType, imeAction = imeAction),
            onKeyboardAction = onDone?.let { action -> { action() } },
            outputTransformation = if (keyboardType == KeyboardType.Password && !revealPassword) {
                OutputTransformation { replace(0, length, "\u2022".repeat(length)) }
            } else null,
        )
    }
}

/** An existing label becomes an input in its place and stays there until saved or cancelled. */
@Composable
internal fun InlineEditor(
    label: String,
    initial: String,
    cancel: () -> Unit,
    save: (String) -> Unit,
    keyboardType: KeyboardType = KeyboardType.Text,
    valid: (String) -> Boolean = { it.isNotBlank() },
    enabled: Boolean = true,
    onValueChange: ((String) -> Unit)? = null,
) {
    val field = rememberTextFieldState(initial)
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    var revealPassword by remember { mutableStateOf(false) }
    // Back ends the edit here instead of leaving the page underneath.
    BackHandler(enabled = enabled, onBack = cancel)
    LaunchedEffect(Unit) {
        focus.requestFocus()
        keyboard?.show()
    }
    val value = field.text.toString()
    LaunchedEffect(value) {
        onValueChange?.invoke(value)
    }
    Column(
        Modifier.fillMaxWidth().inputFrame().padding(start = 12.dp, top = 6.dp, end = 2.dp),
    ) {
        InputCaption(label)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
            Box(Modifier.weight(1f)) {
                InputField(
                    field,
                    label,
                    Modifier.focusRequester(focus),
                    keyboardType = keyboardType,
                    readOnly = !enabled,
                    revealPassword = revealPassword,
                    imeAction = ImeAction.Done,
                    onDone = { if (enabled && valid(value)) save(value) },
                )
            }
            if (keyboardType == KeyboardType.Password) {
                IconButton(onClick = { revealPassword = !revealPassword }, enabled = enabled) {
                    Icon(
                        if (revealPassword) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                        stringResource(if (revealPassword) R.string.action_hide_password else R.string.action_show_password),
                    )
                }
            }
            IconButton(onClick = cancel, enabled = enabled) {
                Icon(Icons.Outlined.Close, stringResource(R.string.action_cancel))
            }
            IconButton(onClick = { save(value) }, enabled = enabled && valid(value)) {
                Icon(Icons.Outlined.Check, stringResource(R.string.action_save))
            }
        }
    }
}

@Composable
internal fun EditableValue(
    label: String,
    value: String,
    change: (String) -> Unit,
    modifier: Modifier = Modifier,
    supporting: String? = null,
    display: String = value,
    keyboardType: KeyboardType = KeyboardType.Text,
    valid: (String) -> Boolean = { it.isNotBlank() },
    initialOpen: Boolean = false,
) {
    var open by remember(initialOpen) { mutableStateOf(initialOpen) }
    var beforeOpen by remember { mutableStateOf(value) }
    Box(modifier) {
        if (open) {
            InlineEditor(
                label = label,
                initial = value,
                cancel = {
                    open = false
                    change(beforeOpen)
                },
                save = { next ->
                    open = false
                    change(next)
                },
                keyboardType = keyboardType,
                valid = valid,
                onValueChange = { next ->
                    // Always sync raw draft so clearing a field never leaves a stale single-char prefix.
                    change(next)
                },
            )
        } else {
            ListItem(
                headlineContent = { Text(label) },
                supportingContent = {
                    Text(listOfNotNull(display.takeIf(String::isNotBlank), supporting).joinToString("\n"))
                },
                modifier = Modifier.clickable {
                    beforeOpen = value
                    open = true
                },
            )
        }
    }
}
