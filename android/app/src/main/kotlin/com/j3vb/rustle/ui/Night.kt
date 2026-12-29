// The colours and fonts, dark (Night) or light, the same as on the desktop.
package com.j3vb.rustle.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import com.j3vb.rustle.core.AccountColour
import com.j3vb.rustle.core.Tag

object Night {
    /** The light colours are those of the desktop. Screens that read a colour draw again when this changes. */
    var light by mutableStateOf(false)

    val ground get() = pick(0xFF1B1D22, 0xFFFFFFFF)
    val panel get() = pick(0xFF1F2127, 0xFFF4F5F7)
    val bar get() = pick(0xFF23262D, 0xFFECEEF1)
    val fieldBorder get() = pick(0xFF3A3F48, 0xFFB9BFC8)
    val border get() = pick(0xFF31353D, 0xFFD3D7DE)
    val rowBorder get() = pick(0xFF262930, 0xFFECEEF1)
    val selected get() = pick(0xFF2C3340, 0xFFD9E4F4)
    val text get() = pick(0xFFD6D9DE, 0xFF1F2328)
    val muted get() = pick(0xFF8A919C, 0xFF646B76)
    val accent get() = pick(0xFFE8914F, 0xFFB85A17)
    val accentSoft get() = pick(0xFF3A2E25, 0xFFFBE6D4)
    val note get() = pick(0xFF2A2520, 0xFFFBF1E6)
    val ok get() = pick(0xFF7FC77A, 0xFF2B7A30)
    val error get() = pick(0xFFF28B82, 0xFFC0261D)
    val blue get() = pick(0xFF6CA6F0, 0xFF275CA6)
    val purple get() = pick(0xFFB48CF0, 0xFF6C45B5)
    val green get() = pick(0xFF6CC79A, 0xFF226E46)
    val amber get() = pick(0xFFE0B44C, 0xFF80600C)
    val badge get() = pick(0xFF2A2D35, 0xFFE6E9EE)
    val paper = Color.White
    val onPaper = Color(0xFF444444)
    val scam get() = pick(0xFF3A2224, 0xFFFDECEA)
    val scamBorder get() = pick(0xFF7A3A3A, 0xFFE8A39D)
    val scamText get() = pick(0xFFEBC3C0, 0xFF5C1A15)

    fun pick(dark: Long, bright: Long) = Color(if (light) bright else dark)
}

/** The account colours as the desktop shows them. */
fun AccountColour.tint(): Color = when (this) {
    AccountColour.Amber -> Night.amber
    AccountColour.Orange -> Night.pick(0xFFE8914F, 0xFFA34E12)
    AccountColour.Red -> Night.pick(0xFFF28B82, 0xFFB5332A)
    AccountColour.Pink -> Night.pick(0xFFEE8FC0, 0xFFA8336F)
    AccountColour.Purple -> Night.purple
    AccountColour.Blue -> Night.blue
    AccountColour.Sky -> Night.pick(0xFF64C3E8, 0xFF0C6685)
    AccountColour.Teal -> Night.pick(0xFF5CC6B4, 0xFF0F6C5E)
    AccountColour.Green -> Night.green
    AccountColour.Grey -> Night.pick(0xFFA9B0BB, 0xFF525A66)
}

/** The colours of the desktop's tags. */
fun Tag.tint(): Color = when (this) {
    Tag.Urgent -> Color(0xFFE5484D)
    Tag.Work -> Color(0xFFF76B15)
    Tag.Personal -> Color(0xFFFFC53D)
    Tag.ToDo -> Color(0xFF30A46C)
    Tag.Later -> Color(0xFF0090FF)
    Tag.Waiting -> Color(0xFF8E4EC6)
    Tag.Family -> Color(0xFFD6409F)
    Tag.Money -> Color(0xFF12A594)
    Tag.Travel -> Color(0xFFAD7F58)
}

/** [text] for everything to read, [mono] for times and counts. */
@Immutable
data class Fonts(val text: FontFamily, val mono: FontFamily)

val LocalFonts = staticCompositionLocalOf { Fonts(FontFamily.SansSerif, FontFamily.Monospace) }

@Composable
fun NightTheme(fonts: Fonts, content: @Composable () -> Unit) {
    val base = if (Night.light) lightColorScheme() else darkColorScheme()
    val colours = base.copy(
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
