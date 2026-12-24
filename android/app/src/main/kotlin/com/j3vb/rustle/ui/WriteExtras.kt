// What the writing screen shows when asked: the row with bold, lists and links, and its two sheets.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.Editor
import com.j3vb.rustle.Mark
import com.j3vb.rustle.core.StyledPart
import com.j3vb.rustle.linkAddress

@Composable
fun FormatRow(editor: Editor, onChange: ((Editor) -> Editor) -> Unit, onLink: () -> Unit) = Row(
    Modifier.fillMaxWidth().background(Night.panel).lineAbove(Night.border),
    Arrangement.SpaceAround,
    Alignment.CenterVertically,
) {
    val now = editor.now
    ToggleButton("Bold", now.bold, { onChange { it.toggle(Mark.Bold) } }) { Glyph(Icons.bold, it) }
    ToggleButton("Italic", now.italic, { onChange { it.toggle(Mark.Italic) } }) { Glyph(Icons.italic, it) }
    ToggleButton("Underline", now.underline, { onChange { it.toggle(Mark.Underline) } }) {
        Glyph(Icons.underline, it)
    }
    IconButton(Icons.list, "List") { onChange { it.toggleList() } }
    ToggleButton("Link", now.link != null, onLink) { Glyph(Icons.link, it) }
}

/** The button that shows and hides the row. */
@Composable
fun FormatButton(on: Boolean, onClick: () -> Unit) = ToggleButton("Bold, lists and links", on, onClick) {
    Words("Aa", Modifier.clearAndSetSemantics {}, 18.sp, it, FontWeight.Medium, lines = 1)
}

@Composable
private fun Glyph(icon: ImageVector, tint: Color) = Icon(icon, null, Modifier.size(21.dp), tint)

@Composable
private fun ToggleButton(label: String, on: Boolean, onClick: () -> Unit, content: @Composable (Color) -> Unit) = Box(
    Modifier
        .size(48.dp)
        .toggleable(on, role = Role.Switch) { onClick() }
        .semantics { contentDescription = label },
    contentAlignment = Alignment.Center,
) {
    Box(
        Modifier.size(40.dp, 36.dp).background(if (on) Night.accentSoft else Color.Transparent, BUTTON),
        contentAlignment = Alignment.Center,
    ) { content(if (on) Night.accent else Night.text) }
}

/** [address] is empty for a new link. [onDone] gets no address when the link has to go. */
@Composable
fun LinkSheet(words: String, address: String, onDone: (String, String?) -> Unit, onClose: () -> Unit) =
    Sheet("Link", onClose) {
        var shown by remember { mutableStateOf(words) }
        var typed by remember { mutableStateOf(address) }
        var wrong by remember { mutableStateOf(false) }
        val first = remember { FocusRequester() }
        LaunchedEffect(Unit) { first.requestFocus() }
        Column(Modifier.padding(top = 6.dp), Arrangement.spacedBy(12.dp)) {
            Field("Words in the mail", shown, { shown = it }, modifier = here(words.isEmpty(), first))
            Field(
                "Web address", typed,
                {
                    typed = it
                    wrong = false
                },
                KeyboardType.Uri, modifier = here(words.isNotEmpty(), first), hint = "example.com",
            )
            if (wrong) Problem("This is not a web address.")
            WideButton("Put it in", main = true) {
                val whole = linkAddress(typed)
                if (whole == null) wrong = true else onDone(shown.ifBlank { typed.trim() }, whole)
            }
            if (address.isNotEmpty()) WideButton("Remove the link") { onDone(words, null) }
        }
    }

private fun here(yes: Boolean, first: FocusRequester) = if (yes) Modifier.focusRequester(first) else Modifier

@Composable
fun ForgotFileSheet(onAttach: () -> Unit, onSend: () -> Unit, onClose: () -> Unit) =
    Sheet("Did you forget a file?", onClose) {
        val keyboard = LocalFocusManager.current
        LaunchedEffect(Unit) { keyboard.clearFocus() }
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Words(
                "Your mail speaks of an attachment, but nothing is attached.",
                Modifier.padding(start = 4.dp, end = 4.dp, bottom = 6.dp),
                color = Night.muted, lineHeight = 21.sp,
            )
            WideButton("Add a file", Icons.files, main = true, onAttach)
            WideButton("Send without a file", Icons.sent, onClick = onSend)
        }
    }

@Composable
private fun WideButton(text: String, icon: ImageVector? = null, main: Boolean = false, onClick: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .clip(BUTTON)
        .background(if (main) Night.accent else Night.bar)
        .border(1.dp, if (main) Night.accent else Night.fieldBorder, BUTTON)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 52.dp)
        .padding(horizontal = 14.dp),
    Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
    Alignment.CenterVertically,
) {
    val colour = if (main) Night.ground else Night.text
    if (icon != null) Icon(icon, null, Modifier.size(20.dp), colour)
    Words(text, size = 15.sp, color = colour, weight = FontWeight.SemiBold)
}

/**
 * Draws the parts over the plain text of the field. The field itself never holds them: another text
 * in it than the keyboard knows would start the keyboard again at every letter.
 */
class Drawn(private val parts: List<StyledPart>) : VisualTransformation {
    override fun filter(text: AnnotatedString): TransformedText {
        val spans = parts.filter { it.start < text.length }.map { part ->
            val style = SpanStyle(
                color = if (part.link != null) Night.accent else Color.Unspecified,
                fontWeight = if (part.bold) FontWeight.Bold else null,
                fontStyle = if (part.italic) FontStyle.Italic else null,
                textDecoration = if (part.underline || part.link != null) TextDecoration.Underline else null,
            )
            AnnotatedString.Range(style, part.start, minOf(part.end, text.length))
        }
        return TransformedText(AnnotatedString(text.text, text.spanStyles + spans), OffsetMapping.Identity)
    }

    override fun equals(other: Any?) = other is Drawn && other.parts == parts

    override fun hashCode() = parts.hashCode()
}

private val BUTTON = RoundedCornerShape(8.dp)
