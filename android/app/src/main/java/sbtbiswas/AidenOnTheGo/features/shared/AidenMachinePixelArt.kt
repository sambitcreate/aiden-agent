package sbtbiswas.AidenOnTheGo.features.shared

import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.floor
import kotlin.math.pow
import kotlin.math.roundToInt
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/**
 * The kinds of computer Aiden draws with its own pixel art. Values match the iOS
 * `AidenMachineKind` raw values so a future machine preferences store can share them.
 */
enum class AidenMachineKind(val rawValue: String, @param:StringRes val titleRes: Int) {
    IMAC("imac", R.string.machine_kind_imac),
    MACBOOK("macbook", R.string.machine_kind_macbook),
    MAC_MINI("mac-mini", R.string.machine_kind_mac_mini),
    MAC_STUDIO("mac-studio", R.string.machine_kind_mac_studio),
    LINUX_MINI("linux-mini", R.string.machine_kind_linux_mini),
    LINUX_WORKSTATION("linux-workstation", R.string.machine_kind_linux_workstation),
    LINUX_DESKTOP("linux-desktop", R.string.machine_kind_linux_desktop);

    companion object {
        /** Reads a stored value, including legacy symbol names saved before kinds existed. */
        fun fromStored(value: String): AidenMachineKind =
            entries.firstOrNull { it.rawValue == value } ?: when (value) {
                "laptopcomputer" -> MACBOOK
                "macmini" -> MAC_MINI
                "macstudio" -> MAC_STUDIO
                "server.rack" -> LINUX_WORKSTATION
                else -> IMAC
            }

        /** Picks a representative device from a discovered computer's display name. */
        fun inferredFromDisplayName(name: String): AidenMachineKind {
            val lower = name.lowercase()
            return when {
                "linux" in lower -> LINUX_DESKTOP
                "server" in lower -> LINUX_WORKSTATION
                "studio" in lower -> MAC_STUDIO
                "mini" in lower -> MAC_MINI
                "imac" in lower -> IMAC
                "macbook" in lower || "laptop" in lower -> MACBOOK
                else -> MACBOOK
            }
        }
    }
}

/** The colours one finish draws a machine in, as 0xRRGGBB. Same in light and dark. */
data class AidenMachineTones(
    val body: Int,
    val accent: Int,
    val ink: Int,
    val screen: Int
)

/** The finishes a computer can wear: the iMac's colours, then the MacBook's. */
enum class AidenMachineFinish(val rawValue: String, @param:StringRes val titleRes: Int) {
    GREEN("green", R.string.machine_finish_green),
    YELLOW("yellow", R.string.machine_finish_yellow),
    ORANGE("orange", R.string.machine_finish_orange),
    PINK("pink", R.string.machine_finish_pink),
    PURPLE("purple", R.string.machine_finish_purple),
    BLUE("blue", R.string.machine_finish_blue),
    SILVER("silver", R.string.machine_finish_silver),
    BLUSH("blush", R.string.machine_finish_blush),
    CITRUS("citrus", R.string.machine_finish_citrus),
    INDIGO("indigo", R.string.machine_finish_indigo),
    SPACE_BLACK("space-black", R.string.machine_finish_space_black);

    val tones: AidenMachineTones
        get() = when (this) {
            GREEN -> AidenMachineTones(body = 0xCDE8D2, accent = 0x4FA37E, ink = 0x24503E, screen = 0x1B2A25)
            YELLOW -> AidenMachineTones(body = 0xF9E7A8, accent = 0xEBB83C, ink = 0x5E4710, screen = 0x2D2715)
            ORANGE -> AidenMachineTones(body = 0xF9CDB6, accent = 0xE8703F, ink = 0x6B2B17, screen = 0x2E1E19)
            PINK -> AidenMachineTones(body = 0xF7CFD6, accent = 0xE2678A, ink = 0x6A2236, screen = 0x2E1C21)
            PURPLE -> AidenMachineTones(body = 0xDCD4F0, accent = 0x8270C8, ink = 0x3A2F6A, screen = 0x221F30)
            BLUE -> AidenMachineTones(body = 0xC8DEF2, accent = 0x3F7FCB, ink = 0x1E3E6A, screen = 0x18222F)
            SILVER -> AidenMachineTones(body = 0xE7E8EA, accent = 0xB6B9BE, ink = 0x494C52, screen = 0x22252A)
            BLUSH -> AidenMachineTones(body = 0xF2DAD4, accent = 0xD8A59B, ink = 0x5E3B35, screen = 0x2A2122)
            CITRUS -> AidenMachineTones(body = 0xE9EEC2, accent = 0xBFCB66, ink = 0x474E1C, screen = 0x24261A)
            INDIGO -> AidenMachineTones(body = 0x5C6890, accent = 0x3D4769, ink = 0x1B2033, screen = 0x14171F)
            SPACE_BLACK -> AidenMachineTones(body = 0x4B4C51, accent = 0x2F3034, ink = 0x151618, screen = 0x0E0F10)
        }

