//! Multi-line text input for question cards: selection, clipboard, mouse and IME/dead-key support.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, Styled,
    StyledText, TextLayout, UTF16Selection, UnderlineStyle, Window, canvas, div, fill, point, px,
    rgb, rgba, size,
};
use unicode_segmentation::UnicodeSegmentation;

const CARET_WIDTH: f32 = 1.5;

#[derive(Debug, Clone, Copy)]
pub(super) enum TextFieldEvent {
    /// The text was edited.
    Changed,
    /// The user pressed Enter.
    Submitted,
}

pub(super) struct TextField {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    /// Layout of the last rendered frame, used to map between text offsets and pixels.
    layout: Option<TextLayout>,
    /// Whether a mouse selection started inside the field.
    selecting: bool,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            buffer: TextBuffer::default(),
            layout: None,
            selecting: false,
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.buffer.text
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.replace(self.buffer.selection(), text);
        self.edited(cx);
    }

    /// Delete the selection, or everything between the cursor and `target` when it is empty.
    fn delete_to(&mut self, target: usize, cx: &mut Context<Self>) {
        let selection = self.buffer.selection();
        let range = if selection.is_empty() {
            target.min(selection.start)..target.max(selection.start)
        } else {
            selection
        };
        if !range.is_empty() {
            self.buffer.replace(range, "");
            self.edited(cx);
        }
    }

    /// Copy the selection, returning whether there was one.
    fn copy(&self, cx: &mut Context<Self>) -> bool {
        let selection = self.buffer.selection();
        if selection.is_empty() {
            return false;
        }
        let text = self.buffer.text[selection].to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.insert(&text, cx);
        }
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        // AltGr arrives as Ctrl+Alt and must keep producing characters such as `@`.
        let control = modifiers.control && !modifiers.alt;
        // From an empty text box, the arrows move to the card's options.
        if self.text().is_empty() && matches!(event.keystroke.key.as_str(), "up" | "down") {
            return;
        }

        if !self.edit_with_key(&event.keystroke.key, control, modifiers.shift, cx) {
            let Some(target) = self.movement_target(&event.keystroke.key, control, modifiers.shift)
            else {
                // Characters are not handled here: they arrive through the input handler, which
                // is what makes dead keys and IMEs work.
                return;
            };
            self.buffer.move_to(target, modifiers.shift);
            cx.notify();
        }
        cx.stop_propagation();
    }

    /// Handle the keys that change the text or use the clipboard.
    fn edit_with_key(
        &mut self,
        key: &str,
        control: bool,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let buffer = &self.buffer;
        let cursor = buffer.cursor;
        match key {
            "enter" if shift => self.insert("\n", cx),
            "enter" => cx.emit(TextFieldEvent::Submitted),
            "backspace" if control => self.delete_to(buffer.previous_word(cursor), cx),
            "backspace" => self.delete_to(buffer.previous_grapheme(cursor), cx),
            "delete" if control => self.delete_to(buffer.next_word(cursor), cx),
            "delete" => self.delete_to(buffer.next_grapheme(cursor), cx),
            "a" if control => {
                self.buffer.select(0..buffer.text.len());
                cx.notify();
            }
            "c" if control => {
                self.copy(cx);
            }
            "x" if control => {
                if self.copy(cx) {
                    self.insert("", cx);
                }
            }
            "v" if control => self.paste(cx),
            "insert" if shift => self.paste(cx),
            _ => return false,
        }
        true
    }

    /// Where a navigation key moves the cursor.
    fn movement_target(&self, key: &str, control: bool, shift: bool) -> Option<usize> {
        let buffer = &self.buffer;
        let cursor = buffer.cursor;
        let selection = buffer.selection();
        // Moving without Shift first collapses the selection towards the movement.
        let collapse = !selection.is_empty() && !shift && !control;
        Some(match key {
            "left" if collapse => selection.start,
            "right" if collapse => selection.end,
            "left" if control => buffer.previous_word(cursor),
            "right" if control => buffer.next_word(cursor),
            "left" => buffer.previous_grapheme(cursor),
            "right" => buffer.next_grapheme(cursor),
            "up" => self.offset_in_adjacent_row(-1.0),
            "down" => self.offset_in_adjacent_row(1.0),
            "home" if control => 0,
            "end" if control => buffer.text.len(),
            "home" => buffer.line_start(cursor),
            "end" => buffer.line_end(cursor),
            _ => return None,
        })
    }

    /// Offset one visual row above (`-1.0`) or below (`1.0`) the cursor.
    fn offset_in_adjacent_row(&self, direction: f32) -> usize {
        let edge = if direction < 0.0 {
            0
        } else {
            self.buffer.text.len()
        };
        let Some(layout) = &self.layout else {
            return edge;
        };
        let Some(caret) = layout.position_for_index(self.buffer.cursor) else {
            return edge;
        };
        let row_center = caret.y + layout.line_height() * (direction + 0.5);
        let bounds = layout.bounds();
        if row_center < bounds.top() || row_center > bounds.bottom() {
            return edge;
        }
        self.offset_at(point(caret.x, row_center))
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let offset = self.layout.as_ref().map_or(0, |layout| {
            layout
                .index_for_position(position)
                .unwrap_or_else(|nearest| nearest)
        });
        self.buffer.clamp(offset)
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let offset = self.offset_at(event.position);
        match event.click_count {
            2 => self.buffer.select(self.buffer.word_at(offset)),
            count if count > 2 => self.buffer.select(0..self.buffer.text.len()),
            _ => self.buffer.move_to(offset, event.modifiers.shift),
        }
        self.selecting = event.click_count == 1;
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selecting &= event.pressed_button == Some(MouseButton::Left);
        if self.selecting {
            self.buffer.move_to(self.offset_at(event.position), true);
            cx.notify();
        }
    }

    /// The composition underline or the selection background, if there is something to mark.
    fn highlight(&self) -> Option<(Range<usize>, HighlightStyle)> {
        if let Some(marked) = self.buffer.marked.clone() {
            let underline = UnderlineStyle {
                thickness: px(1.0),
                ..Default::default()
            };
            let style = HighlightStyle {
                underline: Some(underline),
                ..Default::default()
            };
            return Some((marked, style));
        }
        let style = HighlightStyle {
            background_color: Some(rgba(0x3B82F699).into()),
            ..Default::default()
        };
        Some((self.buffer.selection(), style)).filter(|(range, _)| !range.is_empty())
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range);
        *adjusted_range = Some(self.buffer.range_to_utf16(&range));
        Some(self.buffer.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.cursor < self.buffer.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.buffer.marked.as_ref()?;
        Some(self.buffer.range_to_utf16(marked))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(self.buffer.edit_range(range), text);
        self.edited(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.buffer.edit_range(range);
        self.buffer
            .replace_and_mark(range, new_text, new_selected_range);
        self.edited(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.buffer.range_from_utf16(&range_utf16);
        let start = layout.position_for_index(range.start)?;
        let end = layout.position_for_index(range.end)?;
        Some(Bounds::from_corners(
            start,
            point(end.x, end.y + layout.line_height()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.offset_to_utf16(self.offset_at(point)))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active() && self.focus_handle.is_focused(window);
        let empty = self.buffer.text.is_empty();

        let text = match (empty, active) {
            (true, false) => "Click here and type a reply...".to_string(),
            (true, true) => "Type a reply...".to_string(),
            (false, _) => self.buffer.text.clone(),
        };
        let styled_text = StyledText::new(text).with_highlights(self.highlight());
        let layout = styled_text.layout().clone();
        self.layout = Some(layout.clone());

        let cursor = self.buffer.cursor;
        let focus_handle = self.focus_handle.clone();
        let field = cx.entity();
        let caret = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(&focus_handle, ElementInputHandler::new(bounds, field), cx);
                if active && let Some(position) = layout.position_for_index(cursor) {
                    let caret = size(px(CARET_WIDTH), layout.line_height());
                    window.paint_quad(fill(Bounds::new(position, caret), rgb(0x9BC2FF)));
                }
            },
        );

        div()
            .id("input")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .cursor_text()
            .relative()
            .w_full()
            .min_h(px(34.0))
            .px_2p5()
            .py_1p5()
            .rounded_lg()
            .bg(rgba(0x0C0E13CC))
            .border_1()
            .border_color(if active {
                rgba(0x5B9BFFCC)
            } else {
                rgba(0xFFFFFF1F)
            })
            .text_xs()
            .text_color(if empty { rgb(0x6E7787) } else { rgb(0xFFFFFF) })
            .child(styled_text)
            .child(caret.absolute().top_0().left_0().size_full())
    }
}

/// Text with a selection. Every offset is a byte offset on a character boundary.
#[derive(Debug, Default)]
struct TextBuffer {
    text: String,
    /// Fixed end of the selection; equals `cursor` when nothing is selected.
    anchor: usize,
    cursor: usize,
    /// Text being composed by an IME.
    marked: Option<Range<usize>>,
}

impl TextBuffer {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn select(&mut self, range: Range<usize>) {
        self.anchor = self.clamp(range.start);
        self.cursor = self.clamp(range.end);
    }

    fn move_to(&mut self, offset: usize, extend_selection: bool) {
        self.cursor = self.clamp(offset);
        if !extend_selection {
            self.anchor = self.cursor;
        }
    }

    /// Replace `range` and leave the cursor after the new text.
    fn replace(&mut self, range: Range<usize>, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.replace_range(range.clone(), &text);
        self.cursor = range.start + text.len();
        self.anchor = self.cursor;
        self.marked = None;
    }

    /// Like [`Self::replace`], but keep the new text marked as an unfinished composition.
    /// `selected` is in UTF-16 units relative to `text`.
    fn replace_and_mark(
        &mut self,
        range: Range<usize>,
        text: &str,
        selected: Option<Range<usize>>,
    ) {
        let start = range.start;
        self.replace(range, text);
        let end = self.cursor;
        if end > start {
            self.marked = Some(start..end);
        }
        if let Some(selected) = selected {
            let base = self.offset_to_utf16(start);
            let selected = self.range_from_utf16(&(base + selected.start..base + selected.end));
            self.select(selected.start.min(end)..selected.end.min(end));
        }
    }

    /// Range an input handler edit applies to: explicit, else the composition, else the selection.
    fn edit_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|range| self.range_from_utf16(&range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    /// Nearest valid offset at or before `offset`.
    fn clamp(&self, offset: usize) -> usize {
        self.text.floor_char_boundary(offset)
    }

    fn previous_grapheme(&self, offset: usize) -> usize {
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        offset
            + self.text[offset..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    /// Start of the whitespace-delimited word before `offset`.
    fn previous_word(&self, offset: usize) -> usize {
        self.word_at(self.text[..offset].trim_end().len()).start
    }

    /// Start of the whitespace-delimited word after `offset`.
    fn next_word(&self, offset: usize) -> usize {
        let rest = &self.text[self.word_at(offset).end..];
        self.text.len() - rest.trim_start().len()
    }

    fn word_at(&self, offset: usize) -> Range<usize> {
        let start = self.text[..offset]
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map_or(0, |(index, c)| index + c.len_utf8());
        let end = self.text[offset..]
            .find(char::is_whitespace)
            .map_or(self.text.len(), |length| offset + length);
        start..end
    }

    fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |index| index + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |length| offset + length)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset].encode_utf16().count()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        for (index, c) in self.text.char_indices() {
            if units >= offset {
                return index;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.offset_from_utf16(range.start);
        start..self.offset_from_utf16(range.end).max(start)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    fn focused_field(cx: &mut TestAppContext) -> (Entity<TextField>, &mut VisualTestContext) {
        let (field, cx) = cx.add_window_view(|window, cx| {
            let field = TextField::new(cx);
            field.focus_handle.focus(window, cx);
            field
        });
        cx.run_until_parked();
        (field, cx)
    }

    fn text(field: &Entity<TextField>, cx: &mut VisualTestContext) -> String {
        field.read_with(cx, |field, _| field.text().to_string())
    }

    #[gpui::test]
    fn keyboard_edits_and_selects(cx: &mut TestAppContext) {
        let (field, cx) = focused_field(cx);
        cx.simulate_input("uno dos tres");
        cx.simulate_keystrokes("ctrl-backspace");
        assert_eq!(text(&field, cx), "uno dos ");
        cx.simulate_keystrokes("ctrl-left shift-right shift-right");
        cx.simulate_input("X");
        assert_eq!(text(&field, cx), "uno Xs ");
        cx.simulate_keystrokes("home delete end shift-enter");
        cx.simulate_input("y");
        assert_eq!(text(&field, cx), "no Xs \ny");
    }

    #[gpui::test]
    fn clipboard_copies_cuts_and_pastes(cx: &mut TestAppContext) {
        let (field, cx) = focused_field(cx);
        cx.simulate_input("copiar");
        cx.simulate_keystrokes("ctrl-a ctrl-c right ctrl-v");
        assert_eq!(text(&field, cx), "copiarcopiar");
        cx.simulate_keystrokes("ctrl-a ctrl-x");
        assert_eq!(text(&field, cx), "");
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(text(&field, cx), "copiarcopiar");
        // Copying without a selection must not wipe the clipboard.
        cx.simulate_keystrokes("ctrl-c ctrl-v");
        assert_eq!(text(&field, cx), "copiarcopiar".repeat(2));
    }

    #[gpui::test]
    fn vertical_movement_follows_visual_rows(cx: &mut TestAppContext) {
        let (field, cx) = focused_field(cx);
        cx.simulate_input("ab");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("cd");
        cx.simulate_keystrokes("up");
        cx.simulate_input("1");
        cx.simulate_keystrokes("up");
        cx.simulate_input("0");
        cx.simulate_keystrokes("down down");
        cx.simulate_input("2");
        assert_eq!(text(&field, cx), "0ab1\ncd2");
    }

    #[gpui::test]
    fn enter_submits_without_changing_the_text(cx: &mut TestAppContext) {
        let (field, cx) = focused_field(cx);
        let mut events = cx.events(&field);
        cx.simulate_input("ok");
        while events.try_recv().is_ok() {}
        cx.simulate_keystrokes("enter");
        assert!(matches!(events.try_recv(), Ok(TextFieldEvent::Submitted)));
        assert_eq!(text(&field, cx), "ok");
    }

    #[gpui::test]
    fn mouse_selects_by_dragging(cx: &mut TestAppContext) {
        let (field, cx) = focused_field(cx);
        cx.simulate_input("hello");
        let end = field.read_with(cx, |field, _| {
            let layout = field.layout.as_ref().unwrap();
            layout.position_for_index(5).unwrap() + point(px(0.0), layout.line_height() / 2.0)
        });
        let start = field.read_with(cx, |field, _| {
            let layout = field.layout.as_ref().unwrap();
            layout.position_for_index(1).unwrap() + point(px(0.0), layout.line_height() / 2.0)
        });
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.simulate_input("i");
        assert_eq!(text(&field, cx), "hi");
    }

    fn buffer(text: &str) -> TextBuffer {
        let mut buffer = TextBuffer::default();
        buffer.replace(0..0, text);
        buffer
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut buffer = buffer("hello world");
        buffer.select(6..11);
        buffer.replace(buffer.selection(), "clink");
        assert_eq!(buffer.text, "hello clink");
        assert_eq!(buffer.selection(), 11..11);
    }

    #[test]
    fn shift_movement_extends_the_selection_both_ways() {
        let mut buffer = buffer("abcd");
        buffer.move_to(2, false);
        buffer.move_to(0, true);
        assert_eq!(buffer.selection(), 0..2);
        buffer.move_to(4, true);
        assert_eq!(buffer.selection(), 2..4);
    }

    #[test]
    fn graphemes_move_as_one_character() {
        let text = "a\u{1F469}\u{200D}\u{1F4BB}e\u{301}";
        let buffer = buffer(text);
        let emoji_end = text.len() - "e\u{301}".len();
        assert_eq!(buffer.previous_grapheme(text.len()), emoji_end);
        assert_eq!(buffer.previous_grapheme(emoji_end), 1);
        assert_eq!(buffer.next_grapheme(1), emoji_end);
        assert_eq!(buffer.next_grapheme(text.len()), text.len());
        assert_eq!(buffer.previous_grapheme(0), 0);
    }

    #[test]
    fn words_and_lines_have_boundaries() {
        let buffer = buffer("añadir  dos\nlíneas");
        assert_eq!(buffer.next_word(0), "añadir  ".len());
        assert_eq!(buffer.next_word("añadir ".len()), "añadir  ".len());
        assert_eq!(buffer.next_word(buffer.text.len()), buffer.text.len());
        assert_eq!(buffer.previous_word("añadir  dos".len()), "añadir  ".len());
        assert_eq!(buffer.previous_word("añadir  ".len()), 0);
        assert_eq!(buffer.word_at(3), 0.."añadir".len());
        let second_line = "añadir  dos\n".len();
        assert_eq!(buffer.line_start(buffer.text.len()), second_line);
        assert_eq!(buffer.line_end(0), second_line - 1);
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let buffer = buffer("ñ👍x");
        assert_eq!(buffer.range_to_utf16(&(2..6)), 1..3);
        assert_eq!(buffer.range_from_utf16(&(1..3)), 2..6);
        assert_eq!(buffer.range_from_utf16(&(1..99)), 2..7);
    }

    #[test]
    fn composition_is_replaced_until_committed() {
        let mut buffer = buffer("ñ ");
        buffer.replace_and_mark(buffer.edit_range(None), "に", Some(1..1));
        assert_eq!(buffer.marked, Some(3..6));
        buffer.replace_and_mark(buffer.edit_range(None), "にほ", Some(0..1));
        assert_eq!(buffer.text, "ñ にほ");
        assert_eq!(buffer.selection(), 3..6);
        buffer.replace(buffer.edit_range(None), "日本");
        assert_eq!(buffer.text, "ñ 日本");
        assert_eq!(buffer.marked, None);
    }

    #[test]
    fn pasted_windows_line_endings_are_normalized() {
        assert_eq!(buffer("a\r\nb\rc").text, "a\nb\nc");
    }

    #[test]
    fn stale_offsets_are_clamped_to_characters() {
        let buffer = buffer("ñ");
        assert_eq!(buffer.clamp(1), 0);
        assert_eq!(buffer.clamp(50), 2);
    }
}
