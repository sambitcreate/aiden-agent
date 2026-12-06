import {
  type GhosttyKeyboardLayoutMap,
  ghosttyConsumedMods,
  ghosttyKeyForCode,
  ghosttyUnshiftedCodepoint,
  loadGhosttyKeyboardLayoutMap,
} from "./keyCodes";
import { GhosttyRuntime, loadGhosttyRuntime } from "./runtime";

const GHOSTTY_SUCCESS = 0;
const GHOSTTY_OUT_OF_SPACE = -3;
const MAX_SCROLLBACK_ROWS = 10_000;
// wasm32 C ABI layout for GhosttyTerminalSelectionFormatOptions at the
// libghostty-vt revision pinned alongside this module.
const SELECTION_FORMAT_OPTIONS_SIZE = 16;

const RENDER_DATA = {
  cols: 1,
  rows: 2,
  dirty: 3,
  rowIterator: 4,
  background: 5,
  foreground: 6,
  cursor: 7,
  cursorHasValue: 8,
  cursorStyle: 10,
  cursorVisible: 11,
  cursorBlinking: 12,
  cursorInViewport: 14,
  cursorX: 15,
  cursorY: 16,
} as const;

const ROW_DATA = {
  dirty: 1,
  raw: 2,
  cells: 3,
} as const;

const CELL_DATA = {
  raw: 1,
  style: 2,
  graphemesLength: 3,
  graphemes: 4,
  background: 5,
  foreground: 6,
  selected: 7,
} as const;

const RAW_CELL_DATA = {
  wide: 3,
} as const;

export const GHOSTTY_CELL_WIDE = {
  narrow: 0,
  wide: 1,
  spacerTail: 2,
  spacerHead: 3,
} as const;

export interface GhosttyColor {
  readonly r: number;
  readonly g: number;
  readonly b: number;
}

export interface GhosttyTheme {
  readonly foreground: GhosttyColor;
  readonly background: GhosttyColor;
  readonly cursor: GhosttyColor;
  readonly palette: readonly GhosttyColor[];
  /** CSS color the renderer overlays on selected cells; not sent to Ghostty. */
  readonly selectionBackground?: string;
}

export interface GhosttyCell {
  readonly text: string;
  readonly wide: number;
  readonly foreground: GhosttyColor;
  readonly background: GhosttyColor;
  readonly bold: boolean;
  readonly italic: boolean;
  readonly invisible: boolean;
  readonly strikethrough: boolean;
  readonly overline: boolean;
  readonly underline: boolean;
  readonly selected: boolean;
}

export interface GhosttyRow {
  readonly cells: readonly GhosttyCell[];
  readonly text: string;
  readonly isWrapContinuation: boolean;
  /** Whether this row soft-wraps onto the next row. */
  readonly wrapsToNext: boolean;
}

export interface GhosttySnapshot {
  readonly cols: number;
  readonly rows: number;
  readonly foreground: GhosttyColor;
  readonly background: GhosttyColor;
  readonly cursor: GhosttyColor;
  readonly cursorX: number;
  readonly cursorY: number;
  readonly cursorVisible: boolean;
  readonly cursorBlinking: boolean;
  readonly cursorStyle: number;
  readonly dirtyRows: ReadonlySet<number>;
  readonly rowData: readonly GhosttyRow[];
}

export interface GhosttySelectionRange {
  readonly viewport: {
    readonly start: { readonly x: number; readonly y: number };
    readonly end: { readonly x: number; readonly y: number };
  };
  readonly screen: {
    readonly start: { readonly x: number; readonly y: number };
    readonly end: { readonly x: number; readonly y: number };
  };
}

export interface GhosttyScrollbar {
  readonly total: number;
  readonly offset: number;
  readonly len: number;
}

/** Grid position tagged with its Ghostty coordinate space: 1 viewport, 2 screen. */
export interface GhosttyPointInput {
  readonly x: number;
  readonly y: number;
  readonly tag?: 1 | 2;
}

export interface GhosttyMouseInput {
  readonly action: "press" | "release" | "motion";
  readonly button: number | null;
  readonly mods: number;
  readonly x: number;
  readonly y: number;
  readonly screenWidth: number;
  readonly screenHeight: number;
  readonly cellWidth: number;
  readonly cellHeight: number;
  readonly paddingLeft: number;
  readonly paddingRight: number;
  readonly paddingTop: number;
  readonly paddingBottom: number;
  readonly anyButtonPressed: boolean;
}

const decoder = new TextDecoder();
const encoder = new TextEncoder();

const GRAPHEME_SCRATCH_CODEPOINTS = 16;
const GRAPHEME_SCRATCH_BYTES = GRAPHEME_SCRATCH_CODEPOINTS * 4;
const ASCII_CHARS = Array.from({ length: 128 }, (_, index) => String.fromCharCode(index));
const DEFAULT_FOREGROUND: GhosttyColor = Object.freeze({ r: 229, g: 231, b: 235 });
const DEFAULT_BACKGROUND: GhosttyColor = Object.freeze({ r: 0, g: 0, b: 0 });

function blend(foreground: GhosttyColor, background: GhosttyColor): GhosttyColor {
  const channel = (front: number, back: number) => Math.floor((front * 155 + back * 100) / 255);
  return {
    r: channel(foreground.r, background.r),
    g: channel(foreground.g, background.g),
    b: channel(foreground.b, background.b),
  };
}

function sameColor(left: GhosttyColor, right: GhosttyColor): boolean {
  return left === right || (left.r === right.r && left.g === right.g && left.b === right.b);
}

/**
 * A terminal program can print one base character followed by a huge run of
 * combining marks, packing hundreds of thousands of codepoints into a single
 * cell that still fits the scrollback buffer. Engines cap spread-call
 * arguments far below that, so convert in bounded chunks instead of spreading
 * every codepoint into String.fromCodePoint at once.
 */
export function ghosttyCellText(
  codepointView: DataView,
  graphemeLength: number,
  byteOffset = 0,
): string {
  if (graphemeLength <= 0) return "";
  if (graphemeLength === 1) {
    const cp = codepointView.getUint32(byteOffset, true);
    return cp <= 0x7f ? ASCII_CHARS[cp]! : String.fromCodePoint(cp);
  }
  if (graphemeLength <= GRAPHEME_SCRATCH_CODEPOINTS) {
    let text = "";
    for (let index = 0; index < graphemeLength; index += 1) {
      const cp = codepointView.getUint32(byteOffset + index * 4, true);
      text += cp <= 0x7f ? ASCII_CHARS[cp]! : String.fromCodePoint(cp);
    }
    return text;
  }
  const CHUNK_SIZE = 4_096;
  let text = "";
  for (let start = 0; start < graphemeLength; start += CHUNK_SIZE) {
    const count = Math.min(CHUNK_SIZE, graphemeLength - start);
    const codes = new Array<number>(count);
    for (let index = 0; index < count; index += 1) {
      codes[index] = codepointView.getUint32(byteOffset + (start + index) * 4, true);
    }
    text += String.fromCodePoint(...codes);
  }
  return text;
}

export class GhosttyTerminalCore {
  private readonly runtime: GhosttyRuntime;
  private readonly styleSize: number;
  private readonly styleSizeOffset: number;
  private readonly styleInverseOffset: number;
  private readonly styleFaintOffset: number;
  private readonly styleBoldOffset: number;
  private readonly styleItalicOffset: number;
  private readonly styleInvisibleOffset: number;
  private readonly styleStrikethroughOffset: number;
  private readonly styleOverlineOffset: number;
  private readonly styleUnderlineOffset: number;
  private readonly styleUnderlineIsI32: boolean;
  private readonly scrollbarSize: number;
  private readonly scrollbarTotalOffset: number;
  private readonly scrollbarOffsetOffset: number;
  private readonly scrollbarLenOffset: number;