    /** The finish as text-safe colour on a page, at least 4.5:1 in that appearance. */
    fun tint(dark: Boolean): Int = when (this) {
        GREEN -> if (dark) 0x8FD3B0 else 0x2B6B51
        YELLOW -> if (dark) 0xF2CD62 else 0x7A5A0E
        ORANGE -> if (dark) 0xF6A27C else 0xA8431F
        PINK -> if (dark) 0xF39AB3 else 0xA8355A
        PURPLE -> if (dark) 0xB5A6EC else 0x5F4BB0
        BLUE -> if (dark) 0x8EB8EC else 0x2C62A8
        SILVER -> if (dark) 0xC4C7CC else 0x5C6067
        BLUSH -> if (dark) 0xE4B7AD else 0x8A5249
        CITRUS -> if (dark) 0xCBD77A else 0x5E6A16
        INDIGO -> if (dark) 0xA7B2D8 else 0x45507A
        SPACE_BLACK -> if (dark) 0xB9BABF else 0x47484D
    }

    companion object {
        /** The order a machine seen for the first time takes a finish in. */
        val assignmentOrder: List<AidenMachineFinish> = listOf(
            BLUE, ORANGE, GREEN, PURPLE, YELLOW, PINK, INDIGO, CITRUS, BLUSH, SPACE_BLACK, SILVER
        )

        /** Reads a stored value, including legacy colour names saved before finishes existed. */
        fun fromStored(value: String): AidenMachineFinish =
            entries.firstOrNull { it.rawValue == value } ?: when (value) {
                "teal" -> GREEN
                "amber" -> YELLOW
                "red" -> ORANGE
                "slate" -> SPACE_BLACK
                else -> SILVER
            }
    }
}

/**
 * Aiden's pixel art for each kind of computer, ported from iOS
 * `Features/Shared/AidenMachinePixelArt.swift`: a 16 × 16 grid of whole cells,
 * outlined, with no anti-aliasing and no raster assets. Each finish colours the
 * same grid.
 */
object AidenMachinePixelArt {
    const val gridSize = 16

    /** One run of same-coloured cells along a row, in grid units. */
    data class Run(val row: Int, val column: Int, val length: Int, val rgb: Int)

