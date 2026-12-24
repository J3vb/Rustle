// Puts the screens together: the Inbox, an open mail on top of it, and short notices.
package com.j3vb.rustle.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.j3vb.rustle.AppModel
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.OpenMail

@Composable
fun RustleScreens(
    model: AppModel,
    clock: () -> Now,
    page: @Composable (OpenMail, Modifier) -> Unit,
) {
    val shown by model.inbox.collectAsState()
    val filter by model.filter.collectAsState()
    val sync by model.sync.collectAsState()
    val reading by model.reading.collectAsState()
    // Looked at again with each check for mail, so "today" is right after midnight too.
    val now = remember(sync, shown, reading) { clock() }
    val scroll = rememberLazyListState()
    val notices = remember { SnackbarHostState() }

    LaunchedEffect(model) {
        model.notices.collect {
            notices.currentSnackbarData?.dismiss()
            notices.showSnackbar(it)
        }
    }

    val inbox = remember(model) {
        InboxActions(
            folders = { model.say(notYet("The folder list")) },
            search = { model.say(notYet("Search")) },
            write = { model.say(notYet("Writing mail")) },
            filter = { model.show(it) },
            open = model::open,
            more = model::loadMore,
        )
    }
    val mail = remember(model) {
        ReadingActions(
            back = model::close,
            archive = model::archive,
            delete = model::delete,
            flag = model::toggleFlag,
            more = { model.say(notYet("This menu")) },
            showPictures = model::showPictures,
            reply = { model.say(notYet("Writing mail")) },
            replyAll = { model.say(notYet("Writing mail")) },
            forward = { model.say(notYet("Writing mail")) },
        )
    }

    // Another filter is another list: start at its top.
    val listed = shown?.asked?.filter
    LaunchedEffect(listed) { if (listed != null) scroll.scrollToItem(0) }

    Box(Modifier.fillMaxSize()) {
        when (val open = reading) {
            null -> InboxScreen(shown, filter, sync, now, scroll, inbox)
            else -> ReadingScreen(open, now, mail, page)
        }
        SnackbarHost(notices, Modifier.align(Alignment.BottomCenter).safeDrawingPadding().padding(bottom = 72.dp)) {
            Snackbar(Modifier.padding(12.dp), containerColor = Night.selected) { Words(it.visuals.message) }
        }
    }
}

private fun notYet(what: String) = "$what comes in a later version."
