//! Formatting for the plain commands' output: text wrapped between words to the terminal,
//! a row's later lines indented under its text, and colour where the terminal takes it. To a
//! pipe each line stays whole and plain, for grep.

use std::io::IsTerminal;

use crate::colours::cut_at_width;

/// The widest a line of text is set, however wide the terminal: longer lines are hard to read.
const MAX_LINE_WIDTH: usize = 100;

/// The fewest columns text is wrapped into, so a narrow terminal still gets words, not letters.
const MIN_WRAP_WIDTH: usize = 20;

/// The escape that ends colour.
const RESET_COLOUR: &str = "\x1b[0m";

/// Where plain output goes: how wide a line may be, and whether it takes colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Out {
    /// The terminal's columns; `None` to a pipe or a file, where lines stay whole.
    columns: Option<usize>,
    colour: bool,
}

impl Out {
    /// For what goes to stdout.
    pub(crate) fn stdout() -> Self {
        Self::to(std::io::stdout().is_terminal())
    }

    /// For what goes to stderr.
    pub(crate) fn stderr() -> Self {
        Self::to(std::io::stderr().is_terminal())
    }

    fn to(terminal: bool) -> Self {
        if !terminal {
            return Self::piped();
        }
        // A terminal that does not say its size: COLUMNS, else the usual 80.
        let columns = utter_common::console::columns()
            .filter(|&columns| columns > 0)
            .or_else(|| std::env::var("COLUMNS").ok()?.trim().parse().ok())
            .unwrap_or(80);
        // NO_COLOR (no-color.org) set to anything but empty, or a terminal that says it is dumb.
        let colour = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
            && std::env::var_os("TERM").is_none_or(|term| term != "dumb");
        Self {
            columns: Some(columns),
            colour,
        }
    }

    /// Lines kept whole and plain.
    pub(crate) fn piped() -> Self {
        Self {
            columns: None,
            colour: false,
        }
    }

    /// A terminal `columns` wide, in colour or not.
    #[cfg(test)]
    pub(crate) fn terminal(columns: usize, colour: bool) -> Self {
        Self {
            columns: Some(columns),
            colour,
        }
    }

    /// The columns a line of text may take; `None` to a pipe.
    pub(crate) fn width(&self) -> Option<usize> {
        self.columns.map(|columns| columns.min(MAX_LINE_WIDTH))
    }

    /// The columns left for text after `used` on a line: all the terminal has, or `otherwise`
    /// to a pipe. For a row cut to one line, not wrapped.
    pub(crate) fn room(&self, used: usize, otherwise: usize) -> usize {
        self.columns.map_or(otherwise, |columns| {
            columns.saturating_sub(used).max(MIN_WRAP_WIDTH)
        })
    }

    /// `text` in rows: the first fits after `first` columns, the others after `rest`. Broken
    /// between words, a command in backticks kept on one row where it fits, and at each line
    /// break in the text. To a pipe, only at the line breaks.
    pub(crate) fn rows(&self, text: &str, first: usize, rest: usize) -> Vec<String> {
        let Some(columns) = self.columns else {
            return text.lines().map(str::to_owned).collect::<Vec<_>>().or_one();
        };
        let width = columns.min(MAX_LINE_WIDTH);
        let room = |indent: usize| width.saturating_sub(indent).max(MIN_WRAP_WIDTH);
        let mut rows = Vec::new();
        for line in text.lines() {
            let indent = if rows.is_empty() { first } else { rest };
            rows.extend(wrap(line, room(indent), room(rest)));
        }
        rows.or_one()
    }

