package com.j3vb.rustle

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LockModelTest {
    private var now = 0L
    private val settings = SettingsModel(InMemory())

    private fun lock(after: LockAfter = LockAfter.OneMinute): LockModel {
        settings.lock(true)
        settings.lockAfter(after)
        return LockModel(settings.settings) { now }
    }

    private val LockModel.shut: Boolean get() = locked.value

    @Test
    fun itIsOffUntilChosen() {
        val lock = LockModel(settings.settings) { now }
        lock.left()
        now += 3_600_000
        lock.returned()
        assertFalse(lock.shut)
        assertFalse(lock.asksByItself())
    }

    @Test
    fun aFreshStartIsLocked() {
        val lock = lock()
        assertTrue(lock.shut)
        assertTrue(lock.asksByItself())
        lock.asking()
        lock.unlock()
        assertFalse(lock.shut)
    }

    @Test
    fun turningItOnDoesNotLockAtOnce() {
        val lock = LockModel(settings.settings) { now }
        settings.lock(true)
        assertFalse(lock.shut)
        lock.left()
        now += 60_000
        lock.returned()
        assertTrue(lock.shut)
    }

    @Test
    fun aShortLookElsewhereDoesNotLock() {
        val lock = lock().apply { unlock() }
        lock.left()
        now += 59_000
        lock.returned()
        assertFalse(lock.shut)
        now += 59_000
        lock.returned()
        assertFalse("only the time away counts", lock.shut)
    }

    @Test
    fun atOnceIsLockedBeforeComingBack() {
        val lock = lock(LockAfter.AtOnce).apply { unlock() }
        lock.left()
        assertTrue(lock.shut)
        lock.returned()
        assertTrue(lock.asksByItself())
    }

    @Test
    fun afterCancelItWaitsForTheButtonUntilTheNextVisit() {
        val lock = lock()
        lock.asking()
        lock.notUnlocked(null, again = false)
        assertTrue(lock.shut)
        assertFalse(lock.asksByItself())
        lock.left()
        lock.returned()
        assertTrue(lock.asksByItself())
    }

    @Test
    fun aQuestionThatThePhoneTookAwayComesBack() {
        val lock = lock()
        lock.asking()
        lock.left()
        lock.notUnlocked(null, again = true)
        lock.returned()
        assertTrue(lock.asksByItself())
    }

    /** The PIN screen covers the app, so the app is "left" while the phone asks. */
    @Test
    fun thePinScreenOfThePhoneDoesNotLockAgain() {
        for (yesFirst in listOf(true, false)) {
            val lock = lock(LockAfter.AtOnce)
            lock.asking()
            lock.left()
            if (yesFirst) lock.unlock()
            lock.returned()
            assertFalse("no second question", lock.asksByItself())
            if (!yesFirst) lock.unlock()
            assertFalse(lock.shut)
        }
    }

    @Test
    fun cancelOnThePinScreenDoesNotAskAgainByItself() {
        val lock = lock()
        lock.asking()
        lock.left()
        lock.notUnlocked(null, again = false)
        lock.returned()
        assertFalse(lock.asksByItself())
    }

    @Test
    fun theReasonShowsUntilTheNextTry() {
        val lock = lock()
        lock.asking()
        lock.notUnlocked("Too many attempts.", again = false)
        assertEquals("Too many attempts.", lock.problem.value)
        lock.asking()
        assertNull(lock.problem.value)
    }
}
