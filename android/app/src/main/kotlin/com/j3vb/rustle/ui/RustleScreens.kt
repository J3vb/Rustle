// Puts the screens together: the list with the folder menu, an open mail, adding an account, short notices.
package com.j3vb.rustle.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.j3vb.rustle.AddAccount
import com.j3vb.rustle.AppModel
import com.j3vb.rustle.core.OpenMail
import kotlinx.coroutines.launch

@Composable
fun RustleScreens(
    model: AppModel,
    clock: () -> Now,
    about: AboutApp,
    /** Tells the phone what its back gesture does, or that it should do its own thing. */
    back: @Composable (enabled: Boolean, onBack: () -> Unit) -> Unit,
    mailPage: @Composable (OpenMail, Modifier) -> Unit,
) {
    val shown by model.list.collectAsState()
    val place by model.place.collectAsState()
    val accounts by model.accounts.collectAsState()
    val adding by model.adding.collectAsState()
    val search by model.search.collectAsState()
    val settings by model.settings.settings.collectAsState()
    val settingsPage by model.settings.page.collectAsState()
    val sync by model.sync.collectAsState()
    val reading by model.reading.collectAsState()
    // Looked at again with each check for mail, so "today" is right after midnight too.
    val now = remember(sync, shown, reading) { clock() }
    val scroll = rememberLazyListState()
    val notices = remember { SnackbarHostState() }
    val drawer = rememberDrawerState(DrawerValue.Closed)
    val moves = rememberCoroutineScope()

    LaunchedEffect(model) {
        model.notices.collect {
            notices.currentSnackbarData?.dismiss()
            notices.showSnackbar(it)
        }
    }

    var sheet by remember { mutableStateOf<SheetPage?>(null) }
    val sheetActions = remember(model) {
        SheetActions(
            go = { sheet = it },
            markUnread = model::markUnread,
            clean = model::cleanView,
            junk = model::junk,
            move = model::move,
            tag = model::tag,
            snooze = { model.snooze(it.at.toEpochSecond(), comesBack(it.at)) },
        )
    }
    val inbox = remember(model) {
        InboxActions(
            folders = { moves.launch { drawer.open() } },
            search = model::startSearch,
            write = { model.say(notYet("Writing mail")) },
            filter = { model.show(it) },
            open = model::open,
            more = model::loadMore,
        )
    }
    val menu = remember(model) {
        MenuActions(
            goTo = {
                model.goTo(it)
                moves.launch { drawer.close() }
            },
            settings = {
                model.settings.open()
                moves.launch { drawer.snapTo(DrawerValue.Closed) }
            },
            addAccount = {
                model.addAccount()
                moves.launch { drawer.snapTo(DrawerValue.Closed) }
            },
        )
    }
    val mail = remember(model) {
        ReadingActions(
            back = model::close,
            archive = model::archive,
            delete = model::delete,
            flag = model::toggleFlag,
            more = { sheet = SheetPage.Actions },
            showPictures = model::showPictures,
            file = { model.say(notYet("Opening files")) },
            reply = { model.say(notYet("Writing mail")) },
            replyAll = { model.say(notYet("Writing mail")) },
            forward = { model.say(notYet("Writing mail")) },
        )
    }

    // Another folder or filter is another list: start at its top.
    val listed = shown?.asked?.copy(limit = 0)
    LaunchedEffect(listed) { if (listed != null) scroll.scrollToItem(0) }

    val density = LocalDensity.current
    val letters = Density(density.density, density.fontScale * settings.textSize.scale)
    CompositionLocalProvider(LocalDensity provides letters) {
        Box(Modifier.fillMaxSize()) {
            val add = adding
            val open = reading
            val find = search
            val page = settingsPage
            when {
                add != null -> AddAccountScreens(model, add, back)
                page != null -> {
                    // A new page starts at its top.
                    key(page) {
                        SettingsScreen(page, settings, accounts.orEmpty(), about, model.settings, model::addAccount)
                    }
                    back(true, model.settings::back)
                }
                open != null -> {
                    val page = sheet
                    // The mail behind the sheet is not there for a screen reader.
                    Box(if (page != null) Modifier.clearAndSetSemantics {} else Modifier) {
                        ReadingScreen(open, now, mail, mailPage)
                    }
                    if (page != null) {
                        val row = open.row
                        val about = SheetMail(open.clean != null, model.isJunk(row), row.tags, model.otherFolders(row))
                        MailSheet(page, about, now, sheetActions)
                    }
                    back(true) { if (sheet != null) sheet = null else model.close() }
                }
                find != null -> {
                    SearchScreen(find, accounts.orEmpty(), now, model::open, model::endSearch)
                    back(true, model::endSearch)
                }
                else -> {
                    // Until the new folder has answered, not the mail of the last one under its name.
                    val list = shown?.takeIf { it.asked.folder == place.folder }
                    ModalNavigationDrawer(
                        drawerContent = {
                            ModalDrawerSheet(
                                Modifier.width(316.dp),
                                drawerShape = RectangleShape,
                                drawerContainerColor = Night.panel,
                                drawerTonalElevation = 0.dp,
                            ) { FolderMenu(accounts.orEmpty(), place.folder, menu) }
                        },
                        drawerState = drawer,
                        scrimColor = Color.Black.copy(alpha = .55f),
                    ) {
                        val title = title(place.folder, accounts.orEmpty(), list?.list)
                        InboxScreen(title, list, place.filter, sync, now, scroll, inbox)
                    }
                    back(drawer.isOpen || place.folder != null) {
                        if (drawer.isOpen) moves.launch { drawer.close() } else model.goTo(null)
                    }
                }
            }
            SnackbarHost(notices, Modifier.align(Alignment.BottomCenter).safeDrawingPadding().padding(bottom = 72.dp)) {
                Snackbar(Modifier.padding(12.dp), containerColor = Night.selected) { Words(it.visuals.message) }
            }
        }
    }
}

@Composable
private fun AddAccountScreens(
    model: AppModel,
    adding: AddAccount,
    back: @Composable (enabled: Boolean, onBack: () -> Unit) -> Unit,
) {
    val form by adding.form.collectAsState()
    val choices = remember(adding) {
        ChoiceActions(
            fromComputer = { model.say(notYet("Scanning the code")) },
            gmail = { model.say(notYet("Gmail")) },
            outlook = { model.say(notYet("Outlook")) },
            otherMail = adding::otherMail,
            back = if (adding.first) null else adding::back,
        )
    }
    when (val open = form) {
        null -> ChooseAccountScreen(choices)
        else -> AccountFormScreen(open, adding)
    }
    back(form != null || !adding.first, adding::back)
}

private fun notYet(what: String) = "$what comes in a later version."
