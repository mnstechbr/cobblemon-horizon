//! Vanilla EditBox (1.21.1) as Cobblemon's editors use it, unbordered: the caret, shift selection, ctrl word moves
//! and deletes, the clipboard, the shown window of a value wider than the box (displayPos), the caret blinking every
//! 300 ms from focus, the "_" / bar caret and the selection highlight. Positions count chars.
use std::time::Instant;

use mod_api::client::widgets::{TextField, Widgets};
use mod_api::{ClientHost, DrawContext, GuiDraw, Text};

/// EditBox's default text colour and the caret bar's colour (-3092272).
const COLOR: u32 = 0xFFE0E0E0;
const CARET: u32 = 0xFFD0D0D0;
/// GLFW modifier bits.
const SHIFT: u32 = 1;
const CTRL: u32 = 2;

pub struct EditBox {
    pub value: String,
    cursor: usize,
    highlight: usize,
    display: usize,
    max: usize,
    /// ConfigVariable's NUMBER filter.
    number: bool,
    /// getInnerWidth (the width, unbordered).
    width: f32,
    focused_at: Instant,
    /// setValue's caret to the end, scrolled into view at the first draw (the font is needed).
    fresh: bool,
}

pub fn measure(host: &dyn ClientHost) -> impl Fn(&str) -> f32 + '_ {
    move |s: &str| host.text_width(&Text::literal(s)).map_or(0.0, |w| w as f32)
}

/// ConfigVariable's NUMBER filter: a number, blank, "." or "-".
pub fn number_ok(s: &str) -> bool {
    s.parse::<f64>().is_ok() || s.trim().is_empty() || s == "." || s == "-"
}

/// Font.plainSubstrByWidth: how many chars of `s` fit in `max` pixels, from the start or (`tail`) from the end.
fn fit(w: &dyn Fn(&str) -> f32, s: &str, max: f32, tail: bool) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let part = |n: usize| -> String { if tail { chars[chars.len() - n..].iter().collect() } else { chars[..n].iter().collect() } };
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if w(&part(mid)) <= max { lo = mid } else { hi = mid - 1 }
    }
    lo
}

impl EditBox {
    pub fn new(value: &str, max: usize, number: bool, width: f32) -> Self {
        let mut b = EditBox { value: String::new(), cursor: 0, highlight: 0, display: 0, max, number, width, focused_at: Instant::now(), fresh: true };
        // setValue: cut to the max length, caret to the end (scrolled there once drawn).
        b.value = value.chars().take(max).collect();
        b.cursor = b.len();
        b.highlight = b.cursor;
        b
    }

    fn len(&self) -> usize {
        self.value.chars().count()
    }

