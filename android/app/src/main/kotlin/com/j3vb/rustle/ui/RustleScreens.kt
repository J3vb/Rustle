// Puts the screens together: the list with the folder menu, an open mail, adding an account, short notices.
package com.j3vb.rustle.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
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
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.j3vb.rustle.AddAccount
import com.j3vb.rustle.AppModel
import com.j3vb.rustle.SwipeAction
import com.j3vb.rustle.core.Answer
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.SignInProvider
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

@Composable
fun RustleScreens(
    model: AppModel,
    clock: () -> Now,
    about: AboutApp,
    /** Asks the phone for files to put in the mail that is being written. */
    onAttach: () -> Unit,
    camera: Camera,
    files: FileActions,
    /** Tells the phone what its back gesture does, or that it should do its own thing. */
    back: @Composable (enabled: Boolean, onBack: () -> Unit) -> Unit,
    mailPage: @Composable (OpenMail, Modifier) -> Unit,
) {
    val shown by model.list.collectAsState()
    val place by model.place.collectAsState()
    val accounts by model.accounts.collectAsState()
    val adding by model.adding.collectAsState()
    val pen by model.writing.collectAsState()
    val search by model.search.collectAsState()
    val settings by model.settings.settings.collectAsState()
    val settingsPage by model.settings.page.collectAsState()
    val editing by model.editing.collectAsState()
    val sync by model.sync.collectAsState()
    val update by model.updates.state.collectAsState()
    val later by model.updates.hidden.collectAsState()
    val reading by model.reading.collectAsState()
    val ticked by model.triage.picked.collectAsState()
    val undoable by model.triage.undoable.collectAsState()
    val pulling by model.pulling.collectAsState()
    val linkWarning by model.linkWarning.collectAsState()
    val signingAgain by model.signingAgain.collectAsState()
    // Looked at again with each check for mail, so "today" is right after midnight too.
    val now = remember(sync, shown, reading) { clock() }
    val scroll = rememberLazyListState()
    val notices = remember { SnackbarHostState() }
    val drawer = rememberDrawerState(DrawerValue.Closed)
    val moves = rememberCoroutineScope()

    LaunchedEffect(model) {
        // A new notice does not wait for the old one to go.
        // One with a set time can still have time left after the phone was turned.
        flow {
            model.held()?.let { emit(it) }
            emitAll(model.notices)
        }.collectLatest {
            val answer = if (it.stays == null) {
                val length = if (it.action == null) SnackbarDuration.Short else SnackbarDuration.Long
                notices.showSnackbar(it.text, it.action, duration = length)
            } else {
                withTimeoutOrNull(model.left(it)) {
                    notices.showSnackbar(it.text, it.action, duration = SnackbarDuration.Indefinite)
                }
            }
            model.done(it)
            if (answer == SnackbarResult.ActionPerformed) it.onAction()
        }
    }

    var sheet by remember { mutableStateOf<SheetPage?>(null) }
    var picked by remember { mutableStateOf<MailFile?>(null) }
    var listSheet by remember { mutableStateOf<ListSheetState?>(null) }
    fun pickedRows() = model.list.value?.list?.rows.orEmpty().filter { it.id in model.triage.picked.value }
    val listSheetActions = remember(model) {
        ListSheetActions(
            go = { listSheet = it },
            flag = model.triage::flag,
            junk = model.triage::junk,
            move = model.triage::move,
            snooze = { rows, it -> model.triage.snooze(rows, it.at.toEpochSecond(), comesBack(it.at)) },
            pickAll = { model.triage.pickAll(model.list.value?.list?.rows.orEmpty()) },
        )
    }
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
            write = model::write,
            filter = { model.show(it) },
            open = model::open,
            more = model::loadMore,
            refresh = model::pullToRefresh,
            pick = model.triage::pick,
            picking = PickActions(
                done = model.triage::unpick,
                archive = { model.triage.archive(pickedRows()) },
                delete = { model.triage.delete(pickedRows()) },
                read = { model.triage.read(pickedRows()) },
                more = { listSheet = ListSheetState(ListPage.More, pickedRows()) },
            ),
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
    val updates = remember(model, about) {
        UpdateActions(model.updates::download, about.install, model.updates::later)
    }
    val mail = remember(model) {
        ReadingActions(
            back = model::close,
            archive = model::archive,
            delete = model::delete,
            flag = model::toggleFlag,
            more = { sheet = SheetPage.Actions },
            showPictures = model::showPictures,
            file = { picked = it },
            reply = { model.answer(Answer.Reply) },
            replyAll = { model.answer(Answer.ReplyAll) },
            forward = { model.answer(Answer.Forward) },
            has = { model.neighbour(it) != null },
            go = { step ->
                sheet = null
                picked = null
                model.openNeighbour(step)
            },
            junk = { model.junk(true) },
            notScam = model::notAScam,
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
            val write = pen
            val page = settingsPage
            val edit = editing
            when {
                add != null -> AddAccountScreens(add, camera, about.openLink, back)
                edit != null -> key(edit) {
                    val form by edit.form.collectAsState()
                    // Until it is gone, the account as it was last seen.
                    val account = accounts.orEmpty().find { it.id == edit.account.id } ?: edit.account
                    if (form.servers == null) {
                        AccountScreen(account, form, edit, signingAgain == account.id) { model.signInAgain(account) }
                    } else {
                        AccountServersScreen(form, edit)
                    }
                    back(true, edit::back)
                }
                page != null -> {
                    // A new page starts at its top.
                    key(page) {
                        val list = AccountListActions(model::editAccount, model::addAccount)
                        SettingsScreen(
                            page, settings, accounts.orEmpty(), about, model.settings, list,
                            update, updates, model.updates::check,
                        )
                    }
                    back(true, model.settings::back)
                }
                write != null -> key(write) {
                    val writing by write.writing.collectAsState()
                    WriteScreen(writing, accounts.orEmpty(), write, onAttach)
                    back(true, write::back)
                }
                open != null -> {
                    val page = sheet
                    val file = picked
                    // The mail behind the sheet is not there for a screen reader.
                    val link = linkWarning
                    val covered = page != null || file != null || link != null
                    Box(if (covered) Modifier.clearAndSetSemantics {} else Modifier) {
                        ReadingScreen(open, now, mail, model.canJunk(open.row), mailPage)
                    }
                    if (page != null) {
                        val row = open.row
                        val about = SheetMail(open.clean != null, model.isJunk(row), row.tags, model.otherFolders(row))
                        MailSheet(page, about, now, sheetActions)
                    }
                    if (file != null) FileSheet(open.row.id, file, files) { picked = null }
                    if (link != null) {
                        val go = {
                            link.address?.let(about.openLink)
                            model.closeLinkWarning()
                        }
                        LinkSheet(link, go, model::closeLinkWarning)
                    }
                    back(true) {
                        when {
                            linkWarning != null -> model.closeLinkWarning()
                            picked != null -> picked = null
                            sheet != null -> sheet = null
                            else -> model.close()
                        }
                    }
                }
                find != null -> {
                    SearchScreen(find, accounts.orEmpty(), now, model::open, model::endSearch, settings.preview.lines)
                    back(true, model::endSearch)
                }
                else -> {
                    // Until the new folder has answered, not the mail of the last one under its name.
                    val list = shown?.takeIf { it.asked.folder == place.folder }
                    val ticks = list?.list?.rows.orEmpty().filter { it.id in ticked }
                    val swipes = { row: MailRow ->
                        fun side(action: SwipeAction) =
                            swipe(model, row, action) { page -> listSheet = ListSheetState(page, listOf(row)) }
                        Swipes(side(settings.swipeRight), side(settings.swipeLeft))
                    }
                    val asked = listSheet
                    val behind = if (asked != null) Modifier.clearAndSetSemantics {} else Modifier
                    ModalNavigationDrawer(
                        modifier = behind,
                        gesturesEnabled = ticks.isEmpty(),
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
                        val warnings = @Composable {
                            for (account in accounts.orEmpty().filter { it.needsSignIn }) {
                                SignedOutCard(account, signingAgain == account.id) {
                                    // A password is typed on the account's own page.
                                    if (account.password) model.editAccount(account) else model.signInAgain(account)
                                }
                            }
                        }
                        val lines = settings.preview.lines
                        InboxScreen(
                            title, list, place.filter, sync, now, scroll, inbox, ticks, pulling, swipes, lines, warnings,
                        ) {
                            if (update != later) UpdateCard(update, about.version, updates)
                        }
                    }
                    if (asked != null) {
                        val rows = asked.rows
                        val folders = model.foldersFor(rows)
                        ListSheet(asked, folders, rows.all(model::isJunk), now, listSheetActions)
                    }
                    back(asked != null || ticks.isNotEmpty() || drawer.isOpen || place.folder != null) {
                        when {
                            asked != null -> listSheet = null
                            ticks.isNotEmpty() -> model.triage.unpick()
                            drawer.isOpen -> moves.launch { drawer.close() }
                            else -> model.goTo(null)
                        }
                    }
                }
            }
            Column(Modifier.align(Alignment.BottomCenter).safeDrawingPadding().padding(bottom = 72.dp)) {
                val undo = undoable
                if (undo != null && open == null && write == null) {
                    NoticeBar(undo, "Undo", model.triage::undo, Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                }
                SnackbarHost(notices) {
                    NoticeBar(it.visuals.message, it.visuals.actionLabel, it::performAction)
                }
            }
        }
    }
}

@Composable
private fun AddAccountScreens(
    adding: AddAccount,
    camera: Camera,
    onLink: (String) -> Unit,
    back: @Composable (enabled: Boolean, onBack: () -> Unit) -> Unit,
) {
    val form by adding.form.collectAsState()
    val computer by adding.computer.collectAsState()
    val choices = remember(adding) {
        ChoiceActions(
            fromComputer = adding::fromComputer,
            gmail = { adding.signIn(SignInProvider.Google) },
            outlook = { adding.signIn(SignInProvider.Microsoft) },
            otherMail = { adding.otherMail() },
            back = if (adding.first) null else adding::back,
        )
    }
    val signIn by adding.signIn.collectAsState()
    val open = form
    val move = computer
    val browser = signIn
    when {
        move != null -> {
            val step by move.step.collectAsState()
            val actions = remember(move) {
                MoveActions(move::read, move::scanAgain, { adding.otherMail() }, adding::back, adding::ready)
            }
            FromComputerScreen(step, actions, camera)
        }
        browser != null -> {
            val now by browser.form.collectAsState()
            val ways = KeyWays(adding::fromComputer, browser::typeKey, { adding.otherMail(appPassword = true) }) {
                onLink("$WEBSITE/blob/main/docs/oauth-setup.md")
            }
            BrowserSignInScreen(now, browser, ways)
        }
        open != null -> AccountFormScreen(open, adding)
        else -> ChooseAccountScreen(choices)
    }
    back(form != null || computer != null || signIn != null || !adding.first, adding::back)
}

/** What [action] does to [row], or null when a swipe can not do that here. */
private fun swipe(
    model: AppModel,
    row: MailRow,
    action: SwipeAction,
    ask: (ListPage) -> Unit,
): Swipe? {
    val one = listOf(row)
    return when (action) {
        SwipeAction.Archive -> Swipe("Archive", Icons.archive, Night.ok) { model.triage.archive(one) }
            .takeIf { model.triage.canArchive(row) }
        SwipeAction.Delete -> Swipe("Delete", Icons.delete, Night.error) { model.triage.delete(one) }
        SwipeAction.Read -> Swipe(if (row.unread) "Read" else "Unread", Icons.mail, Night.blue) {
            model.triage.read(one)
        }
        SwipeAction.Flag -> Swipe(if (row.flagged) "Unflag" else "Flag", Icons.flag, Night.accent) {
            model.triage.flag(one)
        }
        SwipeAction.Move -> Swipe("Move", Icons.folder, Night.amber) { ask(ListPage.Folders) }
        SwipeAction.Snooze -> Swipe("Snooze", Icons.clock, Night.purple) { ask(ListPage.Snooze) }
        SwipeAction.Nothing -> null
    }
}

@Composable
private fun NoticeBar(text: String, button: String?, onClick: () -> Unit, modifier: Modifier = Modifier) =
    Snackbar(modifier.padding(12.dp), containerColor = Night.selected) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Words(text, Modifier.weight(1f))
            if (button != null) NoticeButton(button, onClick)
        }
    }

@Composable
private fun NoticeButton(text: String, onClick: () -> Unit) = Box(
    Modifier.clickable(role = Role.Button, onClick = onClick).heightIn(min = 48.dp).padding(horizontal = 14.dp),
    contentAlignment = Alignment.Center,
) { Words(text, color = Night.accent, weight = FontWeight.SemiBold, lines = 1) }