    /**
     * The drawing, a row of characters per grid row:
     * `o` outline, `k` dark detail, `b` body, `a` accent, `s` screen,
     * `h` screen glint, `p` wallpaper, `w` white bezel, `l` lamp, `.` nothing.
     */
    fun rows(kind: AidenMachineKind): List<String> = when (kind) {
        AidenMachineKind.IMAC -> listOf(
            "................",
            ".oooooooooooooo.",
            "owwwwwwwwwwwwwwo",
            "owssssssssshhswo",
            "owsssssssshhsswo",
            "owsssssssssssswo",
            "owssspppssssppwo",
            "owppppppppppppwo",
            "owwwwwwwwwwwwwwo",
            "obbbbbbbbbbbbbbo",
            "obbbbbbbbbbbbbbo",
            ".oooooooooooooo.",
            "......oaao......",
            "......oaao......",
            "....oaaaaaao....",
            "....oooooooo....",
        )

        AidenMachineKind.MACBOOK -> listOf(
            "................",
            "................",
            "...oooooooooo...",
            "..obbbbbbbbbbo..",
            "..obsssssshhbo..",
            "..obssssshhsbo..",
            "..obssssssssbo..",
            "..obsppsssppbo..",
            "..obppppppppbo..",
            "..obbbbbbbbbbo..",
            "oooooooooooooooo",
            "obbbbbbbbbbbbbbo",
            "oaaaaaaaaaaaaaao",
            ".oooooooooooooo.",
            "................",
            "................",
        )

        AidenMachineKind.MAC_MINI -> listOf(
            "................",
            "................",
            "................",
            "................",
            "................",
            "...oooooooooo...",
            "..obbbbbbbbbbo..",
            "..obbbbbbbbbbo..",
            "..obkbkbbbbblo..",
            "..obbbbbbbbbbo..",
            "..oooooooooooo..",
            "....oaaaaaao....",
            "....oooooooo....",
            "................",
            "................",
            "................",
        )

        AidenMachineKind.MAC_STUDIO -> listOf(
            "................",
            "................",
            "...oooooooooo...",
            "..obbbbbbbbbbo..",
            "..obbbbbbbbbbo..",
            "..obbbbbbbbbbo..",
            "..obbbbbbbbbbo..",
            "..obbbbbbbbbbo..",
            "..obkbkbkkbblo..",
            "..obbbbbbbbbbo..",
            "..oooooooooooo..",
            "...oakakakako...",
            "...oooooooooo...",
            "................",
            "................",
            "................",
        )

        AidenMachineKind.LINUX_MINI -> listOf(
            "................",
            "................",
            "................",
            "................",
            "...oooooooooo...",
            "..obbbbbbbbbbo..",
            ".obbbbbbbbbbbbo.",
            "oooooooooooooooo",
            "oaaaaaaaaaaaaaao",
            "oakakakaaaaahaao",
            "oaaaaaaaaaaaaaao",
            ".oooooooooooooo.",
            ".oo..........oo.",
            "................",
            "................",
            "................",
        )

        AidenMachineKind.LINUX_WORKSTATION -> listOf(
            "................",
            "....oooooooo....",
            "...obbbbbbaao...",
            "...obkkkkbaao...",
            "...obbbbbbaao...",
            "...obkkkkbaao...",
            "...obbbbbbaao...",
            "...obbbblbaao...",
            "...obbbbbbaao...",
            "...obbbbbbaao...",
            "...obkbkbbaao...",
            "...obkbkbbaao...",
            "...obbbbbbaao...",
            "...oooooooooo...",
            "...oo......oo...",
            "................",
        )

        AidenMachineKind.LINUX_DESKTOP -> listOf(
            "................",
            "................",
            ".ooooooooo......",
            "obbbbbbbbbo.....",
            "obsssssssbo.....",
            "obhssssssbo.....",
            "obshsssssbo.oooo",
            "obhshhsssbo.obao",
            "obbbbbbbbbo.okao",
            ".ooooooooo..obao",
            "....oao.....olao",
            "...oaaao....obao",
            "...ooooo....oooo",
            "................",
            "................",
            "................",
        )
    }

    /** The colour of one drawing character in a finish, or null for nothing. */
    fun rgb(code: Char, finish: AidenMachineFinish): Int? {
        val tones = finish.tones
        return when (code) {
            'o', 'k' -> tones.ink
            'b' -> tones.body
            'a' -> tones.accent
            's' -> tones.screen
            'h' -> mix(tones.screen, 0xFFFFFF, 0.6f)
            'p' -> mix(tones.accent, tones.screen, 0.3f)
            'w' -> 0xF5F5F3
            'l' -> if (relativeLuminance(tones.body) < 0.25) mix(tones.accent, 0xFFFFFF, 0.6f) else tones.accent
            else -> null
        }
    }

    /** The drawing as runs of colour, moved so it sits in the middle of the grid. */
    fun runs(kind: AidenMachineKind, finish: AidenMachineFinish): List<Run> {
        val grid = rows(kind)
        var minRow = gridSize
        var maxRow = -1
        var minColumn = gridSize
        var maxColumn = -1
        grid.forEachIndexed { row, line ->
            line.forEachIndexed { column, code ->
                if (code != '.') {
                    minRow = minOf(minRow, row)
                    maxRow = maxOf(maxRow, row)
                    minColumn = minOf(minColumn, column)
                    maxColumn = maxOf(maxColumn, column)
                }
            }
        }
        if (maxRow < 0) return emptyList()
        val rowShift = (gridSize - (maxRow - minRow + 1)) / 2 - minRow
        val columnShift = (gridSize - (maxColumn - minColumn + 1)) / 2 - minColumn

        val result = mutableListOf<Run>()
        grid.forEachIndexed { row, line ->
            var column = 0
            while (column < line.length) {
                val color = rgb(line[column], finish)
                if (color == null) {
                    column += 1
                    continue
                }
                var end = column + 1
                while (end < line.length && rgb(line[end], finish) == color) end += 1
                result += Run(row + rowShift, column + columnShift, end - column, color)
                column = end
            }
        }
        return result
    }

