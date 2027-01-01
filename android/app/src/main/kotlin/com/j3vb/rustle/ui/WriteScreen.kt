// Writing a mail: who it is for in one line at the top, room to type, and Send right above the keyboard.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.Editor
import com.j3vb.rustle.Line
import com.j3vb.rustle.WriteModel
import com.j3vb.rustle.Writing
import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.DraftFile
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.people

@Composable
fun WriteScreen(
    writing: Writing,
    accounts: List<Account>,
    model: WriteModel,
    onAttach: () -> Unit,
) = Box(Modifier.fillMaxSize()) {
    var editor by remember(writing.rewritten) { mutableStateOf(model.editor) }
    val body = remember { FocusRequester() }
    // Always from the newest text: the keyboard can send two changes before the screen is drawn again.
    val change = { step: (Editor) -> Editor ->
        editor = step(editor)
        model.editor = editor
        model.text(editor.text, editor.parts)
    }
    // The mail behind a sheet is not there for a screen reader.
    Box(if (writing.linking || writing.forgotFile) Modifier.clearAndSetSemantics {} else Modifier) {
        Mail(writing, accounts, model, editor, change, body, onAttach)
    }
    if (writing.linking) {
        val place = remember { editor.linkPlace() }
        val now = remember { editor.select(place.first, place.last + 1).now.link.orEmpty() }
        val close: () -> Unit = {
            model.closeSheet()
            body.requestFocus()
        }
        LinkSheet(
            remember { editor.text.substring(place) }, now.removePrefix("mailto:"),
            { words, address ->
                change { it.link(place, words, address) }
                close()
            },
            close,
        )
    }
    if (writing.forgotFile) {
        val attach = {
            model.closeSheet()
            onAttach()
        }
        ForgotFileSheet(attach, { model.send(sure = true) }, model::closeSheet)
    }
}

@Composable
private fun Mail(
    writing: Writing,
    accounts: List<Account>,
    model: WriteModel,
    editor: Editor,
    onChange: ((Editor) -> Editor) -> Unit,
    body: FocusRequester,
    onAttach: () -> Unit,
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    var format by remember { mutableStateOf(false) }
    val draft = writing.draft
    val account = accounts.find { it.id == draft.account }
    TopBar {
        IconButton(Icons.close, "Close", onClick = model::back)
        Column(
            Modifier
                .weight(1f)
                .clickable(role = Role.Button) { model.showFields(!writing.allFields) }
                .heightIn(min = 48.dp),
            Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
        ) {
            Words(heading(writing), size = 15.sp, weight = FontWeight.SemiBold, lines = 1)
            Mono(listOfNotNull(account?.let { "from ${it.name}" }, draft.subject.ifBlank { null }).joinToString(" · "))
        }
        IconButton(Icons.delete, "Throw away", Night.muted, model::throwAway)
        IconButton(
            if (writing.allFields) Icons.up else Icons.down,
            if (writing.allFields) "Hide the fields" else "Show every field",
        ) { model.showFields(!writing.allFields) }
    }
    Column(
        Modifier
            .weight(1f)
            // The keyboard is part of these insets, so Send stays right above it.
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
            ),
    ) {
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState())) {
            if (writing.allFields) Fields(writing, accounts, model)
            Body(editor, body, start = draft.to.isNotEmpty(), onChange)
            draft.quote?.let { Quoted(it.from, it.text) }
        }
        if (draft.files.isNotEmpty()) Attached(draft.files, model::detach)
        if (writing.error != null) {
            Words(
                writing.error,
                Modifier.padding(16.dp, 8.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = Night.error,
            )
        }
        if (format) FormatRow(editor, onChange, model::link)
        Row(
            Modifier
                .fillMaxWidth()
                .background(Night.panel)
                .lineAbove(Night.border)
                .padding(start = 4.dp, end = 8.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(Icons.files, "Add a file", onClick = onAttach)
            FormatButton(format) { format = !format }
            Mono(
                when (writing.saved) {
                    true -> "Draft saved"
                    false -> "Not saved yet"
                    null -> ""
                },
                Modifier.weight(1f).padding(start = 4.dp),
            )
            SendButton(writing.busy) { model.send() }
        }
    }
}

