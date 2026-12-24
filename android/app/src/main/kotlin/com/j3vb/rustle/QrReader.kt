// Finds a QR code in a picture of the camera. It never leaves the phone.
package com.j3vb.rustle

import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.nio.ByteBuffer

class QrReader {
    private val reader = QRCodeReader()
    private var grey = ByteArray(0)

    /** [light] is how light each dot is, in rows of [rowLength]. The camera may leave out the end of the last row. */
    fun read(light: ByteBuffer, rowLength: Int, width: Int, height: Int): String? {
        if (grey.size != rowLength * height) grey = ByteArray(rowLength * height)
        light.rewind()
        light.get(grey, 0, minOf(light.remaining(), grey.size))
        val picture = PlanarYUVLuminanceSource(grey, rowLength, height, 0, 0, width, height, false)
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(picture)), HINTS).text
        } catch (_: ReaderException) {
            null
        }
    }

    private companion object {
        val HINTS = mapOf(DecodeHintType.TRY_HARDER to true)
    }
}