    /// `head`, then `text`, its later rows under the text's start: a row of a listing. `head`
    /// takes `indent` columns.
    pub(crate) fn row_at(&self, head: &str, indent: usize, text: &str) -> String {
        let rows = self.rows(text, indent, indent);
        let mut said = String::from(head);
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                said.push('\n');
                said.push_str(&" ".repeat(indent));
            }
            said.push_str(row);
        }
        said
    }

    /// [`Out::row_at`] for a `head` of plain text.
    pub(crate) fn row(&self, head: &str, text: &str) -> String {
        self.row_at(head, columns(head), text)
    }

    /// A paragraph of what Utter says, wrapped, its commands in colour.
    pub(crate) fn say(&self, text: &str) -> String {
        self.commands(&self.rows(text, 0, 0)).join("\n")
    }

    /// `text` in `colour`, on a terminal that takes colour.
    pub(crate) fn paint(&self, text: &str, colour: u8) -> String {
        match self.colour_code(colour) {
            Some(ink) => format!("{ink}{text}{RESET_COLOUR}"),
            None => text.to_owned(),
        }
    }

    /// What starts text in `colour`, on a terminal that takes colour: a 256-colour index only.
    fn colour_code(&self, colour: u8) -> Option<String> {
        self.colour.then(|| format!("\x1b[38;5;{colour}m"))
    }

    /// The commands in backticks in `rows` in colour, without their backticks, on a terminal
    /// that takes colour; a command may run on from one row to the next. Left as they are when
    /// a backtick has no pair.
    pub(crate) fn commands(&self, rows: &[String]) -> Vec<String> {
        let ticks: usize = rows.iter().map(|row| row.matches('`').count()).sum();
        let Some(start) = self
            .colour_code(crate::colours::COMMAND)
            .filter(|_| ticks.is_multiple_of(2))
        else {
            return rows.to_vec();
        };
        let mut inside = false;
        rows.iter()
            .map(|row| {
                let mut painted = String::new();
                if inside {
                    painted.push_str(&start);
                }
                for c in row.chars() {
                    if c == '`' {
                        inside = !inside;
                        painted.push_str(if inside { &start } else { RESET_COLOUR });
                    } else {
                        painted.push(c);
                    }
                }
                if inside {
                    painted.push_str(RESET_COLOUR);
                }
                painted
            })
            .collect()
    }
}

/// The columns `text` takes: a wide character two.
pub(crate) fn columns(text: &str) -> usize {
    crate::colours::width(text)
}

/// Rows of at least one, an empty one for no text.
trait OrOne {
    fn or_one(self) -> Self;
}

impl OrOne for Vec<String> {
    fn or_one(mut self) -> Self {
        if self.is_empty() {
            self.push(String::new());
        }
        self
    }
}