  private readonly fnTerminalVtWrite: (terminal: number, pointer: number, length: number) => void;
  private readonly fnTerminalReset: (terminal: number) => void;
  private readonly fnTerminalResize: (
    terminal: number,
    cols: number,
    rows: number,
    cellWidth: number,
    cellHeight: number,
  ) => number;
  private readonly fnTerminalSet: (terminal: number, option: number, value: number) => number;
  private readonly fnTerminalGet: (terminal: number, option: number, out: number) => number;
  private readonly fnTerminalModeGet: (terminal: number, mode: number, out: number) => number;
  private readonly fnTerminalModeSet: (terminal: number, mode: number, value: number) => number;
  private readonly fnTerminalScrollViewport: (terminal: number, scroll: number) => number;
  private readonly fnTerminalGridRef: (terminal: number, point: number, ref: number) => number;
  private readonly fnTerminalPointFromGridRef: (
    terminal: number,
    ref: number,
    tag: number,
    coordinate: number,
  ) => number;
  private readonly fnTerminalSelectAll: (terminal: number, selection: number) => number;
  private readonly fnTerminalSelectWord: (
    terminal: number,
    options: number,
    selection: number,
  ) => number;
  private readonly fnTerminalSelectLine: (
    terminal: number,
    options: number,
    selection: number,
  ) => number;
  private readonly fnTerminalSelectionFormatBuf: (
    terminal: number,
    options: number,
    output: number,
    outputSize: number,
    written: number,
  ) => number;
  private readonly fnTerminalFree: (terminal: number) => void;

  private readonly fnRenderStateUpdate: (renderState: number, terminal: number) => number;
  private readonly fnRenderStateGet: (renderState: number, data: number, out: number) => number;
  private readonly fnRenderStateSet: (renderState: number, data: number, value: number) => number;
  private readonly fnRenderStateRowIteratorNext: (iterator: number) => number;
  private readonly fnRenderStateRowGet: (iterator: number, data: number, out: number) => number;
  private readonly fnRenderStateRowSet: (iterator: number, data: number, value: number) => number;
  private readonly fnRenderStateRowCellsNext: (cellsIterator: number) => number;
  private readonly fnRenderStateRowCellsGet: (
    cellsIterator: number,
    data: number,
    out: number,
  ) => number;
  private readonly fnRenderStateRowCellsFree: (cellsIterator: number) => void;
  private readonly fnRenderStateRowIteratorFree: (iterator: number) => void;
  private readonly fnRenderStateFree: (renderState: number) => void;
  private readonly fnRowGet: (rawRow: bigint, data: number, out: number) => number;
  private readonly fnCellGet: (rawCell: bigint, data: number, out: number) => number;
  private readonly fnGridRefHyperlinkUri: (
    ref: number,
    output: number,
    outputSize: number,
    written: number,
  ) => number;
  private readonly fnKeyEncoderSetoptFromTerminal: (encoder: number, terminal: number) => void;
  private readonly fnKeyEncoderEncode: (
    encoder: number,
    event: number,
    output: number,
    outputSize: number,
    written: number,
  ) => number;
  private readonly fnKeyEventSetAction: (event: number, action: number) => void;
  private readonly fnKeyEventSetKey: (event: number, key: number) => void;
  private readonly fnKeyEventSetMods: (event: number, mods: number) => void;
  private readonly fnKeyEventSetConsumedMods: (event: number, mods: number) => void;
  private readonly fnKeyEventSetComposing: (event: number, composing: number) => void;
  private readonly fnKeyEventSetUtf8: (event: number, pointer: number, length: number) => void;
  private readonly fnKeyEventSetUnshiftedCodepoint: (event: number, codepoint: number) => void;
  private readonly fnMouseEncoderSetoptFromTerminal: (encoder: number, terminal: number) => void;
  private readonly fnMouseEncoderSetopt: (encoder: number, option: number, value: number) => void;
  private readonly fnMouseEncoderEncode: (
    encoder: number,
    event: number,
    output: number,
    outputSize: number,
    written: number,
  ) => number;
  private readonly fnMouseEventSetAction: (event: number, action: number) => void;
  private readonly fnMouseEventSetButton: (event: number, button: number) => void;
  private readonly fnMouseEventClearButton: (event: number) => void;
  private readonly fnMouseEventSetMods: (event: number, mods: number) => void;
  private readonly fnMouseEventSetPosition: (event: number, position: number) => void;
  private readonly fnPasteEncode: (
    input: number,
    inputLength: number,
    bracketed: number,
    output: number,
    outputSize: number,
    written: number,
  ) => number;
  private readonly fnAllocUsize: () => number;
  private readonly fnFreeUsize: (pointer: number) => void;

  private terminalSlot = 0;
  private terminal = 0;
  private renderStateSlot = 0;
  private renderState = 0;
  private rowIteratorSlot = 0;
  private rowCellsSlot = 0;
  private keyEncoderSlot = 0;
  private keyEncoder = 0;
  private keyEventSlot = 0;
  private keyEvent = 0;
  private mouseEncoderSlot = 0;
  private mouseEncoder = 0;
  private mouseEventSlot = 0;
  private mouseEvent = 0;
  private ptyWriterId = 0;
  private ptyWriter: ((data: string) => void) | null = null;
  private scratch = 0;
  private graphemeScratch = 0;
  private style = 0;
  private scrollbar = 0;
  private cachedForeground: GhosttyColor = DEFAULT_FOREGROUND;
  private cachedBackground: GhosttyColor = DEFAULT_BACKGROUND;
  private cachedCursor: GhosttyColor = DEFAULT_FOREGROUND;
  private cachedEmptyCell: GhosttyCell | null = null;
  private rows: GhosttyRow[] = [];
  private disposed = false;
  private keyboardLayoutMap: GhosttyKeyboardLayoutMap | undefined;

