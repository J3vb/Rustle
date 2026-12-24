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
    val inbox = icon("inbox", "M4 13l2.5 -8h11L20 13v6H4zM4 13h5l1 2.5h4l1 -2.5h5")
    val sent = icon("sent", "M21 3L10 14M21 3l-7 18 -4 -7 -7 -4z")
    val folder = icon("folder", "M3.5 6h6l2 2.5h9V19h-17z")
    val mail = icon("mail", "M3.5 6h17v12h-17zM3.5 7l8.5 6 8.5 -6")
    val down = icon("down", "M6 9l6 6 6 -6")
    val up = icon("up", "M6 15l6 -6 6 6")
    val bold = icon("bold", "M7 4h6a4 4 0 0 1 0 8H7zM7 12h7a4 4 0 0 1 0 8H7z")
    val underline = icon("underline", "M7 4v7a5 5 0 0 0 10 0V4M6 20h12")
    val list = icon("list", "M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01")
    val link = icon(
        "link",
        "M10 14a4 4 0 0 0 5.7 0l3 -3a4 4 0 0 0 -5.7 -5.7l-1 1M14 10a4 4 0 0 0 -5.7 0l-3 3A4 4 0 0 0 11 18.7l1 -1",
    )
    val italic = icon("italic", "M10 4h8M6 20h8M15 4L9 20")
    val right = icon("right", "M9 5l7 7 -7 7", mirrored = true)
    val add = icon("add", "M12 5v14M5 12h14")
    val settings = icon(
        "settings",
        circle(12f, 12f, 3f) + "M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.2 2.2M16.2 16.2l2.2 2.2" +
            "M5.6 18.4l2.2 -2.2M16.2 7.8l2.2 -2.2",
    )
    val code = icon(
        "code",
        "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h2v2h-2zM18 14h2v2h-2zM14 18h2v2h-2zM18 18h2v2h-2z",
    )
    val open = icon("open", "M14 4h6v6M20 4l-9 9M18 14v6H4V6h6")
    val save = icon("save", "M12 4v11M7 11l5 5 5 -5M5 20h14")
    val share = icon(
        "share",
        circle(6f, 12f, 2.5f) + circle(17.5f, 5.5f, 2.5f) + circle(17.5f, 18.5f, 2.5f) + "M8.2 10.8l7 -4M8.2 13.2l7 4",
    )
    val close = icon("close", "M6 6l12 12M18 6L6 18")
    val tag = icon("tag", "M4 4h8l8 8 -8 8 -8 -8zM8 8h.01")
    val clock = icon("clock", circle(12f, 12f, 8.5f) + "M12 7v5l3.5 2")
    val junk = icon("junk", circle(12f, 12f, 8.5f) + "M6 6l12 12")
    val done = icon("done", "M5 12.5l4.5 4.5L19 7")
    val text = icon("text", "M5 6h14M5 11h14M5 16h9")
    val lock = icon("lock", "M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3")
    val key = icon("key", circle(8f, 15f, 4f) + "M11 12l8 -8M16 7l3 3")
    val finger = icon(
        "finger",
        "M12 11v2.5c0 2.5 -.6 4.6 -1.8 6.5M8.6 12.5V11a3.4 3.4 0 0 1 6.8 0v2c0 2.6 -.4 4.9 -1.3 7" +
            "M5.6 14.5V11a6.4 6.4 0 0 1 11 -4.5M18.4 10.5c.1 3.3 -.1 5.7 -.7 7.8M6.9 18c.9 -1.5 1.5 -3 1.7 -4.7" +
            "M6.5 3.9a9.8 9.8 0 0 1 11 0",
        line = 1.6f,
    )
    val person = icon("person", circle(12f, 8f, 4f) + "M4.5 20a7.5 7.5 0 0 1 15 0")
    val help = icon(
        "help",
        circle(12f, 12f, 8.5f) + "M9.5 9.5a2.5 2.5 0 1 1 3.4 2.3c-.6 .3 -.9 .7 -.9 1.4M12 16.5h.01",
    )
    val server = icon("server", "M4 5h16v6H4zM4 13h16v6H4zM8 8h.01M8 16h.01")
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