private fun heading(writing: Writing): String {
    val people = writing.draft.run { to + cc + bcc }
    val first = people.firstOrNull() ?: return "New mail"
    val more = if (people.size > 1) " +${people.size - 1}" else ""
    return "To ${first.name ?: first.address}$more"
}

@Composable
private fun SendButton(sending: Boolean, onClick: () -> Unit) = Row(
    Modifier
        .clip(RoundedCornerShape(8.dp))
        .background(if (sending) Night.bar else Night.accent)
        .clickable(!sending, role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(horizontal = 22.dp),
    Arrangement.spacedBy(10.dp),
    Alignment.CenterVertically,
) {
    val colour = if (sending) Night.muted else Night.ground
    Icon(Icons.sent, null, Modifier.size(18.dp), colour)
    Words("Send", size = 15.sp, color = colour, weight = FontWeight.SemiBold, lines = 1)
}

@Composable
private fun Fields(writing: Writing, accounts: List<Account>, model: WriteModel) {
    val draft = writing.draft
    if (accounts.size > 1) {
        FieldLine("From") {
            for (account in accounts) Chip(account.name, account.id == draft.account) { model.from(account.id) }
        }
    }
    val lines = if (writing.copies) Line.entries else listOf(Line.To)
    for (line in lines) {
        FieldLine(line.name) {
            for (person in draft.people(line)) PersonChip(person) { model.remove(line, person) }
            // A new box after each person: the text that became the person is gone from it.
            key(draft.people(line).size) {
                PersonBox(writing.typing[line].orEmpty(), line, focus = line == Line.To && draft.to.isEmpty(), model)
            }
            if (line == Line.To && !writing.copies) {
                Box(
                    Modifier
                        .clickable(role = Role.Button, onClick = model::showCopies)
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 8.dp),
                    contentAlignment = Alignment.Center,
                ) { Words("Cc Bcc", size = 13.sp, color = Night.muted) }
            }
        }
        if (writing.typing[line].orEmpty().isNotBlank()) {
            for (person in writing.suggestions.take(5)) Suggestion(person) { model.add(line, person) }
        }
    }
    FieldLine("Subject") {
        var text by remember { mutableStateOf(draft.subject) }
        BasicTextField(
            text,
            {
                text = it
                model.subject(it)
            },
            Modifier.weight(1f).semantics { contentDescription = "Subject" },
            singleLine = true,
            textStyle = typed(),
            cursorBrush = SolidColor(Night.accent),
            keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences, imeAction = ImeAction.Next),
        )
    }
}

@Composable
private fun typed() = TextStyle(Night.text, 15.sp, fontFamily = LocalFonts.current.text, lineHeight = 22.sp)

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun FieldLine(label: String, content: @Composable RowScope.() -> Unit) = Row(
    Modifier.fillMaxWidth().lineBelow(Night.rowBorder).padding(start = 16.dp, end = 8.dp),
) {
    Box(Modifier.heightIn(min = 48.dp).widthIn(min = 60.dp), contentAlignment = Alignment.CenterStart) {
        Words(label, Modifier.padding(end = 10.dp).clearAndSetSemantics {}, 13.sp, Night.muted, lines = 1)
    }
    FlowRow(
        Modifier.weight(1f).heightIn(min = 48.dp),
        Arrangement.spacedBy(6.dp),
        Arrangement.Center,
        content = content,
    )
}

@Composable
private fun PersonChip(person: Person, onRemove: () -> Unit) {
    val name = person.name ?: person.address
    Box(
        Modifier
            .clickable(role = Role.Button, onClick = onRemove)
            .semantics { contentDescription = "Remove $name" }
            .heightIn(min = 48.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier
                .background(Night.selected, CircleShape)
                .heightIn(min = 32.dp)
                .padding(start = 12.dp, end = 8.dp),
            Arrangement.spacedBy(6.dp),
            Alignment.CenterVertically,
        ) {
            Words(name, Modifier.widthIn(max = 200.dp), 13.sp, lines = 1)
            Icon(Icons.close, null, Modifier.size(14.dp), Night.muted)
        }
    }
}