/// The words of `text`, a command in backticks as one, when every backtick has its pair.
fn words(text: &str) -> Vec<String> {
    let paired = text.matches('`').count().is_multiple_of(2);
    let mut words: Vec<String> = Vec::new();
    let mut open = false;
    for word in text.split_whitespace() {
        match words.last_mut() {
            Some(last) if open => {
                last.push(' ');
                last.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
        if paired && !word.matches('`').count().is_multiple_of(2) {
            open = !open;
        }
    }
    words
}

/// The start of `word` that fits in `width` columns, ended after its last `/` where it has
/// one, else its last `-`, `_` or `.`, so a path or an id breaks between its parts; and the
/// rest.
fn cut(word: &str, width: usize) -> (&str, &str) {
    let (fits, _) = cut_at_width(word, width);
    let after = |found: Option<usize>| found.filter(|&at| at > 0);
    match after(fits.rfind('/')).or_else(|| after(fits.rfind(['-', '_', '.']))) {
        Some(at) => word.split_at(at + 1),
        None => word.split_at(fits.len()),
    }
}

/// One line of text in rows, the first at most `first` columns, the others `rest`; as it is,
/// spaces and all, when it fits.
fn wrap(text: &str, first: usize, rest: usize) -> Vec<String> {
    if columns(text) <= first {
        return vec![text.to_owned()];
    }
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0;
    let room = |rows: &[String]| if rows.is_empty() { first } else { rest };
    let place = |word: &str, rows: &mut Vec<String>, row: &mut String, used: &mut usize| {
        let mut word = word.to_owned();
        let mut width = columns(&word);
        if *used > 0 && *used + 1 + width > room(rows) {
            rows.push(std::mem::take(row));
            *used = 0;
        }
        // A word wider than a row is cut, by columns.
        while width > room(rows) {
            let (cut, left) = cut(&word, room(rows));
            rows.push(cut.to_owned());
            word = left.to_owned();
            width = columns(&word);
        }
        if *used > 0 {
            row.push(' ');
            *used += 1;
        }
        row.push_str(&word);
        *used += width;
    };
    for word in words(text) {
        // A command too long for a row of its own breaks between its words after all.
        if columns(&word) > rest && word.contains(' ') {
            for part in word.split(' ') {
                place(part, &mut rows, &mut row, &mut used);
            }
        } else {
            place(&word, &mut rows, &mut row, &mut used);
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_breaks_between_words_and_keeps_a_command_whole() {
        let out = Out::terminal(40, false);
        assert_eq!(
            out.rows(
                "a meeting's summary is local (`utter config set meeting_summary cloud`)",
                0,
                2
            ),
            [
                "a meeting's summary is local (`utter",
                "config set meeting_summary cloud`)"
            ],
            "too long for a row of its own, the command breaks between its words"
        );
        assert_eq!(
            Out::terminal(30, false).rows(
                "then run `utter models pull silero-vad` to get it",
                0,
                0
            ),
            ["then run", "`utter models pull silero-vad`", "to get it"]
        );
        assert_eq!(out.rows("", 0, 0), [""]);
        assert_eq!(
            out.rows("Context       p50 5 ms", 0, 0),
            ["Context       p50 5 ms"],
            "a line that fits keeps its spaces"
        );
    }

    #[test]
    fn a_row_keeps_its_later_lines_under_its_text() {
        let out = Out::terminal(30, false);
        assert_eq!(
            out.row("  model  ", "one two three four five six seven"),
            "  model  one two three four\n         five six seven"
        );
        // Lines in the text stay lines.
        assert_eq!(
            out.row("heard  ", "- milk\n- eggs"),
            "heard  - milk\n       - eggs"
        );
    }

    #[test]
    fn to_a_pipe_lines_stay_whole_and_plain() {
        let out = Out::piped();
        let long = "word ".repeat(40);
        assert_eq!(out.rows(&long, 0, 0), std::slice::from_ref(&long));
        assert_eq!(out.say("run `utter start`"), "run `utter start`");
        assert_eq!(out.room(44, 60), 60);
    }

    #[test]
    fn commands_are_painted_without_their_backticks_across_rows() {
        let out = Out::terminal(80, true);
        let rows = vec!["run `utter".to_owned(), "start` now".to_owned()];
        assert_eq!(
            out.commands(&rows),
            [
                "run \x1b[38;5;117mutter\x1b[0m",
                "\x1b[38;5;117mstart\x1b[0m now"
            ]
        );
        let unpaired = vec!["it's a ` alone".to_owned()];
        assert_eq!(out.commands(&unpaired), unpaired);
        assert_eq!(Out::terminal(80, false).commands(&rows), rows);
    }

    #[test]
    fn a_narrow_terminal_still_gets_words() {
        let out = Out::terminal(10, false);
        assert!(
            out.rows("one two three", 8, 8)
                .iter()
                .all(|row| columns(row) <= MIN_WRAP_WIDTH)
        );
        assert_eq!(out.room(44, 60), MIN_WRAP_WIDTH);
    }

    #[test]
    fn a_long_word_is_cut_by_columns() {
        assert_eq!(
            wrap("週次定例ミーティング", 6, 6),
            ["週次定", "例ミー", "ティン", "グ"]
        );
        assert_eq!(
            wrap("/a/very/long/path/to/a/file", 10, 10),
            ["/a/very/", "long/path/", "to/a/file"],
            "a path breaks after a slash"
        );
        assert_eq!(
            wrap("/Logs/com.example.app/utter.log", 22, 22),
            ["/Logs/com.example.app/", "utter.log"],
            "after a slash rather than a dot"
        );
        assert_eq!(
            wrap("com.example.application", 16, 16),
            ["com.example.", "application"]
        );
    }
}
