// Searching: the box, below it where to look, the filters and the last searches, then the mail it finds.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.SearchModel
import com.j3vb.rustle.SearchText
import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.Tag
import com.j3vb.rustle.core.Where

@Composable
fun SearchScreen(
    search: SearchModel,
    accounts: List<Account>,
    now: Now,
    onOpen: (MailRow) -> Unit,
    onBack: () -> Unit,
    previewLines: Int,
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    val typed by search.typed.collectAsState()
    val where by search.where.collectAsState()
    val found by search.found.collectAsState()
    val recent by search.recent.collectAsState()
    TopBar {
        IconButton(Icons.back, "Back", onClick = onBack)
        SearchBox(typed, search, Modifier.weight(1f).padding(top = 6.dp, bottom = 6.dp, end = 8.dp))
    }
    val words = SearchModel.question(typed.text)
    Box(
        Modifier
            .weight(1f)
            // The keyboard is part of these insets.
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
            ),
    ) {
        when {
            typed.text.isBlank() -> SearchPanel(search, where, accounts, recent, now)
            words == null ->
                Words("Type a name or word after ${typed.text.trim()}", Modifier.padding(16.dp), color = Night.muted)
            else -> Column {
                Narrow(typed.text, search)
                val answer = found?.takeIf { it.question.words == words && it.question.where == where }
                if (answer != null) {
                    val list = answer.list
                    val count = list.rows.size.toString() + if (list.hasMore) "+" else ""
                    val mails = if (list.rows.size == 1) "mail" else "mails"
                    Mono("$count $mails in ${where.name(accounts)}", Modifier.padding(16.dp, 8.dp))
                    MailRows(
                        list.rows, "Nothing found in the mail on this phone", now, rememberLazyListState(),
                        onOpen = {
                            search.keep()
                            onOpen(it)
                        },
                        onEnd = search::loadMore,
                        previewLines = previewLines,
                    )
                }
            }
        }
    }
}

private val BOX = RoundedCornerShape(8.dp)

@Composable
private fun SearchBox(typed: SearchText, search: SearchModel, modifier: Modifier) {
    // Kept here as well, so fast typing does not wait for the model.
    var field by remember(typed.round) { mutableStateOf(TextFieldValue(typed.text, TextRange(typed.text.length))) }
    val focus = remember { FocusRequester() }
    val focused = LocalFocusManager.current
    // Back from a mail the results matter, not the keyboard.
    var here by remember { mutableStateOf(false) }
    LaunchedEffect(typed.round) {
        // The new text must be on the screen before the cursor can go to its end.
        withFrameNanos {}
        if (!here && SearchModel.question(typed.text) == null) focus.requestFocus()
    }
    Row(
        modifier
            .background(Night.ground, BOX)
            .border(1.dp, Night.accent, BOX)
            .heightIn(min = 48.dp)
            .padding(start = 12.dp),
        Arrangement.spacedBy(10.dp),
        Alignment.CenterVertically,
    ) {
        Icon(Icons.search, null, Modifier.size(18.dp), Night.muted)
        BasicTextField(
            field,
            {
                field = it
                if (it.text != typed.text) search.type(it.text)
            },
            Modifier
                .weight(1f)
                .focusRequester(focus)
                .onFocusChanged { here = it.isFocused }
                .semantics { contentDescription = "Search mail" },
            singleLine = true,
            textStyle = TextStyle(Night.text, 15.sp, fontFamily = LocalFonts.current.text),
            cursorBrush = SolidColor(Night.accent),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = {
                search.keep()
                focused.clearFocus()
            }),
        )
        if (typed.text.isNotEmpty()) IconButton(Icons.close, "Clear", Night.muted, search::clear)
    }
}

@Composable
private fun Narrow(text: String, search: SearchModel) = Row(
    Modifier
        .fillMaxWidth()
        .lineBelow(Night.border)
        .horizontalScroll(rememberScrollState())
        .padding(horizontal = 12.dp, vertical = 2.dp),
    Arrangement.spacedBy(8.dp),
) {
    val words = text.split(' ')
    for ((label, word) in listOf("Unread" to "is:unread", "Flagged" to "is:flagged", "Has file" to "has:file")) {
        Chip(label, word in words, Role.Checkbox) { search.toggle(word) }
    }
}

private enum class More { Date, Tag }

@Composable
private fun SearchPanel(search: SearchModel, where: Where, accounts: List<Account>, recent: List<String>, now: Now) {
    var more by remember { mutableStateOf<More?>(null) }
    fun open(one: More) {
        more = if (more == one) null else one
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
        Label("Look in")
        Chips {
            val all = accounts.map { Where.InAccount(it.id) }
            val places = listOf(Where.Everywhere) + all + Where.InFolder(search.folder)
            for (place in places) Chip(place.label(accounts), place == where) { search.look(place) }
        }
        Label("Add a filter")
        Chips {
            for ((label, text) in FILTERS) Chip(label, false, Role.Button) { search.add(text) }
            Chip("Date", more == More.Date, Role.Button) { open(More.Date) }
            Chip("Tag", more == More.Tag, Role.Button) { open(More.Tag) }
        }
        when (more) {
            More.Date -> Chips {
                for ((label, text) in dates(now)) Chip(label, false, Role.Button) { search.add(text) }
            }
            More.Tag -> Chips {
                for (tag in Tag.entries) Chip(tag.label(), false, Role.Button) { search.add("tag:${tag.name} ") }
            }
            null -> Unit
        }
        if (recent.isNotEmpty()) Label("Recent")
        for (words in recent) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier
                        .weight(1f)
                        .clickable(role = Role.Button) { search.run(words) }
                        .heightIn(min = 48.dp)
                        .padding(start = 16.dp),
                    Arrangement.spacedBy(12.dp),
                    Alignment.CenterVertically,
                ) {
                    Icon(Icons.clock, null, Modifier.size(18.dp), Night.muted)
                    Words(words, lines = 1)
                }
                IconButton(Icons.close, "Forget $words", Night.muted) { search.forget(words) }
            }
        }
    }
}

private val FILTERS = listOf(
    "From…" to "from:",
    "To…" to "to:",
    "Subject…" to "subject:",
    "Has file" to "has:file ",
    "Unread" to "is:unread ",
    "Flagged" to "is:flagged ",
)

private fun dates(now: Now) = listOf(
    "Today" to "after:today ",
    "Last 7 days" to "after:7d ",
    "Last 30 days" to "after:30d ",
    "This year" to "after:${now.local(now.seconds).year}-01-01 ",
)

private fun Where.label(accounts: List<Account>): String = when (this) {
    Where.Everywhere -> "All accounts"
    is Where.InAccount -> accounts.find { it.id == id }?.name ?: "This account"
    is Where.InFolder -> if (id == null) "Inboxes" else "This folder"
}

/** The same in a sentence: "4 mails in all accounts". */
private fun Where.name(accounts: List<Account>): String =
    if (this is Where.InAccount) label(accounts) else label(accounts).replaceFirstChar(Char::lowercase)

@Composable
private fun Label(text: String) =
    Words(text, Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp).semantics { heading() }, 13.sp, Night.muted)

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Chips(content: @Composable () -> Unit) =
    FlowRow(Modifier.padding(horizontal = 16.dp), Arrangement.spacedBy(8.dp)) { content() }