@Composable
private fun RowScope.PersonBox(value: String, line: Line, focus: Boolean, model: WriteModel) {
    var text by remember { mutableStateOf(value) }
    val here = remember { FocusRequester() }
    var was by remember { mutableStateOf(false) }
    if (focus) LaunchedEffect(Unit) { here.requestFocus() }
    Box(Modifier.weight(1f).widthIn(min = 120.dp).heightIn(min = 48.dp), contentAlignment = Alignment.CenterStart) {
        BasicTextField(
            text,
            {
                text = it
                model.type(line, it)
            },
            Modifier
                .fillMaxWidth()
                .focusRequester(here)
                .onFocusChanged {
                    if (was && !it.isFocused) model.leave(line)
                    was = it.isFocused
                }
                .semantics { contentDescription = line.name },
            singleLine = true,
            textStyle = typed(),
            cursorBrush = SolidColor(Night.accent),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Next),
            keyboardActions = KeyboardActions(onNext = {
                model.leave(line)
                defaultKeyboardAction(ImeAction.Next)
            }),
        )
    }
}

@Composable
private fun Suggestion(person: Person, onClick: () -> Unit) = Column(
    Modifier
        .fillMaxWidth()
        .background(Night.bar)
        .lineBelow(Night.border)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 52.dp)
        .padding(horizontal = 16.dp, vertical = 6.dp),
    Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
) {
    Words(person.name ?: person.address, lines = 1)
    if (person.name != null) Mono(person.address)
}

/** [start]: the cursor goes here at once, because it is clear who the mail is for. */
@Composable
private fun Body(editor: Editor, here: FocusRequester, start: Boolean, onChange: ((Editor) -> Editor) -> Unit) {
    // The word that the keyboard still works on. It is no longer that once something else changed the text.
    var composing by remember { mutableStateOf<TextFieldValue?>(null) }
    val same = composing?.run { text == editor.text && selection.min == editor.start && selection.max == editor.end }
    val value = composing?.takeIf { same == true } ?: TextFieldValue(editor.text, TextRange(editor.start, editor.end))
    if (start) LaunchedEffect(Unit) { here.requestFocus() }
    BasicTextField(
        value,
        { new ->
            composing = new
            onChange { old ->
                val typed = if (new.text == old.text) old else old.type(new.text, new.selection.max)
                // In a list the text can be another one than the keyboard made, with its own cursor.
                if (typed.text == new.text) typed.select(new.selection.start, new.selection.end) else typed
            }
        },
        Modifier.fillMaxWidth().focusRequester(here).semantics { contentDescription = "Your mail" },
        textStyle = typed(),
        cursorBrush = SolidColor(Night.accent),
        keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences),
        visualTransformation = Drawn(editor.parts),
        decorationBox = { field ->
            // The room under the text is part of the field, so a tap there starts typing.
            Box(Modifier.fillMaxWidth().heightIn(min = 160.dp).padding(16.dp, 18.dp)) { field() }
        },
    )
}

@Composable
private fun ColumnScope.Quoted(from: String, text: String) {
    var open by remember { mutableStateOf(false) }
    Row(
        Modifier
            .clickable(role = Role.Button) { open = !open }
            .semantics { contentDescription = if (open) "Hide the mail of $from" else "Show the mail of $from" }
            .heightIn(min = 48.dp)
            .padding(horizontal = 16.dp),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        Box(Modifier.border(1.dp, Night.border, RoundedCornerShape(6.dp)).padding(10.dp, 4.dp)) {
            Words("···", size = 13.sp, color = Night.muted)
        }
        Words("Mail of $from", size = 13.sp, color = Night.muted, lines = 1)
    }
    if (open) Words(text, Modifier.padding(start = 16.dp, end = 16.dp, bottom = 16.dp), 13.sp, Night.muted)
}

@Composable
private fun Attached(files: List<DraftFile>, onRemove: (DraftFile) -> Unit) = LazyRow(
    Modifier.fillMaxWidth().padding(vertical = 8.dp),
    contentPadding = PaddingValues(horizontal = 12.dp),
    horizontalArrangement = Arrangement.spacedBy(8.dp),
) {
    items(files) { file ->
        FileButton(file.name, file.mime, file.size, "Remove ${file.name}", { onRemove(file) }) {
            Icon(Icons.close, null, Modifier.size(16.dp), Night.muted)
        }
    }
}