  private constructor(runtime: GhosttyRuntime) {
    this.runtime = runtime;
    const styleLayout = runtime.layout("GhosttyStyle");
    const styleField = (name: string) => {
      const field = styleLayout.fields[name];
      if (!field) throw new Error(`libghostty-vt field is unavailable: GhosttyStyle.${name}`);
      return field;
    };
    this.styleSize = styleLayout.size;
    this.styleSizeOffset = styleField("size").offset;
    this.styleInverseOffset = styleField("inverse").offset;
    this.styleFaintOffset = styleField("faint").offset;
    this.styleBoldOffset = styleField("bold").offset;
    this.styleItalicOffset = styleField("italic").offset;
    this.styleInvisibleOffset = styleField("invisible").offset;
    this.styleStrikethroughOffset = styleField("strikethrough").offset;
    this.styleOverlineOffset = styleField("overline").offset;
    const underlineField = styleField("underline");
    this.styleUnderlineOffset = underlineField.offset;
    this.styleUnderlineIsI32 =
      underlineField.type === "i32" ||
      underlineField.type === "u32" ||
      underlineField.type === "enum";

    const scrollbarLayout = runtime.layout("GhosttyTerminalScrollbar");
    const scrollbarField = (name: string) => {
      const field = scrollbarLayout.fields[name];
      if (!field) {
        throw new Error(`libghostty-vt field is unavailable: GhosttyTerminalScrollbar.${name}`);
      }
      return field;
    };
    this.scrollbarSize = scrollbarLayout.size;
    this.scrollbarTotalOffset = scrollbarField("total").offset;
    this.scrollbarOffsetOffset = scrollbarField("offset").offset;
    this.scrollbarLenOffset = scrollbarField("len").offset;

    this.fnTerminalVtWrite = runtime.fn("ghostty_terminal_vt_write");
    this.fnTerminalReset = runtime.fn("ghostty_terminal_reset");
    this.fnTerminalResize = runtime.fn("ghostty_terminal_resize");
    this.fnTerminalSet = runtime.fn("ghostty_terminal_set");
    this.fnTerminalGet = runtime.fn("ghostty_terminal_get");
    this.fnTerminalModeGet = runtime.fn("ghostty_terminal_mode_get");
    this.fnTerminalModeSet = runtime.fn("ghostty_terminal_mode_set");
    this.fnTerminalScrollViewport = runtime.fn("ghostty_terminal_scroll_viewport");
    this.fnTerminalGridRef = runtime.fn("ghostty_terminal_grid_ref");
    this.fnTerminalPointFromGridRef = runtime.fn("ghostty_terminal_point_from_grid_ref");
    this.fnTerminalSelectAll = runtime.fn("ghostty_terminal_select_all");
    this.fnTerminalSelectWord = runtime.fn("ghostty_terminal_select_word");
    this.fnTerminalSelectLine = runtime.fn("ghostty_terminal_select_line");
    this.fnTerminalSelectionFormatBuf = runtime.fn("ghostty_terminal_selection_format_buf");
    this.fnTerminalFree = runtime.fn("ghostty_terminal_free");

    this.fnRenderStateUpdate = runtime.fn("ghostty_render_state_update");
    this.fnRenderStateGet = runtime.fn("ghostty_render_state_get");
    this.fnRenderStateSet = runtime.fn("ghostty_render_state_set");
    this.fnRenderStateRowIteratorNext = runtime.fn("ghostty_render_state_row_iterator_next");
    this.fnRenderStateRowGet = runtime.fn("ghostty_render_state_row_get");
    this.fnRenderStateRowSet = runtime.fn("ghostty_render_state_row_set");
    this.fnRenderStateRowCellsNext = runtime.fn("ghostty_render_state_row_cells_next");
    this.fnRenderStateRowCellsGet = runtime.fn("ghostty_render_state_row_cells_get");
    this.fnRenderStateRowCellsFree = runtime.fn("ghostty_render_state_row_cells_free");
    this.fnRenderStateRowIteratorFree = runtime.fn("ghostty_render_state_row_iterator_free");
    this.fnRenderStateFree = runtime.fn("ghostty_render_state_free");
    this.fnRowGet = runtime.fn("ghostty_row_get");
    this.fnCellGet = runtime.fn("ghostty_cell_get");
    this.fnGridRefHyperlinkUri = runtime.fn("ghostty_grid_ref_hyperlink_uri");
    this.fnKeyEncoderSetoptFromTerminal = runtime.fn("ghostty_key_encoder_setopt_from_terminal");
    this.fnKeyEncoderEncode = runtime.fn("ghostty_key_encoder_encode");
    this.fnKeyEventSetAction = runtime.fn("ghostty_key_event_set_action");
    this.fnKeyEventSetKey = runtime.fn("ghostty_key_event_set_key");
    this.fnKeyEventSetMods = runtime.fn("ghostty_key_event_set_mods");
    this.fnKeyEventSetConsumedMods = runtime.fn("ghostty_key_event_set_consumed_mods");
    this.fnKeyEventSetComposing = runtime.fn("ghostty_key_event_set_composing");
    this.fnKeyEventSetUtf8 = runtime.fn("ghostty_key_event_set_utf8");
    this.fnKeyEventSetUnshiftedCodepoint = runtime.fn("ghostty_key_event_set_unshifted_codepoint");
    this.fnMouseEncoderSetoptFromTerminal = runtime.fn(
      "ghostty_mouse_encoder_setopt_from_terminal",
    );
    this.fnMouseEncoderSetopt = runtime.fn("ghostty_mouse_encoder_setopt");
    this.fnMouseEncoderEncode = runtime.fn("ghostty_mouse_encoder_encode");
    this.fnMouseEventSetAction = runtime.fn("ghostty_mouse_event_set_action");
    this.fnMouseEventSetButton = runtime.fn("ghostty_mouse_event_set_button");
    this.fnMouseEventClearButton = runtime.fn("ghostty_mouse_event_clear_button");
    this.fnMouseEventSetMods = runtime.fn("ghostty_mouse_event_set_mods");
    this.fnMouseEventSetPosition = runtime.fn("ghostty_mouse_event_set_position");
    this.fnPasteEncode = runtime.fn("ghostty_paste_encode");
    this.fnAllocUsize = runtime.fn("ghostty_wasm_alloc_usize");
    this.fnFreeUsize = runtime.fn("ghostty_wasm_free_usize");

    void loadGhosttyKeyboardLayoutMap().then((layoutMap) => {
      if (!this.disposed) this.keyboardLayoutMap = layoutMap;
    });
  }

  static async create(
    cols: number,
    rows: number,
    cellWidth: number,
    cellHeight: number,
    theme: GhosttyTheme,
    onPtyData: (data: string) => void,
  ): Promise<GhosttyTerminalCore> {
    const core = new GhosttyTerminalCore(await loadGhosttyRuntime());
    try {
      core.initialize(cols, rows, cellWidth, cellHeight, theme, onPtyData);
      return core;
    } catch (error) {
      core.dispose();
      throw error;
    }
  }

  private initialize(
    cols: number,
    rows: number,
    cellWidth: number,
    cellHeight: number,
    theme: GhosttyTheme,
    onPtyData: (data: string) => void,
  ): void {
    const optionsSize = this.runtime.layout("GhosttyTerminalOptions").size;
    const options = this.runtime.alloc(optionsSize);
    this.runtime.setField(options, "GhosttyTerminalOptions", "cols", cols);
    this.runtime.setField(options, "GhosttyTerminalOptions", "rows", rows);
    this.runtime.setField(options, "GhosttyTerminalOptions", "max_scrollback", MAX_SCROLLBACK_ROWS);
    this.terminalSlot = this.runtime.allocOpaque();
    const terminalResult = this.runtime.call("ghostty_terminal_new", 0, this.terminalSlot, options);
    this.runtime.free(options, optionsSize);
    this.assertSuccess("ghostty_terminal_new", terminalResult);
    this.terminal = this.runtime.readPointer(this.terminalSlot);
    this.applyDefaultCursorBlink();
    this.ptyWriter = onPtyData;
    this.ptyWriterId = this.runtime.attachPtyWriter(this.terminal, onPtyData);

    this.renderStateSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_render_state_new",
      this.runtime.call("ghostty_render_state_new", 0, this.renderStateSlot),
    );
    this.renderState = this.runtime.readPointer(this.renderStateSlot);

