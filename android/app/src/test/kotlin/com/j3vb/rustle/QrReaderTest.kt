package com.j3vb.rustle

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class QrReaderTest {
    private val text = "rustle-test:" + "aB3-_".repeat(24)

    /** What a camera gives: grey, off centre, rows longer than the picture, and the last row cut short. */
    private fun picture(turned: Boolean = false, light: Int = 200, dark: Int = 60): ByteBuffer {
        val code = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 420, 420)
        val dots = ByteArray(ROW * HEIGHT) { light.toByte() }
        for (y in 0 until 420) for (x in 0 until 420) {
            val on = if (turned) code[y, 419 - x] else code[x, y]
            if (on) dots[(y + 150) * ROW + x + 500] = dark.toByte()
        }
        return ByteBuffer.wrap(dots, 0, ROW * HEIGHT - (ROW - WIDTH)).slice()
    }

    @Test
    fun theCodeIsReadStraightAndTurned() {
        val reader = QrReader()
        assertEquals(text, reader.read(picture(), ROW, WIDTH, HEIGHT))
        assertEquals(text, reader.read(picture(turned = true), ROW, WIDTH, HEIGHT))
    }

    @Test
    fun aDimScreenIsReadToo() = assertEquals(text, QrReader().read(picture(light = 90, dark = 40), ROW, WIDTH, HEIGHT))

    @Test
    fun aPictureWithoutACodeGivesNothing() {
        val reader = QrReader()
        reader.read(picture(), ROW, WIDTH, HEIGHT)
        assertNull(reader.read(ByteBuffer.allocate(ROW * HEIGHT), ROW, WIDTH, HEIGHT))
    }

    private companion object {
        const val WIDTH = 1280
        const val HEIGHT = 720
        const val ROW = 1344
    }
}
