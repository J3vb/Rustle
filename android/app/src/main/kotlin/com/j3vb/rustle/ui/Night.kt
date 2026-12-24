// The colours and fonts of the Night look, the same as on the desktop.
package com.j3vb.rustle.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily

object Night {
    val ground = Color(0xFF1B1D22)
    val panel = Color(0xFF1F2127)
    val bar = Color(0xFF23262D)
    val border = Color(0xFF31353D)
    val rowBorder = Color(0xFF262930)
    val selected = Color(0xFF2C3340)
    val text = Color(0xFFD6D9DE)
    val muted = Color(0xFF8A919C)
    val accent = Color(0xFFE8914F)
    val accentSoft = Color(0xFF3A2E25)
    val note = Color(0xFF2A2520)
    val ok = Color(0xFF7FC77A)
    val error = Color(0xFFF28B82)
    val paper = Color.White
    val onPaper = Color(0xFF444444)
}

/** [text] for everything to read, [mono] for times and counts. */
@Immutable
data class Fonts(val text: FontFamily, val mono: FontFamily)

val LocalFonts = staticCompositionLocalOf { Fonts(FontFamily.SansSerif, FontFamily.Monospace) }

@Composable
fun NightTheme(fonts: Fonts, content: @Composable () -> Unit) {
    val colours = darkColorScheme(
        primary = Night.accent,
        onPrimary = Night.ground,
        background = Night.ground,
        onBackground = Night.text,
        surface = Night.panel,
        onSurface = Night.text,
        inverseSurface = Night.bar,
        inverseOnSurface = Night.text,
        outline = Night.border,
        error = Night.error,
    )
    MaterialTheme(colorScheme = colours) {
        CompositionLocalProvider(LocalFonts provides fonts, content = content)
    }
}
