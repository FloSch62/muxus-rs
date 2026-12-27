//! A line of text typed into one of the reader's fields (the page number, the zoom, the
//! password): what is there, where the caret is, and whether all of it is selected, as it
//! is when a field of the toolbar is clicked.

use muxus_ui::gpui_kit::Keystroke;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Typed {
    pub text: Vec<char>,
    pub caret: usize,
    /// All of it is selected: what is typed next replaces it.
    pub all: bool,
}

/// What a key did to a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Typing {
    /// The text or the caret changed, or the key is one the field keeps to itself.
    Edited,
    /// Enter: what was typed is to be taken.
    Submitted,
    /// Escape: the field is left as it was.
    Left,
    /// The clipboard is to be put in.
    Paste,
}

impl Typed {
    /// A field holding `text`, all of it selected.
    pub fn selected(text: &str) -> Self {
        let text: Vec<char> = text.chars().collect();
        Self {
            caret: text.len(),
            all: !text.is_empty(),
            text,
        }
    }

    pub fn string(&self) -> String {
        self.text.iter().collect()
    }

    pub fn select_all(&mut self) {
        self.caret = self.text.len();
        self.all = !self.text.is_empty();
    }

    /// Puts `text` where the caret is, in place of what is selected.
    pub fn insert(&mut self, text: &str) {
        if self.all {
            self.text.clear();
            self.caret = 0;
            self.all = false;
        }
        for letter in text.chars().filter(|letter| !letter.is_control()) {
            self.text.insert(self.caret, letter);
            self.caret += 1;
        }
    }

    pub fn key(&mut self, keystroke: &Keystroke) -> Typing {
        let chord = keystroke.modifiers.control || keystroke.modifiers.platform;
        let end = self.text.len();
        match keystroke.key.as_str() {
            "enter" => return Typing::Submitted,
            "escape" => return Typing::Left,
            "v" if chord => return Typing::Paste,
            "a" if chord => self.select_all(),
            "backspace" | "delete" if self.all => {
                self.text.clear();
                self.caret = 0;
                self.all = false;
            }
            "backspace" => {
                if self.caret > 0 {
                    self.caret -= 1;
                    self.text.remove(self.caret);
                }
            }
            "delete" => {
                if self.caret < end {
                    self.text.remove(self.caret);
                }
            }
            "left" | "home" => {
                self.caret = if self.all || keystroke.key == "home" {
                    0
                } else {
                    self.caret.saturating_sub(1)
                };
                self.all = false;
            }
            "right" | "end" => {
                self.caret = if self.all || keystroke.key == "end" {
                    end
                } else {
                    (self.caret + 1).min(end)
                };
                self.all = false;
            }
            _ => {
                let typed = keystroke
                    .key_char
                    .as_deref()
                    .filter(|_| !chord && !keystroke.modifiers.alt);
                if let Some(typed) = typed {
                    self.insert(typed);
                }
            }
        }
        Typing::Edited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(typed: &mut Typed, keys: &'static str) -> Vec<Typing> {
        keys.split(' ')
            .map(|key| {
                let mut keystroke = Keystroke::parse(key).unwrap();
                // A letter or a digit comes with what it types.
                if keystroke.key.chars().count() == 1 && !keystroke.modifiers.modified() {
                    keystroke.key_char = Some(keystroke.key.clone());
                }
                typed.key(&keystroke)
            })
            .collect()
    }

    #[test]
    fn typing_replaces_what_is_selected_and_edits_at_the_caret() {
        let mut field = Typed::selected("95%");
        assert!(field.all);
        press(&mut field, "1 2 0");
        assert_eq!(field.string(), "120");
        press(&mut field, "left backspace 5");
        assert_eq!((field.string().as_str(), field.caret), ("150", 2));
        press(&mut field, "home delete end 0");
        assert_eq!(field.string(), "500");
        // All of it again, and gone with one key.
        press(&mut field, "ctrl-a");
        assert!(field.all);
        press(&mut field, "backspace");
        assert_eq!((field.string().as_str(), field.all), ("", false));
        // Nothing to select in an empty field.
        assert!(!Typed::selected("").all);
    }

    #[test]
    fn enter_escape_and_pasting_are_the_views_to_act_on() {
        let mut field = Typed::selected("3");
        assert_eq!(
            press(&mut field, "enter escape ctrl-v"),
            [Typing::Submitted, Typing::Left, Typing::Paste]
        );
        assert_eq!(field.string(), "3");
        // What is pasted loses its line ends.
        field.insert("se\ncret\n");
        assert_eq!(field.string(), "secret");
    }
}