    /** Mixes two 0xRRGGBB colours in sRGB. */
    fun mix(from: Int, to: Int, amount: Float): Int {
        fun channel(value: Int, shift: Int): Float = ((value shr shift) and 0xFF) / 255f
        val fraction = amount.coerceIn(0f, 1f)
        var result = 0
        for (shift in intArrayOf(16, 8, 0)) {
            val start = channel(from, shift)
            val mixed = ((start + (channel(to, shift) - start) * fraction) * 255f).roundToInt().coerceIn(0, 255)
            result = result or (mixed shl shift)
        }
        return result
    }

    /** WCAG 2.x relative luminance of a 0xRRGGBB colour. */
    fun relativeLuminance(rgb: Int): Float {
        fun channel(shift: Int): Float {
            val value = ((rgb shr shift) and 0xFF) / 255f
            return if (value <= 0.04045f) value / 12.92f else ((value + 0.055f) / 1.055f).pow(2.4f)
        }
        return 0.2126f * channel(16) + 0.7152f * channel(8) + 0.0722f * channel(0)
    }
}

private fun DrawScope.drawMachineRuns(
    runs: List<AidenMachinePixelArt.Run>,
    colors: List<Color>,
    fill: Float
) {
    if (runs.isEmpty()) return
    val sidePx = floor(minOf(size.width, size.height)).coerceAtLeast(1f)
    val cell = maxOf(1f, floor(sidePx * fill.coerceIn(0f, 1f) / AidenMachinePixelArt.gridSize))
    val gridPx = cell * AidenMachinePixelArt.gridSize
    val originX = floor((size.width - gridPx) / 2f)
    val originY = floor((size.height - gridPx) / 2f)
    runs.forEachIndexed { index, run ->
        drawRect(
            color = colors[index],
            topLeft = Offset(originX + run.column * cell, originY + run.row * cell),
            size = Size(run.length * cell, cell)
        )
    }
}

/**
 * A kind of computer drawn in a finish, with nothing behind it. Pixels are laid out on
 * whole device pixels so every edge stays crisp at any size.
 */
@Composable
fun AidenMachineArt(
    kind: AidenMachineKind,
    finish: AidenMachineFinish,
    modifier: Modifier = Modifier,
    fill: Float = 1f,
    contentDescription: String? = null
) {
    val runs = remember(kind, finish) { AidenMachinePixelArt.runs(kind, finish) }
    val colors = remember(runs) { runs.map { Color(0xFF000000.toInt() or it.rgb) } }
    val semantics = if (contentDescription != null) {
        Modifier.semantics(mergeDescendants = true) { this.contentDescription = contentDescription }
    } else {
        Modifier.clearAndSetSemantics { }
    }
    Canvas(modifier.then(semantics)) {
        drawMachineRuns(runs, colors, fill)
    }
}

/**
 * A machine's pixel art at a fixed square [size], optionally carrying an online/offline
 * status dot. Pairing, Machines, and Run-On views share this mark.
 */
@Composable
fun AidenMachineIcon(
    kind: AidenMachineKind,
    finish: AidenMachineFinish,
    modifier: Modifier = Modifier,
    size: Dp = 40.dp,
    isOnline: Boolean? = null,
    contentDescription: String? = null,
    fill: Float = 0.92f
) {
    val palette = AidenTheme.palette
    val description = contentDescription ?: if (isOnline != null) {
        stringResource(kind.titleRes)
    } else {
        null
    }
    Box(modifier = modifier.size(size), contentAlignment = Alignment.Center) {
        AidenMachineArt(
            kind = kind,
            finish = finish,
            fill = fill,
            contentDescription = description,
            modifier = Modifier.fillMaxSize()
        )
        if (isOnline != null) {
            val dotSize = (size * 0.24f).coerceIn(10.dp, 16.dp)
            Canvas(Modifier.align(Alignment.BottomEnd).size(dotSize + 4.dp)) {
                val radius = this.size.minDimension / 2f
                drawCircle(color = palette.raised, radius = radius)
                if (isOnline) {
                    drawCircle(color = palette.success, radius = radius - 1.dp.toPx())
                } else {
                    drawCircle(
                        color = palette.secondary,
                        radius = radius - 1.5.dp.toPx(),
                        style = Stroke(width = 1.5.dp.toPx())
                    )
                }
            }
        }
    }
}