    fn sub(&self, a: usize, b: usize) -> String {
        self.value.chars().skip(a).take(b.saturating_sub(a)).collect()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn focus(&mut self) {
        self.focused_at = Instant::now();
    }

    /// (Util.getMillis() - focusedTime) / 300 % 2 == 0.
    pub fn blink(&self) -> bool {
        self.focused_at.elapsed().as_millis() / 300 % 2 == 0
    }

    fn scroll_to(&mut self, w: &dyn Fn(&str) -> f32, i: usize) {
        self.display = self.display.min(self.len());
        let k = fit(w, &self.sub(self.display, self.len()), self.width, false) + self.display;
        if i == self.display {
            self.display = self.display.saturating_sub(fit(w, &self.value, self.width, true));
        }
        if i > k {
            self.display += i - k;
        } else if i <= self.display {
            self.display = i;
        }
        self.display = self.display.min(self.len());
    }

    fn set_cursor(&mut self, w: &dyn Fn(&str) -> f32, i: usize) {
        self.cursor = i.min(self.len());
        self.scroll_to(w, self.cursor);
    }

    fn set_highlight(&mut self, w: &dyn Fn(&str) -> f32, i: usize) {
        self.highlight = i.min(self.len());
        self.scroll_to(w, self.highlight);
    }

    pub fn move_to(&mut self, w: &dyn Fn(&str) -> f32, i: usize, shift: bool) {
        self.set_cursor(w, i);
        if !shift {
            self.set_highlight(w, self.cursor);
        }
    }

    /// getWordPosition(n, cursor, true).
    fn word_pos(&self, n: i32) -> usize {
        let v: Vec<char> = self.value.chars().collect();
        let mut j = self.cursor;
        for _ in 0..n.unsigned_abs() {
            if n > 0 {
                j = v[j.min(v.len())..].iter().position(|&c| c == ' ').map_or(v.len(), |p| p + j);
                while j < v.len() && v[j] == ' ' {
                    j += 1;
                }
            } else {
                while j > 0 && v[j - 1] == ' ' {
                    j -= 1;
                }
                while j > 0 && v[j - 1] != ' ' {
                    j -= 1;
                }
            }
        }
        j
    }

    fn selected(&self) -> String {
        self.sub(self.cursor.min(self.highlight), self.cursor.max(self.highlight))
    }

    /// insertText: replaces the selection, cut to the room left, kept only when the filter accepts it.
    pub fn insert(&mut self, w: &dyn Fn(&str) -> f32, text: &str) {
        let (i, j) = (self.cursor.min(self.highlight), self.cursor.max(self.highlight));
        let room = self.max.saturating_sub(self.len() - (j - i));
        // SharedConstants.filterText: no section signs, control characters or DEL.
        let text: String = text.chars().filter(|&c| c != '§' && c >= ' ' && c != '\u{7f}').take(room).collect();
        let next = format!("{}{}{}", self.sub(0, i), text, self.sub(j, self.len()));
        if !self.number || number_ok(&next) {
            self.value = next;
            self.set_cursor(w, i + text.chars().count());
            self.set_highlight(w, self.cursor);
        }
    }

    /// deleteCharsToPos.
    fn delete_to(&mut self, w: &dyn Fn(&str) -> f32, i: usize) {
        if self.value.is_empty() {
            return;
        }
        if self.highlight != self.cursor {
            return self.insert(w, "");
        }
        let (a, b) = (i.min(self.cursor), i.max(self.cursor));
        if a != b {
            let next = format!("{}{}", self.sub(0, a), self.sub(b, self.len()));
            if !self.number || number_ok(&next) {
                self.value = next;
                self.move_to(w, a, false);
            }
        }
    }

    /// deleteText: a char (or with ctrl a word) before (-1) or after (1) the caret.
    fn delete(&mut self, w: &dyn Fn(&str) -> f32, n: i32, ctrl: bool) {
        let to = if ctrl { self.word_pos(n) } else { (self.cursor as i64 + n as i64).clamp(0, self.len() as i64) as usize };
        self.delete_to(w, to);
    }

    /// EditBox.keyPressed while focused. True when the key was the box's.
    pub fn key(&mut self, host: &dyn ClientHost, key: &str, mods: u32) -> bool {
        let w = measure(host);
        let (shift, ctrl) = (mods & SHIFT != 0, mods & CTRL != 0);
        match key.strip_prefix("key.keyboard.").unwrap_or(key) {
            "a" if ctrl && !shift => {
                self.move_to(&w, self.len(), false);
                self.set_highlight(&w, 0);
            }
            "c" if ctrl && !shift => {
                host.set_clipboard_text(&self.selected());
            }
            "v" if ctrl && !shift => {
                let text = host.clipboard_text().unwrap_or_default();
                self.insert(&w, &text);
            }
            "x" if ctrl && !shift => {
                host.set_clipboard_text(&self.selected());
                self.insert(&w, "");
            }
            "backspace" => self.delete(&w, -1, ctrl),
            "delete" => self.delete(&w, 1, ctrl),
            "right" => {
                let to = if ctrl { self.word_pos(1) } else { (self.cursor + 1).min(self.len()) };
                self.move_to(&w, to, shift);
            }
            "left" => {
                let to = if ctrl { self.word_pos(-1) } else { self.cursor.saturating_sub(1) };
                self.move_to(&w, to, shift);
            }
            "home" => self.move_to(&w, 0, shift),
            "end" => self.move_to(&w, self.len(), shift),
            _ => return false,
        }
        true
    }

    /// charTyped (isAllowedChatCharacter).
    pub fn typed(&mut self, host: &dyn ClientHost, ch: char) {
        self.insert(&measure(host), &ch.to_string());
    }

    /// EditBox.onClick: the caret to the clicked char of the shown text, `dx` pixels from the box's x.
    pub fn click(&mut self, w: &dyn Fn(&str) -> f32, dx: f32, shift: bool) {
        let shown = self.sub(self.display, self.len());
        let shown: String = shown.chars().take(fit(w, &shown, self.width, false)).collect();
        self.move_to(w, fit(w, &shown, dx.floor(), false) + self.display, shift);
    }

    // Widgets builds the native TextFieldView, including the game's invert/additive
    // selection pass. Keep our input, horizontal scroll and caret blink timing.
    fn selection_view(&self, x: f32, y: f32, visible_tail: String) -> TextField {
        let mut field = TextField::new([x, y, self.width, 11.0], self.max.saturating_sub(self.display));
        field.bordered = false;
        field.text_color = COLOR;
        field.edit.value = visible_tail;
        field.edit.cursor = self.cursor.saturating_sub(self.display);
        field.edit.highlight = self.highlight.saturating_sub(self.display);
        field
    }

    /// EditBox.renderWidget unbordered at (x, y).
    pub fn draw(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, x: f32, y: f32, focused: bool) {
        let w = measure(host);
        if std::mem::take(&mut self.fresh) {
            self.move_to(&w, self.cursor, false);
        }
        let all = self.sub(self.display, self.len());
        let shown: String = all.chars().take(fit(&w, &all, self.width, false)).collect();
        let n_shown = shown.chars().count();
        let j = self.cursor as i64 - self.display as i64;
        let in_view = j >= 0 && j as usize <= n_shown;
        let caret = focused && self.blink() && in_view;
        let (l, m) = (x as i32, y as i32);
        let head: String = if in_view { shown.chars().take(j as usize).collect() } else { shown.clone() };
        let mut n = if shown.is_empty() { l } else { l + w(&head) as i32 + 1 };
        let bar = self.cursor < self.len() || self.len() >= self.max;
        let mut p = n;
        if !in_view {
            p = if j > 0 { l + self.width as i32 } else { l };
        } else if bar {
            p = n - 1;
            n -= 1;
        }
        let mut ops = vec![];
        let o = (self.highlight as i64 - self.display as i64).clamp(0, n_shown as i64) as usize;
        if focused && o as i64 != j {
            let mut widgets = Widgets::new();
            widgets.add_text_field(self.selection_view(l as f32, m as f32, all));
            // Leave the drawing-only widget unfocused: our own caret is drawn below.
            let _ = widgets.draw(d, host, [x, y]);
        } else if !shown.is_empty() {
            ops.push(GuiDraw::Text { text: Text::literal(head.clone()), x: l, y: m, color: COLOR, shadow: true });
            if in_view && (j as usize) < n_shown {
                ops.push(GuiDraw::Text { text: Text::literal(shown.chars().skip(j as usize).collect::<String>()), x: n, y: m, color: COLOR, shadow: true });
            }
        }
        if caret {
            if bar {
                ops.push(GuiDraw::Fill { x0: p, y0: m - 1, x1: p + 1, y1: m + 10, color: CARET });
            } else {
                ops.push(GuiDraw::Text { text: Text::literal("_"), x: p, y: m, color: COLOR, shadow: true });
            }
        }
        let _ = d.gui_paint(&ops);
    }
}

#[cfg(test)]
#[test]
fn edit_box_rules() {
    let w = |s: &str| s.chars().count() as f32 * 6.0;
    let mut b = EditBox::new("hello world", 32, false, 30.0);
    b.move_to(&w, 11, false);
    assert_eq!(b.display, 6, "the end in view: 5 chars of 6 px fit in 30");
    assert_eq!(b.word_pos(-1), 6);
    b.move_to(&w, 6, false);
    assert_eq!(b.word_pos(1), 11);
    b.delete(&w, -1, true);
    assert_eq!((b.value.as_str(), b.cursor), ("world", 0));
    b.move_to(&w, 5, true);
    b.insert(&w, "x§y");
    assert_eq!((b.value.as_str(), b.cursor, b.highlight), ("xy", 2, 2));
    let mut full = EditBox::new("abc", 4, false, 100.0);
    full.insert(&w, "def");
    assert_eq!(full.value, "abcd", "cut to the room left");
    let mut num = EditBox::new("1", 10, true, 100.0);
    num.insert(&w, "a");
    num.insert(&w, ".5");
    assert_eq!(num.value, "1.5");
    num.move_to(&w, 0, false);
    num.click(&w, 7.0, false);
    assert_eq!(num.cursor, 1);
    assert!(number_ok("-") && number_ok("") && !number_ok("1a"));
}

#[test]
fn native_selection_tracks_scrolled_character_offsets() {
    let mut b = EditBox::new("Açúcar", 12, false, 20.0);
    b.display = 2;
    b.cursor = 5;
    b.highlight = 1;
    let field = b.selection_view(3.0, 4.0, b.sub(b.display, b.len()));
    assert_eq!(field.edit.value, "úcar");
    assert_eq!((field.edit.cursor, field.edit.highlight), (3, 0));
    assert_eq!(field.edit.max_length, 10);
    assert!(!field.bordered);
    assert_eq!(field.rect, [3.0, 4.0, 20.0, 11.0]);
}