    this.rowIteratorSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_render_state_row_iterator_new",
      this.runtime.call("ghostty_render_state_row_iterator_new", 0, this.rowIteratorSlot),
    );
    this.rowCellsSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_render_state_row_cells_new",
      this.runtime.call("ghostty_render_state_row_cells_new", 0, this.rowCellsSlot),
    );

    this.keyEncoderSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_key_encoder_new",
      this.runtime.call("ghostty_key_encoder_new", 0, this.keyEncoderSlot),
    );
    this.keyEncoder = this.runtime.readPointer(this.keyEncoderSlot);
    this.keyEventSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_key_event_new",
      this.runtime.call("ghostty_key_event_new", 0, this.keyEventSlot),
    );
    this.keyEvent = this.runtime.readPointer(this.keyEventSlot);

    this.mouseEncoderSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_mouse_encoder_new",
      this.runtime.call("ghostty_mouse_encoder_new", 0, this.mouseEncoderSlot),
    );
    this.mouseEncoder = this.runtime.readPointer(this.mouseEncoderSlot);
    this.mouseEventSlot = this.runtime.allocOpaque();
    this.assertSuccess(
      "ghostty_mouse_event_new",
      this.runtime.call("ghostty_mouse_event_new", 0, this.mouseEventSlot),
    );
    this.mouseEvent = this.runtime.readPointer(this.mouseEventSlot);

    this.scratch = this.runtime.alloc(16);
    this.graphemeScratch = this.runtime.alloc(GRAPHEME_SCRATCH_BYTES);
    this.style = this.runtime.alloc(this.styleSize);
    this.runtime.memoryView().setUint32(this.style + this.styleSizeOffset, this.styleSize, true);
    this.scrollbar = this.runtime.alloc(this.scrollbarSize);
    this.setTheme(theme);
    this.resize(cols, rows, cellWidth, cellHeight);
  }

  /**
   * `onSynchronizedOutputEnd` fires once when an open synchronized update closes
   * partway through these bytes. An existing render deadline belongs to that one
   * group, so the write checks Ghostty before the next escape can reopen it;
   * Ghostty still parses OSC/DCS and split sequences itself.
   */
  write(data: string | Uint8Array, onSynchronizedOutputEnd?: () => void): void {
    this.ensureActive();
    const bytes = typeof data === "string" ? encoder.encode(data) : data;
    if (bytes.length === 0) return;
    const pointer = this.runtime.alloc(bytes.length);
    this.runtime.memoryBytes().set(bytes, pointer);
    let synchronized = onSynchronizedOutputEnd !== undefined && this.isSynchronizedOutput();
    try {
      for (let start = 0; start < bytes.length; ) {
        const nextEscape = synchronized ? bytes.indexOf(0x1b, start + 1) : -1;
        const end = nextEscape === -1 ? bytes.length : nextEscape;
        this.fnTerminalVtWrite(this.terminal, pointer + start, end - start);
        start = end;
        if (synchronized && !this.isSynchronizedOutput()) {
          synchronized = false;
          onSynchronizedOutputEnd?.();
        }
      }
    } finally {
      this.runtime.free(pointer, bytes.length);
    }
  }

  resetAndWrite(data: string): void {
    this.ensureActive();
    this.fnTerminalReset(this.terminal);
    // RIS returns the cursor to Ghostty's built-in steady default, so the
    // embedder default has to be applied again before the replay runs.
    this.applyDefaultCursorBlink();
    this.rows = [];
    if (data.length === 0) return;
    const writer = this.ptyWriter;
    if (this.ptyWriterId !== 0) {
      this.runtime.detachPtyWriter(this.terminal, this.ptyWriterId);
      this.ptyWriterId = 0;
    }
    try {
      this.write(data);
    } finally {
      if (writer !== null && !this.disposed) {
        this.ptyWriterId = this.runtime.attachPtyWriter(this.terminal, writer);
      }
    }
  }

  resize(cols: number, rows: number, cellWidth: number, cellHeight: number): void {
    this.ensureActive();
    this.assertSuccess(
      "ghostty_terminal_resize",
      this.fnTerminalResize(
        this.terminal,
        Math.max(1, Math.min(65_535, cols)),
        Math.max(1, Math.min(65_535, rows)),
        Math.max(1, Math.round(cellWidth)),
        Math.max(1, Math.round(cellHeight)),
      ),
    );
  }

  /**
   * Ghostty's built-in default cursor is steady, while the xterm.js renderer
   * this replaced ran with `cursorBlink: true`. Option 23 is the embedder's
   * default blink, which is the state a session starts in and returns to on
   * DECSCUSR reset (CSI 0 q), so programs that ask for a specific cursor
   * through DECSCUSR or DEC mode 12 still win.
   */
  private applyDefaultCursorBlink(): void {
    const blink = this.runtime.alloc(1);
    this.runtime.memoryBytes()[blink] = 1;
    this.fnTerminalSet(this.terminal, 23, blink);
    this.runtime.free(blink, 1);
  }

  setTheme(theme: GhosttyTheme): void {
    this.ensureActive();
    const color = this.runtime.alloc(3);
    for (const [option, value] of [
      [11, theme.foreground],
      [12, theme.background],
      [13, theme.cursor],
    ] as const) {
      const bytes = this.runtime.memoryBytes();
      bytes[color] = value.r;
      bytes[color + 1] = value.g;
      bytes[color + 2] = value.b;
      this.fnTerminalSet(this.terminal, option, color);
    }
    this.runtime.free(color, 3);
    const palette = this.runtime.alloc(256 * 3);
    const bytes = this.runtime.memoryBytes();
    theme.palette.forEach((value, index) => {
      if (index >= 256) return;
      const offset = palette + index * 3;
      bytes[offset] = value.r;
      bytes[offset + 1] = value.g;
      bytes[offset + 2] = value.b;
    });
    this.fnTerminalSet(this.terminal, 14, palette);
    this.runtime.free(palette, 256 * 3);
  }

  scroll(deltaRows: number): void {
    this.ensureActive();
    const layout = this.runtime.layout("GhosttyTerminalScrollViewport");
    const scroll = this.runtime.alloc(layout.size);
    this.runtime.setField(scroll, "GhosttyTerminalScrollViewport", "tag", 2);
    const value = layout.fields.value!;
    this.runtime.memoryView().setInt32(scroll + value.offset, deltaRows, true);
    this.fnTerminalScrollViewport(this.terminal, scroll);
    this.runtime.free(scroll, layout.size);
  }

  scrollToBottom(): void {
    this.ensureActive();
    const layout = this.runtime.layout("GhosttyTerminalScrollViewport");
    const scroll = this.runtime.alloc(layout.size);
    this.runtime.setField(scroll, "GhosttyTerminalScrollViewport", "tag", 1);
    this.fnTerminalScrollViewport(this.terminal, scroll);
    this.runtime.free(scroll, layout.size);
  }

  private readsBooleanFlag(
    fn: (terminal: number, index: number, out: number) => number,
    index: number,
  ): boolean {
    this.ensureActive();
    this.runtime.memoryBytes()[this.scratch] = 0;
    return (
      fn(this.terminal, index, this.scratch) === GHOSTTY_SUCCESS &&
      this.runtime.memoryBytes()[this.scratch] !== 0
    );
  }

  isViewportActive(): boolean {
    return this.readsBooleanFlag(this.fnTerminalGet, 32);
  }

  scrollbarState(): GhosttyScrollbar | null {
    this.ensureActive();
    this.runtime.memoryBytes().fill(0, this.scrollbar, this.scrollbar + this.scrollbarSize);
    if (this.fnTerminalGet(this.terminal, 9, this.scrollbar) !== GHOSTTY_SUCCESS) {
      return null;
    }
    const view = this.runtime.memoryView();
    return {
      total: Number(view.getBigUint64(this.scrollbar + this.scrollbarTotalOffset, true)),
      offset: Number(view.getBigUint64(this.scrollbar + this.scrollbarOffsetOffset, true)),
      len: Number(view.getBigUint64(this.scrollbar + this.scrollbarLenOffset, true)),
    };
  }

  isMouseTracking(): boolean {
    return this.readsBooleanFlag(this.fnTerminalGet, 11);
  }

  /** DEC mode 2026: the program is mid-frame and asked not to be drawn yet. */
  isSynchronizedOutput(): boolean {
    return this.readsBooleanFlag(this.fnTerminalModeGet, 2026);
  }

  endSynchronizedOutput(): void {
    this.ensureActive();
    this.assertSuccess("ghostty_terminal_mode_set", this.fnTerminalModeSet(this.terminal, 2026, 0));
  }

  isMouseAnyEventTracking(): boolean {
    return this.readsBooleanFlag(this.fnTerminalModeGet, 1003);
  }

  isAlternateScreen(): boolean {
    this.ensureActive();
    this.runtime.memoryBytes().fill(0, this.scratch, this.scratch + 4);
    return (
      this.fnTerminalGet(this.terminal, 6, this.scratch) === GHOSTTY_SUCCESS &&
      this.runtime.memoryView().getUint32(this.scratch, true) === 1
    );
  }

  isApplicationCursorKeys(): boolean {
    return this.readsBooleanFlag(this.fnTerminalModeGet, 1);
  }

  encodeKey(event: KeyboardEvent, action: "press" | "release" = "press"): string {
    this.ensureActive();
    this.fnKeyEncoderSetoptFromTerminal(this.keyEncoder, this.terminal);
    this.fnKeyEventSetAction(this.keyEvent, action === "release" ? 0 : event.repeat ? 2 : 1);
    this.fnKeyEventSetKey(this.keyEvent, ghosttyKeyForCode(event.code));
    const mods =
      (event.shiftKey ? 1 : 0) |
      (event.ctrlKey ? 1 << 1 : 0) |
      (event.altKey ? 1 << 2 : 0) |
      (event.metaKey ? 1 << 3 : 0) |
      (event.getModifierState("CapsLock") ? 1 << 4 : 0) |
      (event.getModifierState("NumLock") ? 1 << 5 : 0);
    this.fnKeyEventSetMods(this.keyEvent, mods);
    this.fnKeyEventSetConsumedMods(this.keyEvent, ghosttyConsumedMods(event));
    this.fnKeyEventSetComposing(this.keyEvent, event.isComposing ? 1 : 0);
    this.fnKeyEventSetUnshiftedCodepoint(
      this.keyEvent,
      ghosttyUnshiftedCodepoint(event, this.keyboardLayoutMap),
    );

    const text = event.key.length === 1 ? event.key : "";
    const textBytes = encoder.encode(text);
    const textPointer = textBytes.length === 0 ? 0 : this.runtime.alloc(textBytes.length);
    if (textPointer !== 0) this.runtime.memoryBytes().set(textBytes, textPointer);
    this.fnKeyEventSetUtf8(this.keyEvent, textPointer, textBytes.length);

    const written = this.fnAllocUsize();
    const encoded = this.encodeOutput(written, (output, outputSize) =>
      this.fnKeyEncoderEncode(this.keyEncoder, this.keyEvent, output, outputSize, written),
    );
    this.fnFreeUsize(written);
    if (textPointer !== 0) this.runtime.free(textPointer, textBytes.length);
    return encoded;
  }

  encodePaste(data: string): string {
    this.ensureActive();
    const input = encoder.encode(data);
    if (input.length === 0) return "";
    const inputPointer = this.runtime.alloc(input.length);
    this.runtime.memoryBytes().set(input, inputPointer);
    this.runtime.memoryBytes()[this.scratch] = 0;
    const bracketed =
      this.fnTerminalModeGet(this.terminal, 2004, this.scratch) === GHOSTTY_SUCCESS &&
      this.runtime.memoryBytes()[this.scratch] !== 0;
    const written = this.fnAllocUsize();
    let encoded = "";
    const sizeResult = this.fnPasteEncode(
      inputPointer,
      input.length,
      bracketed ? 1 : 0,
      0,
      0,
      written,
    );
    const outputSize = this.runtime.memoryView().getUint32(written, true);
    if (sizeResult === GHOSTTY_OUT_OF_SPACE && outputSize > 0) {
      const output = this.runtime.alloc(outputSize);
      const result = this.fnPasteEncode(
        inputPointer,
        input.length,
        bracketed ? 1 : 0,
        output,
        outputSize,
        written,
      );
      const outputLength = this.runtime.memoryView().getUint32(written, true);
      encoded =
        result === GHOSTTY_SUCCESS
          ? decoder.decode(this.runtime.memoryBytes().subarray(output, output + outputLength))
          : "";
      this.runtime.free(output, outputSize);
    }
    this.fnFreeUsize(written);
    this.runtime.free(inputPointer, input.length);
    return encoded;
  }

  encodeMouse(input: GhosttyMouseInput): string {
    this.ensureActive();
    this.fnMouseEncoderSetoptFromTerminal(this.mouseEncoder, this.terminal);

    const sizeLayout = this.runtime.layout("GhosttyMouseEncoderSize");
    const size = this.runtime.alloc(sizeLayout.size);
    for (const [field, value] of [
      ["size", sizeLayout.size],
      ["screen_width", input.screenWidth],
      ["screen_height", input.screenHeight],
      ["cell_width", input.cellWidth],
      ["cell_height", input.cellHeight],
      ["padding_top", input.paddingTop],
      ["padding_bottom", input.paddingBottom],
      ["padding_right", input.paddingRight],
      ["padding_left", input.paddingLeft],
    ] as const) {
      this.runtime.setField(size, "GhosttyMouseEncoderSize", field, Math.max(0, Math.round(value)));
    }
    this.fnMouseEncoderSetopt(this.mouseEncoder, 2, size);
    this.runtime.free(size, sizeLayout.size);

    this.runtime.memoryBytes()[this.scratch] = input.anyButtonPressed ? 1 : 0;
    this.fnMouseEncoderSetopt(this.mouseEncoder, 3, this.scratch);
    this.runtime.memoryBytes()[this.scratch] = 1;
    this.fnMouseEncoderSetopt(this.mouseEncoder, 4, this.scratch);

    this.fnMouseEventSetAction(
      this.mouseEvent,
      input.action === "press" ? 0 : input.action === "release" ? 1 : 2,
    );
    if (input.button === null) {
      this.fnMouseEventClearButton(this.mouseEvent);
    } else {
      this.fnMouseEventSetButton(this.mouseEvent, input.button);
    }
    this.fnMouseEventSetMods(this.mouseEvent, input.mods);
    const positionLayout = this.runtime.layout("GhosttyMousePosition");
    const position = this.runtime.alloc(positionLayout.size);
    const positionView = this.runtime.memoryView();
    positionView.setFloat32(position + positionLayout.fields.x!.offset, input.x, true);
    positionView.setFloat32(position + positionLayout.fields.y!.offset, input.y, true);
    this.fnMouseEventSetPosition(this.mouseEvent, position);
    this.runtime.free(position, positionLayout.size);

    const written = this.fnAllocUsize();
    const encoded = this.encodeOutput(written, (output, outputSize) =>
      this.fnMouseEncoderEncode(this.mouseEncoder, this.mouseEvent, output, outputSize, written),
    );
    this.fnFreeUsize(written);
    return encoded;
  }

  setSelection(anchor: GhosttyPointInput, end: GhosttyPointInput): void {
    this.ensureActive();
    const selectionLayout = this.runtime.layout("GhosttySelection");
    const gridRefSize = this.runtime.layout("GhosttyGridRef").size;
    const selection = this.runtime.alloc(selectionLayout.size);
    let start = 0;
    let endRef = 0;
    try {
      this.runtime.setField(selection, "GhosttySelection", "size", selectionLayout.size);
      start = this.gridRef(anchor.x, anchor.y, anchor.tag ?? 1);
      endRef = this.gridRef(end.x, end.y, end.tag ?? 1);
      const startField = selectionLayout.fields.start!;
      const endField = selectionLayout.fields.end!;
      const mem = this.runtime.memoryBytes();
      mem.copyWithin(selection + startField.offset, start, start + startField.size);
      mem.copyWithin(selection + endField.offset, endRef, endRef + endField.size);
      this.fnTerminalSet(this.terminal, 21, selection);
    } finally {
      this.runtime.free(start, gridRefSize);
      this.runtime.free(endRef, gridRefSize);
      this.runtime.free(selection, selectionLayout.size);
    }
  }

  selectAll(): GhosttySelectionRange["screen"] | null {
    this.ensureActive();
    const layout = this.runtime.layout("GhosttySelection");
    const selection = this.runtime.alloc(layout.size);
    try {
      this.runtime.setField(selection, "GhosttySelection", "size", layout.size);
      if (this.fnTerminalSelectAll(this.terminal, selection) !== GHOSTTY_SUCCESS) {
        return null;
      }
      const start = this.pointFromGridRef(selection + layout.fields.start!.offset, 2);
      const end = this.pointFromGridRef(selection + layout.fields.end!.offset, 2);
      if (!start || !end) return null;
      this.fnTerminalSet(this.terminal, 21, selection);
      return { start, end };
    } finally {
      this.runtime.free(selection, layout.size);
    }
  }

  /** The live selection in screen coordinates; Ghostty moves it along with output. */
  selectionRange(): GhosttySelectionRange["screen"] | null {
    this.ensureActive();
    const layout = this.runtime.layout("GhosttySelection");
    const selection = this.runtime.alloc(layout.size);
    try {
      this.runtime.setField(selection, "GhosttySelection", "size", layout.size);
      if (this.fnTerminalGet(this.terminal, 31, selection) !== GHOSTTY_SUCCESS) {
        return null;
      }
      const start = this.pointFromGridRef(selection + layout.fields.start!.offset, 2);
      const end = this.pointFromGridRef(selection + layout.fields.end!.offset, 2);
      return start && end ? { start, end } : null;
    } finally {
      this.runtime.free(selection, layout.size);
    }
  }

  selectWord(col: number, row: number): GhosttySelectionRange | null {
    return this.selectAt(
      "GhosttyTerminalSelectWordOptions",
      "ghostty_terminal_select_word",
      col,
      row,
    );
  }

  selectLine(col: number, row: number): GhosttySelectionRange | null {
    return this.selectAt(
      "GhosttyTerminalSelectLineOptions",
      "ghostty_terminal_select_line",
      col,
      row,
    );
  }

  hyperlinkAt(col: number, row: number): string | null {
    this.ensureActive();
    const ref = this.gridRef(col, row);
    const written = this.fnAllocUsize();
    const sizeResult = this.fnGridRefHyperlinkUri(ref, 0, 0, written);
    const outputSize = this.runtime.memoryView().getUint32(written, true);
    let hyperlink: string | null = null;
    if (sizeResult === GHOSTTY_OUT_OF_SPACE && outputSize > 0) {
      const output = this.runtime.alloc(outputSize);
      const result = this.fnGridRefHyperlinkUri(ref, output, outputSize, written);
      const outputLength = this.runtime.memoryView().getUint32(written, true);
      if (result === GHOSTTY_SUCCESS && outputLength > 0) {
        hyperlink = decoder.decode(
          this.runtime.memoryBytes().subarray(output, output + outputLength),
        );
      }
      this.runtime.free(output, outputSize);
    }
    this.fnFreeUsize(written);
    this.runtime.free(ref, this.runtime.layout("GhosttyGridRef").size);
    return hyperlink;
  }

  clearSelection(): void {
    this.ensureActive();
    this.fnTerminalSet(this.terminal, 21, 0);
  }

  snapshot(): GhosttySnapshot {
    this.ensureActive();
    this.assertSuccess(
      "ghostty_render_state_update",
      this.fnRenderStateUpdate(this.renderState, this.terminal),
    );
    const cols = this.getU16(RENDER_DATA.cols);
    const rowCount = this.getU16(RENDER_DATA.rows);
    const dirty = this.getU32(RENDER_DATA.dirty);
    const foreground = this.getRenderColor(
      RENDER_DATA.foreground,
      DEFAULT_FOREGROUND,
      this.cachedForeground,
    );
    this.cachedForeground = foreground;
    const background = this.getRenderColor(
      RENDER_DATA.background,
      DEFAULT_BACKGROUND,
      this.cachedBackground,
    );
    this.cachedBackground = background;
    const cursorHasValue = this.getBool(RENDER_DATA.cursorHasValue);
    const cursor = cursorHasValue
      ? this.getRenderColor(RENDER_DATA.cursor, foreground, this.cachedCursor)
      : foreground;
    this.cachedCursor = cursor;
    const cursorInViewport = this.getBool(RENDER_DATA.cursorInViewport);
    const cursorVisible = this.getBool(RENDER_DATA.cursorVisible) && cursorInViewport;
    const cursorX = cursorInViewport ? this.getU16(RENDER_DATA.cursorX) : -1;
    const cursorY = cursorInViewport ? this.getU16(RENDER_DATA.cursorY) : -1;

    if (this.rows.length !== rowCount || this.rows.some((row) => row.cells.length !== cols)) {
      const blank = this.emptyCell(foreground, background);
      this.rows = Array.from({ length: rowCount }, () => ({
        cells: Array.from({ length: cols }, () => blank),
        text: "",
        isWrapContinuation: false,
        wrapsToNext: false,
      }));
    }

    const dirtyRows = new Set<number>();
    if (dirty !== 0) {
      this.assertSuccess(
        "ghostty_render_state_get(row iterator)",
        this.fnRenderStateGet(this.renderState, RENDER_DATA.rowIterator, this.rowIteratorSlot),
      );
      const iterator = this.runtime.readPointer(this.rowIteratorSlot);
      let rowIndex = 0;
      while (rowIndex < rowCount && this.fnRenderStateRowIteratorNext(iterator) !== 0) {
        const rowDirty = dirty === 2 || this.getRowBool(iterator, ROW_DATA.dirty);
        if (rowDirty) {
          this.rows[rowIndex] = this.readRow(iterator, cols, foreground, background);
          dirtyRows.add(rowIndex);
          this.runtime.memoryBytes()[this.scratch] = 0;
          this.fnRenderStateRowSet(iterator, 0, this.scratch);
        }
        rowIndex += 1;
      }
      this.runtime.memoryView().setUint32(this.scratch, 0, true);
      this.fnRenderStateSet(this.renderState, 0, this.scratch);
    }

    return {
      cols,
      rows: rowCount,
      foreground,
      background,
      cursor,
      cursorX,
      cursorY,
      cursorVisible,
      cursorBlinking: this.getBool(RENDER_DATA.cursorBlinking),
      cursorStyle: this.getU32(RENDER_DATA.cursorStyle),
      dirtyRows,
      rowData: this.rows,
    };
  }

  selectionText(): string {
    this.ensureActive();
    const options = this.runtime.alloc(SELECTION_FORMAT_OPTIONS_SIZE);
    const optionsView = this.runtime.memoryView();
    optionsView.setUint32(options, SELECTION_FORMAT_OPTIONS_SIZE, true);
    optionsView.setUint32(options + 4, 0, true);
    optionsView.setUint8(options + 8, 1);
    optionsView.setUint8(options + 9, 1);
    optionsView.setUint32(options + 12, 0, true);
    const written = this.fnAllocUsize();
    const sizeResult = this.fnTerminalSelectionFormatBuf(this.terminal, options, 0, 0, written);
    const outputSize = this.runtime.memoryView().getUint32(written, true);
    let text = "";
    if (sizeResult === GHOSTTY_OUT_OF_SPACE && outputSize > 0) {
      const output = this.runtime.alloc(outputSize);
      const result = this.fnTerminalSelectionFormatBuf(
        this.terminal,
        options,
        output,
        outputSize,
        written,
      );
      const outputLength = this.runtime.memoryView().getUint32(written, true);
      if (result === GHOSTTY_SUCCESS) {
        text = decoder.decode(this.runtime.memoryBytes().subarray(output, output + outputLength));
      }
      this.runtime.free(output, outputSize);
    }
    this.fnFreeUsize(written);
    this.runtime.free(options, SELECTION_FORMAT_OPTIONS_SIZE);
    return text;
  }

  viewportPointToScreen(col: number, row: number): { x: number; y: number } | null {
    return this.convertPoint(col, row, 1, 2);
  }

  screenPointToViewport(col: number, row: number): { x: number; y: number } | null {
    return this.convertPoint(col, row, 2, 1);
  }

  private convertPoint(
    col: number,
    row: number,
    fromTag: 1 | 2,
    toTag: 1 | 2,
  ): { x: number; y: number } | null {
    this.ensureActive();
    const ref = this.gridRef(col, row, fromTag);
    const point = this.pointFromGridRef(ref, toTag);
    this.runtime.free(ref, this.runtime.layout("GhosttyGridRef").size);
    return point;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    if (this.mouseEvent) this.runtime.call("ghostty_mouse_event_free", this.mouseEvent);
    if (this.mouseEncoder) this.runtime.call("ghostty_mouse_encoder_free", this.mouseEncoder);
    if (this.keyEvent) this.runtime.call("ghostty_key_event_free", this.keyEvent);
    if (this.keyEncoder) this.runtime.call("ghostty_key_encoder_free", this.keyEncoder);
    if (this.rowCellsSlot) {
      const cells = this.runtime.readPointer(this.rowCellsSlot);
      if (cells) this.fnRenderStateRowCellsFree(cells);
    }
    if (this.rowIteratorSlot) {
      const iterator = this.runtime.readPointer(this.rowIteratorSlot);
      if (iterator) this.fnRenderStateRowIteratorFree(iterator);
    }
    if (this.renderState) this.fnRenderStateFree(this.renderState);
    if (this.terminal) {
      if (this.ptyWriterId) this.runtime.detachPtyWriter(this.terminal, this.ptyWriterId);
      this.fnTerminalFree(this.terminal);
    }
    if (this.style) this.runtime.free(this.style, this.styleSize);
    if (this.scrollbar) {
      this.runtime.free(this.scrollbar, this.scrollbarSize);
    }
    if (this.graphemeScratch) this.runtime.free(this.graphemeScratch, GRAPHEME_SCRATCH_BYTES);
    if (this.scratch) this.runtime.free(this.scratch, 16);
    for (const slot of [
      this.mouseEventSlot,
      this.mouseEncoderSlot,
      this.keyEventSlot,
      this.keyEncoderSlot,
      this.rowCellsSlot,
      this.rowIteratorSlot,
      this.renderStateSlot,
      this.terminalSlot,
    ]) {
      this.runtime.freeOpaque(slot);
    }
  }

  private encodeOutput(
    written: number,
    encode: (output: number, outputSize: number) => number,
  ): string {
    const sizeResult = encode(0, 0);
    const outputSize = this.runtime.memoryView().getUint32(written, true);
    if (sizeResult === GHOSTTY_SUCCESS && outputSize === 0) return "";
    if (sizeResult !== GHOSTTY_OUT_OF_SPACE || outputSize === 0) return "";

    const output = this.runtime.alloc(outputSize);
    const result = encode(output, outputSize);
    const outputLength = this.runtime.memoryView().getUint32(written, true);
    const encoded =
      result === GHOSTTY_SUCCESS
        ? decoder.decode(this.runtime.memoryBytes().subarray(output, output + outputLength))
        : "";
    this.runtime.free(output, outputSize);
    return encoded;
  }

  private readRow(
    iterator: number,
    cols: number,
    defaultForeground: GhosttyColor,
    defaultBackground: GhosttyColor,
  ): GhosttyRow {
    this.assertSuccess(
      "ghostty_render_state_row_get(raw)",
      this.fnRenderStateRowGet(iterator, ROW_DATA.raw, this.scratch),
    );
    const rawRow = this.runtime.memoryView().getBigUint64(this.scratch, true);
    this.runtime.memoryBytes()[this.scratch + 8] = 0;
    this.assertSuccess(
      "ghostty_row_get(wrap continuation)",
      this.fnRowGet(rawRow, 2, this.scratch + 8),
    );
    const isWrapContinuation = this.runtime.memoryBytes()[this.scratch + 8] !== 0;
    this.runtime.memoryBytes()[this.scratch + 8] = 0;
    this.assertSuccess("ghostty_row_get(wrap)", this.fnRowGet(rawRow, 1, this.scratch + 8));
    const wrapsToNext = this.runtime.memoryBytes()[this.scratch + 8] !== 0;

    this.assertSuccess(
      "ghostty_render_state_row_get(cells)",
      this.fnRenderStateRowGet(iterator, ROW_DATA.cells, this.rowCellsSlot),
    );
    const cellsIterator = this.runtime.readPointer(this.rowCellsSlot);
    const cells: GhosttyCell[] = [];
    const stylePtr = this.style;
    const styleEnd = stylePtr + this.styleSize;
    const styleSizePtr = stylePtr + this.styleSizeOffset;
    let rowText = "";

    while (cells.length < cols && this.fnRenderStateRowCellsNext(cellsIterator) !== 0) {
      let foreground = this.getCellColor(cellsIterator, CELL_DATA.foreground, defaultForeground);
      let background = this.getCellColor(cellsIterator, CELL_DATA.background, defaultBackground);

      const bytesBeforeStyle = this.runtime.memoryBytes();
      bytesBeforeStyle.fill(0, stylePtr, styleEnd);
      this.runtime.memoryView().setUint32(styleSizePtr, this.styleSize, true);
      this.fnRenderStateRowCellsGet(cellsIterator, CELL_DATA.style, stylePtr);

      const styleBytes = this.runtime.memoryBytes();
      const styleView = this.runtime.memoryView();
      if (styleBytes[stylePtr + this.styleInverseOffset] !== 0) {
        const tmp = foreground;
        foreground = background;
        background = tmp;
      }
      if (styleBytes[stylePtr + this.styleFaintOffset] !== 0) {
        foreground = blend(foreground, background);
      }
      const bold = styleBytes[stylePtr + this.styleBoldOffset] !== 0;
      const italic = styleBytes[stylePtr + this.styleItalicOffset] !== 0;
      const invisible = styleBytes[stylePtr + this.styleInvisibleOffset] !== 0;
      const strikethrough = styleBytes[stylePtr + this.styleStrikethroughOffset] !== 0;
      const overline = styleBytes[stylePtr + this.styleOverlineOffset] !== 0;
      const underline =
        (this.styleUnderlineIsI32
          ? styleView.getInt32(stylePtr + this.styleUnderlineOffset, true)
          : styleBytes[stylePtr + this.styleUnderlineOffset]) !== 0;

      const graphemeLength = this.getCellU32(cellsIterator, CELL_DATA.graphemesLength);
      let text = "";
      if (graphemeLength === 1) {
        if (
          this.fnRenderStateRowCellsGet(
            cellsIterator,
            CELL_DATA.graphemes,
            this.graphemeScratch,
          ) === GHOSTTY_SUCCESS
        ) {
          const cp = this.runtime.memoryView().getUint32(this.graphemeScratch, true);
          text = cp <= 0x7f ? ASCII_CHARS[cp]! : String.fromCodePoint(cp);
        }
      } else if (graphemeLength > 1) {
        if (graphemeLength <= GRAPHEME_SCRATCH_CODEPOINTS) {
          if (
            this.fnRenderStateRowCellsGet(
              cellsIterator,
              CELL_DATA.graphemes,
              this.graphemeScratch,
            ) === GHOSTTY_SUCCESS
          ) {
            text = ghosttyCellText(this.runtime.memoryView(), graphemeLength, this.graphemeScratch);
          }
        } else {
          const bufferSize = graphemeLength * 4;
          const codepoints = this.runtime.alloc(bufferSize);
          if (
            this.fnRenderStateRowCellsGet(cellsIterator, CELL_DATA.graphemes, codepoints) ===
            GHOSTTY_SUCCESS
          ) {
            text = ghosttyCellText(this.runtime.memoryView(), graphemeLength, codepoints);
          }
          this.runtime.free(codepoints, bufferSize);
        }
      }
      let wide = 0;
      // A wrap spacer in the final column can follow a spacer tail.
      if (
        text.length === 0 &&
        (cells[cells.length - 1]?.text.length || cells.length === cols - 1)
      ) {
        this.assertSuccess(
          "ghostty_render_state_row_cells_get(raw)",
          this.fnRenderStateRowCellsGet(cellsIterator, CELL_DATA.raw, this.scratch),
        );
        const view = this.runtime.memoryView();
        const rawCell = view.getBigUint64(this.scratch, true);
        view.setUint32(this.scratch + 8, 0, true);
        this.assertSuccess(
          "ghostty_cell_get(wide)",
          this.fnCellGet(rawCell, RAW_CELL_DATA.wide, this.scratch + 8),
        );
        wide = this.runtime.memoryView().getUint32(this.scratch + 8, true);
      }
      cells.push({
        text,
        wide,
        foreground,
        background,
        bold,
        italic,
        invisible,
        strikethrough,
        overline,
        underline,
        selected: this.getCellBool(cellsIterator, CELL_DATA.selected),
      });
      rowText += text || " ";
    }
    const blank = this.emptyCell(defaultForeground, defaultBackground);
    while (cells.length < cols) {
      cells.push(blank);
    }
    return {
      cells,
      text: rowText.trimEnd(),
      isWrapContinuation,
      wrapsToNext,
    };
  }

  private gridRef(col: number, row: number, tag: 1 | 2 = 1): number {
    const pointLayout = this.runtime.layout("GhosttyPoint");
    const point = this.runtime.alloc(pointLayout.size);
    this.runtime.setField(point, "GhosttyPoint", "tag", tag);
    const pointValue = pointLayout.fields.value!;
    const view = this.runtime.memoryView();
    view.setUint16(point + pointValue.offset, Math.max(0, col), true);
    view.setUint32(point + pointValue.offset + 4, Math.max(0, row), true);
    const gridRefSize = this.runtime.layout("GhosttyGridRef").size;
    const gridRef = this.runtime.alloc(gridRefSize);
    this.runtime.setField(gridRef, "GhosttyGridRef", "size", gridRefSize);
    const result = this.fnTerminalGridRef(this.terminal, point, gridRef);
    this.runtime.free(point, pointLayout.size);
    if (result !== GHOSTTY_SUCCESS) {
      this.runtime.free(gridRef, gridRefSize);
      this.assertSuccess("ghostty_terminal_grid_ref", result);
    }
    return gridRef;
  }

  private selectAt(
    optionsName: "GhosttyTerminalSelectWordOptions" | "GhosttyTerminalSelectLineOptions",
    operation: "ghostty_terminal_select_word" | "ghostty_terminal_select_line",
    col: number,
    row: number,
  ): GhosttySelectionRange | null {
    this.ensureActive();
    const optionsLayout = this.runtime.layout(optionsName);
    const selectionLayout = this.runtime.layout("GhosttySelection");
    const options = this.runtime.alloc(optionsLayout.size);
    let ref = 0;
    let selection = 0;
    let range: GhosttySelectionRange | null = null;
    try {
      this.runtime.setField(options, optionsName, "size", optionsLayout.size);
      ref = this.gridRef(col, row);
      const refField = optionsLayout.fields.ref!;
      this.runtime.memoryBytes().copyWithin(options + refField.offset, ref, ref + refField.size);
      selection = this.runtime.alloc(selectionLayout.size);
      this.runtime.setField(selection, "GhosttySelection", "size", selectionLayout.size);
      const fn =
        operation === "ghostty_terminal_select_word"
          ? this.fnTerminalSelectWord
          : this.fnTerminalSelectLine;
      const result = fn(this.terminal, options, selection);
      if (result === GHOSTTY_SUCCESS) {
        const start = selection + selectionLayout.fields.start!.offset;
        const end = selection + selectionLayout.fields.end!.offset;
        const viewportStart = this.pointFromGridRef(start, 1);
        const viewportEnd = this.pointFromGridRef(end, 1);
        const screenStart = this.pointFromGridRef(start, 2);
        const screenEnd = this.pointFromGridRef(end, 2);
        if (viewportStart && viewportEnd && screenStart && screenEnd) {
          range = {
            viewport: { start: viewportStart, end: viewportEnd },
            screen: { start: screenStart, end: screenEnd },
          };
        }
        this.fnTerminalSet(this.terminal, 21, selection);
      }
    } finally {
      this.runtime.free(selection, selectionLayout.size);
      this.runtime.free(ref, this.runtime.layout("GhosttyGridRef").size);
      this.runtime.free(options, optionsLayout.size);
    }
    return range;
  }

  private pointFromGridRef(ref: number, tag: 1 | 2): { x: number; y: number } | null {
    const coordinateLayout = this.runtime.layout("GhosttyPointCoordinate");
    const coordinate = this.runtime.alloc(coordinateLayout.size);
    const result = this.fnTerminalPointFromGridRef(this.terminal, ref, tag, coordinate);
    const point =
      result === GHOSTTY_SUCCESS
        ? {
            x: this.runtime.readField(coordinate, "GhosttyPointCoordinate", "x"),
            y: this.runtime.readField(coordinate, "GhosttyPointCoordinate", "y"),
          }
        : null;
    this.runtime.free(coordinate, coordinateLayout.size);
    return point;
  }

  private getU16(data: number): number {
    this.runtime.memoryView().setUint16(this.scratch, 0, true);
    this.assertSuccess(
      "ghostty_render_state_get",
      this.fnRenderStateGet(this.renderState, data, this.scratch),
    );
    return this.runtime.memoryView().getUint16(this.scratch, true);
  }

  private getU32(data: number): number {
    this.runtime.memoryView().setUint32(this.scratch, 0, true);
    this.assertSuccess(
      "ghostty_render_state_get",
      this.fnRenderStateGet(this.renderState, data, this.scratch),
    );
    return this.runtime.memoryView().getUint32(this.scratch, true);
  }

  private getBool(data: number): boolean {
    this.runtime.memoryBytes()[this.scratch] = 0;
    this.assertSuccess(
      "ghostty_render_state_get",
      this.fnRenderStateGet(this.renderState, data, this.scratch),
    );
    return this.runtime.memoryBytes()[this.scratch] !== 0;
  }

  private getRenderColor(data: number, fallback: GhosttyColor, cached: GhosttyColor): GhosttyColor {
    const bytes = this.runtime.memoryBytes();
    bytes[this.scratch] = 0;
    bytes[this.scratch + 1] = 0;
    bytes[this.scratch + 2] = 0;
    if (this.fnRenderStateGet(this.renderState, data, this.scratch) !== GHOSTTY_SUCCESS) {
      return fallback;
    }
    const mem = this.runtime.memoryBytes();
    const r = mem[this.scratch] ?? 0;
    const g = mem[this.scratch + 1] ?? 0;
    const b = mem[this.scratch + 2] ?? 0;
    if (r === cached.r && g === cached.g && b === cached.b) return cached;
    if (r === fallback.r && g === fallback.g && b === fallback.b) return fallback;
    return Object.freeze({ r, g, b });
  }

  private getRowBool(iterator: number, data: number): boolean {
    this.runtime.memoryBytes()[this.scratch] = 0;
    return (
      this.fnRenderStateRowGet(iterator, data, this.scratch) === GHOSTTY_SUCCESS &&
      this.runtime.memoryBytes()[this.scratch] !== 0
    );
  }

  private getCellU32(iterator: number, data: number): number {
    this.runtime.memoryView().setUint32(this.scratch, 0, true);
    const result = this.fnRenderStateRowCellsGet(iterator, data, this.scratch);
    return result === GHOSTTY_SUCCESS ? this.runtime.memoryView().getUint32(this.scratch, true) : 0;
  }

  private getCellBool(iterator: number, data: number): boolean {
    this.runtime.memoryBytes()[this.scratch] = 0;
    return (
      this.fnRenderStateRowCellsGet(iterator, data, this.scratch) === GHOSTTY_SUCCESS &&
      this.runtime.memoryBytes()[this.scratch] !== 0
    );
  }

  private getCellColor(iterator: number, data: number, fallback: GhosttyColor): GhosttyColor {
    const bytes = this.runtime.memoryBytes();
    bytes[this.scratch] = 0;
    bytes[this.scratch + 1] = 0;
    bytes[this.scratch + 2] = 0;
    if (this.fnRenderStateRowCellsGet(iterator, data, this.scratch) !== GHOSTTY_SUCCESS) {
      return fallback;
    }
    const mem = this.runtime.memoryBytes();
    const r = mem[this.scratch] ?? 0;
    const g = mem[this.scratch + 1] ?? 0;
    const b = mem[this.scratch + 2] ?? 0;
    if (r === fallback.r && g === fallback.g && b === fallback.b) return fallback;
    return { r, g, b };
  }

  private emptyCell(foreground: GhosttyColor, background: GhosttyColor): GhosttyCell {
    const cached = this.cachedEmptyCell;
    if (cached && cached.foreground === foreground && cached.background === background) {
      return cached;
    }
    const cell = Object.freeze({
      text: "",
      wide: 0,
      foreground,
      background,
      bold: false,
      italic: false,
      invisible: false,
      strikethrough: false,
      overline: false,
      underline: false,
      selected: false,
    });
    this.cachedEmptyCell = cell;
    return cell;
  }

  private assertSuccess(operation: string, result: number): void {
    if (result !== GHOSTTY_SUCCESS) throw new Error(`${operation} failed with result ${result}`);
  }

  private ensureActive(): void {
    if (this.disposed) throw new Error("libghostty-vt terminal has been disposed");
  }
}

export function ghosttyColorsEqual(left: GhosttyColor, right: GhosttyColor): boolean {
  return sameColor(left, right);
}
