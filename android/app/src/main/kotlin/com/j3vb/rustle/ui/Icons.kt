// The icons of the design: thin lines on a 24 by 24 grid.
package com.j3vb.rustle.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

object Icons {
    val menu = icon("menu", "M4 7h16M4 12h16M4 17h16")
    val search = icon("search", circle(11f, 11f, 6.5f) + "M20 20l-4.2 -4.2")
    val back = icon("back", "M15 5l-7 7 7 7", mirrored = true)
    val archive = icon("archive", "M4 5h16v4H4zM5 9v10h14V9M10 13h4")
    val delete = icon("delete", "M4 7h16M9 7V4h6v3M6 7l1 13h10l1 -13")
    val flag = icon("flag", "M5 21V4h11l-2 4 2 4H5")
    val more = icon("more", circle(12f, 5.5f, 1.3f) + circle(12f, 12f, 1.3f) + circle(12f, 18.5f, 1.3f))
    val files = icon(
        "files",
        "M20 11.5l-7.8 7.8a5 5 0 0 1 -7 -7L13 4.5a3.3 3.3 0 0 1 4.7 4.7L10 17a1.7 1.7 0 0 1 -2.4 -2.4l7 -7",
    )
    val write = icon("write", "M4 20h4L19 9l-4 -4L4 16v4zM13.5 6.5l4 4", line = 2f)
    val pictures = icon(
        "pictures",
        "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z" + circle(12f, 12f, 2.8f),
    )
    val reply = icon("reply", "M10 7L4 12l6 5M4 12h10a6 6 0 0 1 6 6", mirrored = true)
    val replyAll = icon("replyAll", "M11 7l-5 5 5 5M7 7l-5 5 5 5M6 12h9a5 5 0 0 1 5 5", mirrored = true)
    val forward = icon("forward", "M14 7l6 5 -6 5M20 12H10a6 6 0 0 0 -6 6", mirrored = true)
}

private fun circle(x: Float, y: Float, r: Float) =
    "M${x - r} ${y}a$r $r 0 1 0 ${2 * r} 0a$r $r 0 1 0 ${-2 * r} 0z"

private fun icon(name: String, path: String, line: Float = 1.7f, mirrored: Boolean = false): ImageVector =
    ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f, autoMirror = mirrored)
        .addPath(
            pathData = addPathNodes(path),
            stroke = SolidColor(Color.Black),
            strokeLineWidth = line,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
        )
        .build()
