//! Vim-style editing of the one-line search query, plus the normal-mode keys
//! the window acts on (moving between cards, opening menus...). Insert mode
//! itself is left to the text box; this handles normal and visual mode.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    /// A letter with Ctrl held: Ctrl-hjkl move between cards, Ctrl-r redoes.
    Ctrl(char),
    Esc,
    Enter,
    Backspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMove {
    Left(usize),
    Right(usize),
    Up(usize),
    Down(usize),
    First,
    Last,
}

/// What the window should do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Insert mode was entered; put the text box's cursor at `Vim::cursor`.
    Insert,
    Card(CardMove),
    /// Plain `j`/`k`: up or down a list, where there's one.
    Line(CardMove),
    /// `q`: show hint labels.
    Hints,
    /// `gs`: open Settings.
    Settings,
    /// `:`: start a command line.
    Command,
    /// `gd`: show the deck list.
    Decks,
    /// `gb`: show the buy list.
    BuyList,
    /// `?`: show the keyboard cheat sheet.
    Help,
    /// `]` / `[`: the next or previous section of a list (the deck filters).
    Section(bool),
    /// `ga`: add the highlighted card (to its deck, or the quick deck).
    QuickAdd,
    /// `gr`: remove the highlighted card (from its deck, the buy list or the
    /// quick deck).
    QuickRemove,
    /// `gm`: check the buy list on Manaleak.
    Manaleak,
    /// `gM`: check the buy list on Magic Madhouse.
    Madhouse,
    /// `gc`: the buy list's cheapest copies from either shop.
    Cheapest,
    /// `n` / `p`: the next (true) or previous card, in reading order; on a
    /// card page, that card's page.
    Step(bool),
    /// Enter: open the highlighted card's menu (or deck).
    Enter,
    Backspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    /// An operator (d, c or y) waiting for its motion.
    Op(char),
    /// f, F, t or T waiting for its character, maybe under an operator.
    Find {
        kind: char,
        op: Option<char>,
    },
    /// `g` waiting for its second key.
    G,
    /// `r` waiting for the replacement.
    Replace,
}

/// Where a motion lands. Inclusive motions (e, f, $...) include the target
/// character when an operator acts on them.
struct Motion {
    target: usize,
    inclusive: bool,
}

#[derive(Debug)]
pub struct Vim {
    pub mode: Mode,
    /// Character index of the cursor in normal and visual mode.
    pub cursor: usize,
    /// The other end of a visual selection.
    pub anchor: usize,
    pending: Pending,
    count: Option<usize>,
    last_find: Option<(char, char)>,
    register: String,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punct,
}

fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Start of the next word after `i`, or `chars.len()` if there's none.
fn next_word_start(chars: &[char], i: usize, big: bool) -> usize {
    let n = chars.len();
    if i >= n {
        return n;
    }
    let mut j = i;
    let start = class(chars[i], big);
    if start != Class::Blank {
        while j < n && class(chars[j], big) == start {
            j += 1;
        }
    }
    while j < n && class(chars[j], big) == Class::Blank {
        j += 1;
    }
    j
}

fn prev_word_start(chars: &[char], i: usize, big: bool) -> usize {
    if i == 0 || chars.is_empty() {
        return 0;
    }
    let mut j = i.min(chars.len()) - 1;
    while j > 0 && class(chars[j], big) == Class::Blank {
        j -= 1;
    }
    let c = class(chars[j], big);
    while j > 0 && class(chars[j - 1], big) == c {
        j -= 1;
    }
    j
}

fn word_end(chars: &[char], i: usize, big: bool) -> usize {
    let n = chars.len();
    if n == 0 {
        return 0;
    }
    let mut j = i + 1;
    while j < n && class(chars[j], big) == Class::Blank {
        j += 1;
    }
    if j >= n {
        return n - 1;
    }
    let c = class(chars[j], big);
    while j + 1 < n && class(chars[j + 1], big) == c {
        j += 1;
    }
    j
}

/// f/F/t/T: the index the cursor moves to, if `target` is found.
fn find(chars: &[char], i: usize, kind: char, target: char) -> Option<usize> {
    match kind {
        'f' | 't' => {
            let offset = if kind == 't' { 2 } else { 1 };
            let found = chars
                .iter()
                .enumerate()
                .skip(i + offset)
                .find(|(_, c)| **c == target)?
                .0;
            Some(if kind == 't' { found - 1 } else { found })
        }
        _ => {
            let end = if kind == 'T' { i.saturating_sub(1) } else { i };
            let found = chars[..end.min(chars.len())]
                .iter()
                .rposition(|c| *c == target)?;
            Some(if kind == 'T' { found + 1 } else { found })
        }
    }
}

