// The choices under Settings that belong to this phone, and which settings screen is open.
package com.j3vb.rustle

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** The same steps as on the desktop. They come on top of the text size of the phone itself. */
enum class TextSize(val scale: Float) { Small(.875f), Normal(1f), Large(1.125f), ExtraLarge(1.25f) }

enum class MarkRead { AtOnce, AfterAMoment }

/** How long a sent mail waits, so it can be taken back. */
enum class UndoSend(val seconds: Int) { Off(0), Five(5), Ten(10), Twenty(20), Thirty(30) }

/** [Phone]: light or dark, as the phone itself is set. */
enum class Theme {
    Dark, Light, Phone;

    fun isLight(phoneIsDark: Boolean) = this == Light || (this == Phone && !phoneIsDark)
}

/** How much of the text of a mail stands under its subject in the list. */
enum class PreviewLines(val lines: Int) { Off(0), One(1), Two(2) }

/** Counted from leaving Rustle. */
enum class LockAfter(val millis: Long) {
    AtOnce(0), OneMinute(60_000), FiveMinutes(300_000), FifteenMinutes(900_000)
}

/** What a swipe over a mail in the list does. */
enum class SwipeAction { Archive, Delete, Read, Flag, Move, Snooze, Nothing }

data class Settings(
    val textSize: TextSize = TextSize.Normal,
    val markRead: MarkRead = MarkRead.AtOnce,
    /** Off, because the sender can see that and when the mail was opened. */
    val alwaysShowPictures: Boolean = false,
    /** Ask for a fingerprint, a face or the PIN of the phone before the mail shows. */
    val lock: Boolean = false,
    val lockAfter: LockAfter = LockAfter.OneMinute,
    /** Look for a newer Rustle once a day. Off: only when asked under Help. */
    val updatesByThemselves: Boolean = true,
    val swipeRight: SwipeAction = SwipeAction.Archive,
    val swipeLeft: SwipeAction = SwipeAction.Delete,
    val undoSend: UndoSend = UndoSend.Ten,
    val theme: Theme = Theme.Dark,
    val preview: PreviewLines = PreviewLines.One,
    /** Look for mail while Rustle is closed and tell about it. */
    val notifications: Boolean = true,
)

/** Where the choices are kept. */
interface SettingsFile {
    fun read(name: String): String?

    fun write(name: String, value: String)
}

class InMemory : SettingsFile {
    private val values = mutableMapOf<String, String>()

    override fun read(name: String) = values[name]

    override fun write(name: String, value: String) {
        values[name] = value
    }
}

enum class SettingsPage { Groups, Reading, Mail, Privacy, Accounts, Help }

class SettingsModel(private val file: SettingsFile) {
    private val now = MutableStateFlow(load())
    private val at = MutableStateFlow<SettingsPage?>(null)

    val settings: StateFlow<Settings> = now.asStateFlow()

    /** Null while the settings are closed. */
    val page: StateFlow<SettingsPage?> = at.asStateFlow()

    fun open(page: SettingsPage = SettingsPage.Groups) {
        at.value = page
    }

    /** From a group to the groups, from the groups to the mail. */
    fun back() {
        at.value = if (at.value == SettingsPage.Groups) null else SettingsPage.Groups
    }

    fun close() {
        at.value = null
    }

    fun textSize(size: TextSize) = keep(now.value.copy(textSize = size))

    fun markRead(moment: MarkRead) = keep(now.value.copy(markRead = moment))

    fun alwaysShowPictures(on: Boolean) = keep(now.value.copy(alwaysShowPictures = on))

    fun lock(on: Boolean) = keep(now.value.copy(lock = on))

    fun lockAfter(time: LockAfter) = keep(now.value.copy(lockAfter = time))

    fun updatesByThemselves(on: Boolean) = keep(now.value.copy(updatesByThemselves = on))

    fun swipeRight(action: SwipeAction) = keep(now.value.copy(swipeRight = action))

    fun swipeLeft(action: SwipeAction) = keep(now.value.copy(swipeLeft = action))

    fun notifications(on: Boolean) = keep(now.value.copy(notifications = on))

    fun undoSend(wait: UndoSend) = keep(now.value.copy(undoSend = wait))

    fun theme(theme: Theme) = keep(now.value.copy(theme = theme))

    fun preview(lines: PreviewLines) = keep(now.value.copy(preview = lines))

    private fun keep(new: Settings) {
        now.value = new
        file.write("text size", new.textSize.name)
        file.write("mark read", new.markRead.name)
        file.write("always show pictures", new.alwaysShowPictures.toString())
        file.write("lock", new.lock.toString())
        file.write("lock after", new.lockAfter.name)
        file.write("updates by themselves", new.updatesByThemselves.toString())
        file.write("swipe right", new.swipeRight.name)
        file.write("swipe left", new.swipeLeft.name)
        file.write("undo send", new.undoSend.name)
        file.write("theme", new.theme.name)
        file.write("preview", new.preview.name)
        file.write("notifications", new.notifications.toString())
    }

    /** What another version wrote and this one does not know stays standard. The rest is kept. */
    private fun load(): Settings {
        val standard = Settings()
        return Settings(
            TextSize.entries.find { it.name == file.read("text size") } ?: standard.textSize,
            MarkRead.entries.find { it.name == file.read("mark read") } ?: standard.markRead,
            file.read("always show pictures")?.toBooleanStrictOrNull() ?: standard.alwaysShowPictures,
            file.read("lock")?.toBooleanStrictOrNull() ?: standard.lock,
            LockAfter.entries.find { it.name == file.read("lock after") } ?: standard.lockAfter,
            file.read("updates by themselves")?.toBooleanStrictOrNull() ?: standard.updatesByThemselves,
            SwipeAction.entries.find { it.name == file.read("swipe right") } ?: standard.swipeRight,
            SwipeAction.entries.find { it.name == file.read("swipe left") } ?: standard.swipeLeft,
            UndoSend.entries.find { it.name == file.read("undo send") } ?: standard.undoSend,
            Theme.entries.find { it.name == file.read("theme") } ?: standard.theme,
            PreviewLines.entries.find { it.name == file.read("preview") } ?: standard.preview,
            file.read("notifications")?.toBooleanStrictOrNull() ?: standard.notifications,
        )
    }
}