impl Default for Vim {
    fn default() -> Self {
        Vim {
            mode: Mode::Normal,
            cursor: 0,
            anchor: 0,
            pending: Pending::None,
            count: None,
            last_find: None,
            register: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

impl Vim {
    /// Keys typed so far toward a command, for the status line.
    pub fn pending_keys(&self) -> String {
        let mut s = self.count.map(|n| n.to_string()).unwrap_or_default();
        match self.pending {
            Pending::None => {}
            Pending::Op(op) => s.push(op),
            Pending::Find { kind, op } => {
                s.extend(op);
                s.push(kind);
            }
            Pending::G => s.push('g'),
            Pending::Replace => s.push('r'),
        }
        s
    }

    /// The visual selection as a char range, if in visual mode.
    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        (self.mode == Mode::Visual)
            .then(|| self.cursor.min(self.anchor)..self.cursor.max(self.anchor) + 1)
    }

    /// Enter insert mode at `at`, saving the text for undo.
    pub fn insert_at(&mut self, text: &str, at: usize) -> Effect {
        self.snapshot(text);
        self.enter_insert(text, at)
    }

    /// Enter insert mode after an edit that already saved the text.
    fn enter_insert(&mut self, text: &str, at: usize) -> Effect {
        self.mode = Mode::Insert;
        self.cursor = at.min(text.chars().count());
        self.pending = Pending::None;
        self.count = None;
        Effect::Insert
    }

    /// Leave insert mode with the text box's cursor at `at`; like vim, the
    /// cursor steps back onto the last character typed.
    pub fn leave_insert(&mut self, text: &str, at: usize) {
        self.mode = Mode::Normal;
        self.cursor = at.saturating_sub(1);
        self.clamp(text);
    }

    fn snapshot(&mut self, text: &str) {
        if self.undo.last().is_none_or(|(t, _)| t != text) {
            self.undo.push((text.to_owned(), self.cursor));
        }
        self.redo.clear();
    }

    fn clamp(&mut self, text: &str) {
        let n = text.chars().count();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    pub fn reset_pending(&mut self) {
        self.pending = Pending::None;
        self.count = None;
    }

    /// Handle a key in normal or visual mode, editing `text` as needed.
    pub fn key(&mut self, text: &mut String, key: Key) -> Effect {
        let effect = self.dispatch(text, key);
        if self.mode != Mode::Insert {
            self.clamp(text);
        }
        effect
    }

    fn dispatch(&mut self, text: &mut String, key: Key) -> Effect {
        let c = match key {
            Key::Esc => {
                self.reset_pending();
                self.mode = Mode::Normal;
                return Effect::None;
            }
            Key::Enter => {
                self.reset_pending();
                return Effect::Enter;
            }
            Key::Backspace => {
                self.reset_pending();
                return Effect::Backspace;
            }
            Key::Ctrl(c) => {
                let count = self.count.take().unwrap_or(1);
                self.pending = Pending::None;
                return match c {
                    'h' => Effect::Card(CardMove::Left(count)),
                    'l' => Effect::Card(CardMove::Right(count)),
                    'j' => Effect::Card(CardMove::Down(count)),
                    'k' => Effect::Card(CardMove::Up(count)),
                    'r' => {
                        self.redo_step(text);
                        Effect::None
                    }
                    // Like Vim's increment and decrement: one copy more or fewer.
                    'a' => Effect::QuickAdd,
                    'x' => Effect::QuickRemove,
                    _ => Effect::None,
                };
            }
            Key::Char(c) => c,
        };
        let chars: Vec<char> = text.chars().collect();

        match self.pending {
            Pending::Find { kind, op } => {
                self.pending = Pending::None;
                self.last_find = Some((kind, c));
                let count = self.count.take().unwrap_or(1);
                if let Some(m) = self.repeat_find(&chars, kind, c, count) {
                    self.apply(text, op, m);
                }
                return self.after_op(op);
            }
            Pending::Replace => {
                self.pending = Pending::None;
                self.count = None;
                if self.cursor < chars.len() {
                    self.snapshot(text);
                    let mut chars = chars;
                    chars[self.cursor] = c;
                    *text = chars.into_iter().collect();
                }
                return Effect::None;
            }
            Pending::G => {
                self.pending = Pending::None;
                self.count = None;
                return match c {
                    'g' => Effect::Card(CardMove::First),
                    'd' => Effect::Decks,
                    'b' => Effect::BuyList,
                    's' => Effect::Settings,
                    'a' => Effect::QuickAdd,
                    'r' => Effect::QuickRemove,
                    'm' => Effect::Manaleak,
                    'M' => Effect::Madhouse,
                    'c' => Effect::Cheapest,
                    _ => Effect::None,
                };
            }
            _ => {}
        }

        // Counts: 0 is a motion unless it continues a number.
        if c.is_ascii_digit() && (c != '0' || self.count.is_some()) {
            let digit = c.to_digit(10).unwrap() as usize;
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10) + digit);
            return Effect::None;
        }

        let op = match self.pending {
            Pending::Op(op) => Some(op),
            _ => None,
        };
        let visual = self.mode == Mode::Visual;

        if let Some(motion) = self.motion(&chars, c, op) {
            match motion {
                Some(m) => self.apply(text, op, m),
                None => return Effect::None, // waiting for f's character
            }
            return self.after_op(op);
        }
        let count = self.count.take().unwrap_or(1);

        if let Some(op) = op {
            self.pending = Pending::None;
            if c == op {
                // dd, cc, yy: the whole line.
                let all = text.clone();
                self.register = all;
                if op != 'y' {
                    self.snapshot(text);
                    text.clear();
                    self.cursor = 0;
                }
                return self.after_op(Some(op));
            }
            return Effect::None;
        }

        if visual {
            return self.visual_key(text, c);
        }

        match c {
            'G' => Effect::Card(CardMove::Last),
            'g' => {
                self.pending = Pending::G;
                Effect::None
            }
            'i' => self.insert_at(text, self.cursor),
            'a' => self.insert_at(text, (self.cursor + 1).min(chars.len())),
            'I' => {
                let first = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(0);
                self.insert_at(text, first)
            }
            'A' => self.insert_at(text, chars.len()),
            'v' => {
                self.mode = Mode::Visual;
                self.anchor = self.cursor;
                Effect::None
            }
            'd' | 'c' | 'y' => {
                self.count = Some(count).filter(|n| *n > 1);
                self.pending = Pending::Op(c);
                Effect::None
            }
            'x' => {
                let end = (self.cursor + count).min(chars.len());
                self.delete(text, self.cursor, end);
                Effect::None
            }
            'X' => {
                let start = self.cursor.saturating_sub(count);
                self.delete(text, start, self.cursor);
                self.cursor = start;
                Effect::None
            }
            'D' => {
                self.delete(text, self.cursor, chars.len());
                Effect::None
            }
            'C' => {
                self.delete(text, self.cursor, chars.len());
                self.enter_insert(text, self.cursor)
            }
            'r' => {
                self.pending = Pending::Replace;
                Effect::None
            }
            'n' => Effect::Step(true),
            'p' => Effect::Step(false),
            'P' => {
                if self.register.is_empty() {
                    return Effect::None;
                }
                self.snapshot(text);
                let at = self.cursor;
                let pasted = self.register.repeat(count);
                let mut out: String = chars[..at].iter().collect();
                out.push_str(&pasted);
                out.extend(&chars[at..]);
                *text = out;
                self.cursor = at + pasted.chars().count() - 1;
                Effect::None
            }
            'u' => {
                if let Some((prev, cursor)) = self.undo.pop() {
                    self.redo.push((std::mem::replace(text, prev), self.cursor));
                    self.cursor = cursor;
                }
                Effect::None
            }
            // Redo is Ctrl-r; `U` is a plain-key alternative.
            'U' => {
                self.redo_step(text);
                Effect::None
            }
            // Substitute: replace the character(s) under the cursor.
            's' => {
                let end = (self.cursor + count).min(chars.len());
                if end > self.cursor {
                    self.delete(text, self.cursor, end); // saves for undo
                    self.enter_insert(text, self.cursor)
                } else {
                    self.insert_at(text, self.cursor)
                }
            }
            // The text is one line, so j and k are free for lists (the deck list).
            'j' => Effect::Line(CardMove::Down(count)),
            'k' => Effect::Line(CardMove::Up(count)),
            'q' => Effect::Hints,
            '?' => Effect::Help,
            ']' => Effect::Section(true),
            '[' => Effect::Section(false),
            ':' => Effect::Command,
            _ => Effect::None,
        }
    }

    fn redo_step(&mut self, text: &mut String) {
        if let Some((next, cursor)) = self.redo.pop() {
            self.undo.push((std::mem::replace(text, next), self.cursor));
            self.cursor = cursor;
        }
    }

    fn visual_key(&mut self, text: &mut String, c: char) -> Effect {
        let range = self.selection().unwrap();
        match c {
            'v' => self.mode = Mode::Normal,
            'o' => std::mem::swap(&mut self.cursor, &mut self.anchor),
            'd' | 'x' => {
                self.delete(text, range.start, range.end);
                self.cursor = range.start;
                self.mode = Mode::Normal;
            }
            'y' => {
                self.register = text.chars().skip(range.start).take(range.len()).collect();
                self.cursor = range.start;
                self.mode = Mode::Normal;
            }
            'c' => {
                self.delete(text, range.start, range.end);
                return self.enter_insert(text, range.start);
            }
            _ => {}
        }
        Effect::None
    }

    /// The motion for key `c`: Some(Some(m)) to move, Some(None) when it
    /// needs another key, None if `c` isn't a motion.
    fn motion(&mut self, chars: &[char], c: char, op: Option<char>) -> Option<Option<Motion>> {
        let count = self.count.unwrap_or(1);
        let n = chars.len();
        let mut at = self.cursor;
        let m = |target, inclusive| Some(Some(Motion { target, inclusive }));
        match c {
            'w' | 'W' => {
                let big = c == 'W';
                // cw changes to the end of the word, like vim.
                // On a word's last character, it changes just that character.
                if op == Some('c') && at < n && !chars[at].is_whitespace() {
                    for i in 0..count {
                        let at_end =
                            at + 1 >= n || class(chars[at + 1], big) != class(chars[at], big);
                        if i > 0 || !at_end {
                            at = word_end(chars, at, big);
                        }
                    }
                    return m(at, true);
                }
                for _ in 0..count {
                    at = next_word_start(chars, at, big);
                }
                m(
                    if op.is_some() {
                        at
                    } else {
                        at.min(n.saturating_sub(1))
                    },
                    false,
                )
            }
            'b' | 'B' => {
                for _ in 0..count {
                    at = prev_word_start(chars, at, c == 'B');
                }
                m(at, false)
            }
            'e' | 'E' => {
                for _ in 0..count {
                    at = word_end(chars, at, c == 'E');
                }
                m(at, true)
            }
            '0' => m(0, false),
            '^' => m(
                chars.iter().position(|c| !c.is_whitespace()).unwrap_or(0),
                false,
            ),
            '$' => m(n.saturating_sub(1), true),
            'h' => m(at.saturating_sub(count), false),
            'l' => {
                let limit = if op.is_some() { n } else { n.saturating_sub(1) };
                m((at + count).min(limit), false)
            }
            'f' | 'F' | 't' | 'T' => {
                self.pending = Pending::Find { kind: c, op };
                Some(None)
            }
            ';' | ',' => {
                let (kind, target) = self.last_find?;
                let kind = if c == ',' {
                    match kind {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    kind
                };
                match self.repeat_find(chars, kind, target, count) {
                    Some(motion) => Some(Some(motion)),
                    None => Some(Some(Motion {
                        target: self.cursor,
                        inclusive: false,
                    })),
                }
            }
            _ => None,
        }
    }

    fn repeat_find(
        &self,
        chars: &[char],
        kind: char,
        target: char,
        count: usize,
    ) -> Option<Motion> {
        let mut at = self.cursor;
        for _ in 0..count {
            at = find(chars, at, kind, target)?;
        }
        Some(Motion {
            target: at,
            inclusive: matches!(kind, 'f' | 't'),
        })
    }

    /// Move to a motion's target, or apply an operator over it.
    fn apply(&mut self, text: &mut String, op: Option<char>, m: Motion) {
        self.count = None;
        let Some(op) = op else {
            self.cursor = m.target;
            return;
        };
        self.pending = Pending::None;
        let (start, end) = if m.target < self.cursor {
            (m.target, self.cursor)
        } else {
            (self.cursor, m.target + usize::from(m.inclusive))
        };
        let end = end.min(text.chars().count());
        self.register = text.chars().skip(start).take(end - start).collect();
        if op == 'y' {
            self.cursor = start;
        } else {
            self.delete(text, start, end);
            self.cursor = start;
        }
    }

    fn after_op(&mut self, op: Option<char>) -> Effect {
        self.pending = Pending::None;
        self.count = None;
        if op == Some('c') {
            let at = self.cursor;
            // The text was already saved before the change.
            self.mode = Mode::Insert;
            self.cursor = at;
            return Effect::Insert;
        }
        Effect::None
    }

    fn delete(&mut self, text: &mut String, start: usize, end: usize) {
        if start >= end {
            return;
        }
        self.snapshot(text);
        let chars: Vec<char> = text.chars().collect();
        self.register = chars[start..end].iter().collect();
        *text = chars[..start].iter().chain(&chars[end..]).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run keys (as typed) from normal mode with the cursor at `cursor`.
    fn run(text: &str, cursor: usize, keys: &str) -> (String, Vim) {
        let mut text = text.to_owned();
        let mut vim = Vim {
            cursor,
            ..Vim::default()
        };
        for c in keys.chars() {
            let key = match c {
                '\u{1b}' => Key::Esc,
                c => Key::Char(c),
            };
            vim.key(&mut text, key);
        }
        (text, vim)
    }

    #[test]
    fn word_motions() {
        let text = "t:dragon id<=ur cmc>3";
        assert_eq!(run(text, 0, "w").1.cursor, 1); // onto ':'
        assert_eq!(run(text, 0, "ww").1.cursor, 2); // "dragon"
        assert_eq!(run(text, 0, "W").1.cursor, 9); // "id<=ur"
        assert_eq!(run(text, 9, "b").1.cursor, 2);
        assert_eq!(run(text, 9, "B").1.cursor, 0);
        assert_eq!(run(text, 2, "e").1.cursor, 7);
        assert_eq!(run(text, 0, "E").1.cursor, 7);
        assert_eq!(run(text, 0, "$").1.cursor, text.len() - 1);
        assert_eq!(run(text, 5, "0").1.cursor, 0);
        assert_eq!(run(text, 0, "3w").1.cursor, 9);
    }

    #[test]
    fn find_motions() {
        let text = "t:dragon id<=ur";
        assert_eq!(run(text, 0, "fr").1.cursor, 3);
        assert_eq!(run(text, 0, "fr;").1.cursor, 14);
        assert_eq!(run(text, 0, "tr").1.cursor, 2);
        assert_eq!(run(text, 14, "Fd").1.cursor, 10);
        assert_eq!(run(text, 14, "Td").1.cursor, 11);
        assert_eq!(run(text, 0, "fr;,").1.cursor, 3);
    }

    #[test]
    fn operators() {
        assert_eq!(run("t:dragon id:r", 2, "dw").0, "t:id:r");
        assert_eq!(run("t:dragon id:r", 2, "de").0, "t: id:r");
        assert_eq!(run("t:dragon id:r", 9, "db").0, "t:id:r");
        assert_eq!(run("t:dragon id:r", 2, "d$").0, "t:");
        assert_eq!(run("t:dragon id:r", 0, "dfn").0, " id:r");
        assert_eq!(run("t:dragon id:r", 0, "dtn").0, "n id:r");
        assert_eq!(run("t:dragon id:r", 4, "dd").0, "");
        assert_eq!(run("abc", 0, "x").0, "bc");
        assert_eq!(run("abc", 2, "X").0, "ac");
        assert_eq!(run("abc def", 1, "D").0, "a");
        assert_eq!(run("abc", 1, "rz").0, "azc");
    }

    #[test]
    fn n_and_p_step_through_cards() {
        let mut vim = Vim::default();
        let mut text = String::from("sol ring");
        assert_eq!(vim.key(&mut text, Key::Char('n')), Effect::Step(true));
        assert_eq!(vim.key(&mut text, Key::Char('p')), Effect::Step(false));
        assert_eq!(text, "sol ring");
    }

    #[test]
    fn quick_add_and_remove() {
        let mut text = String::from("abc");
        let mut vim = Vim::default();
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(vim.key(&mut text, Key::Char('a')), Effect::QuickAdd);
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(vim.key(&mut text, Key::Char('r')), Effect::QuickRemove);
        assert_eq!(vim.key(&mut text, Key::Ctrl('a')), Effect::QuickAdd);
        assert_eq!(vim.key(&mut text, Key::Ctrl('x')), Effect::QuickRemove);
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(vim.key(&mut text, Key::Char('m')), Effect::Manaleak);
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(vim.key(&mut text, Key::Char('M')), Effect::Madhouse);
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(vim.key(&mut text, Key::Char('c')), Effect::Cheapest);
        assert_eq!((text.as_str(), vim.mode), ("abc", Mode::Normal));
    }

    #[test]
    fn brackets_step_sections() {
        let mut text = String::from("abc");
        let mut vim = Vim::default();
        assert_eq!(vim.key(&mut text, Key::Char(']')), Effect::Section(true));
        assert_eq!(vim.key(&mut text, Key::Char('[')), Effect::Section(false));
        // Still a character to find after f.
        vim.key(&mut text, Key::Char('f'));
        assert_eq!(vim.key(&mut text, Key::Char(']')), Effect::None);
    }

    #[test]
    fn jk_are_lines() {
        let mut text = String::from("abc");
        let mut vim = Vim::default();
        assert_eq!(
            vim.key(&mut text, Key::Char('j')),
            Effect::Line(CardMove::Down(1))
        );
        vim.key(&mut text, Key::Char('3'));
        assert_eq!(
            vim.key(&mut text, Key::Char('k')),
            Effect::Line(CardMove::Up(3))
        );
        assert_eq!(text, "abc");
    }

    #[test]
    fn s_substitutes() {
        let (text, vim) = run("abc", 1, "s");
        assert_eq!(
            (text.as_str(), vim.mode, vim.cursor),
            ("ac", Mode::Insert, 1)
        );
        assert_eq!(run("abcdef", 1, "3s").0, "aef");
    }

    #[test]
    fn change_enters_insert() {
        let (text, vim) = run("t:dragon id:r", 2, "cw");
        assert_eq!(text, "t: id:r");
        assert_eq!(vim.mode, Mode::Insert);
        assert_eq!(vim.cursor, 2);
        let (text, vim) = run("t:dragon", 4, "cc");
        assert_eq!((text.as_str(), vim.mode), ("", Mode::Insert));
    }

    #[test]
    fn yank_paste_undo() {
        assert_eq!(run("ab cd", 0, "ywP").0, "ab ab cd");
        assert_eq!(run("ab cd", 0, "xP").0, "ab cd");
        // p is "previous card" now, not paste.
        assert_eq!(run("ab cd", 0, "xp").0, "b cd");
        assert_eq!(run("ab cd", 0, "dwu").0, "ab cd");
        assert_eq!(run("ab cd", 0, "dwuU").0, "cd");
    }

    #[test]
    fn visual_mode() {
        let (text, vim) = run("t:dragon id:r", 2, "ved");
        assert_eq!(text, "t: id:r");
        assert_eq!(vim.mode, Mode::Normal);
        assert_eq!(run("abcdef", 1, "vllhd").0, "adef");
        assert_eq!(run("abcdef", 3, "vhhd").0, "aef");
        let (text, vim) = run("abcdef", 0, "vlc");
        assert_eq!((text.as_str(), vim.mode), ("cdef", Mode::Insert));
    }

    #[test]
    fn hl_move_in_the_text() {
        assert_eq!(run("abcdef", 0, "ll").1.cursor, 2);
        assert_eq!(run("abcdef", 4, "h").1.cursor, 3);
        assert_eq!(run("abcdef", 0, "9l").1.cursor, 5);
        assert_eq!(run("abcdef", 2, "j").1.cursor, 2); // one line: nothing to do
    }

    #[test]
    fn card_keys() {
        let mut text = String::from("x");
        let mut vim = Vim::default();
        assert_eq!(
            vim.key(&mut text, Key::Ctrl('j')),
            Effect::Card(CardMove::Down(1))
        );
        vim.key(&mut text, Key::Char('3'));
        assert_eq!(
            vim.key(&mut text, Key::Ctrl('l')),
            Effect::Card(CardMove::Right(3))
        );
        assert_eq!(
            vim.key(&mut text, Key::Ctrl('k')),
            Effect::Card(CardMove::Up(1))
        );
        assert_eq!(
            vim.key(&mut text, Key::Ctrl('h')),
            Effect::Card(CardMove::Left(1))
        );
        vim.key(&mut text, Key::Char('g'));
        assert_eq!(
            vim.key(&mut text, Key::Char('g')),
            Effect::Card(CardMove::First)
        );
        assert_eq!(vim.key(&mut text, Key::Enter), Effect::Enter);
        assert_eq!(vim.key(&mut text, Key::Char('q')), Effect::Hints);
        assert_eq!(vim.key(&mut text, Key::Char('?')), Effect::Help);
        assert_eq!(text, "x");
    }
}
