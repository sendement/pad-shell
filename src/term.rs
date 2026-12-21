//! A small terminal, for what a program draws in one: its lines as they end
//! up on the screen (progress bars go back over themselves), and each piece
//! as it was written, for those who read the progress out of it.

const MOST: usize = 4000;

pub struct Term {
    pub cols: usize,
    pub rows: usize,
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    /// Written since the last move of the cursor.
    seg: String,
    out: Vec<String>,
    /// To be sent back: where the cursor is, if asked.
    pub reply: Vec<u8>,
    state: State,
    /// A character's bytes till it is whole.
    part: Vec<u8>,
}

enum State {
    Text,
    Esc,
    Csi(String),
    /// A title and such, to its end; an escape seen in it.
    Osc(bool),
    /// One more of it (a character set).
    One,
}

/// Begins a line that is for us, not for the screen.
pub const MARK: char = '\u{1e}';

impl Term {
    pub fn new(cols: usize, rows: usize) -> Term {
        Term { cols, rows, lines: vec![Vec::new()], row: 0, col: 0, seg: String::new(), out: Vec::new(), reply: Vec::new(), state: State::Text, part: Vec::new() }
    }

    /// The pieces that ended with this.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.part.extend_from_slice(bytes);
        let all = std::mem::take(&mut self.part);
        let mut rest = &all[..];
        loop {
            match std::str::from_utf8(rest) {
                Ok(t) => {
                    t.chars().for_each(|c| self.put(c));
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    std::str::from_utf8(good).unwrap_or_default().chars().for_each(|c| self.put(c));
                    match e.error_len() {
                        Some(n) => {
                            self.put('\u{fffd}');
                            rest = &bad[n..];
                        }
                        None => {
                            self.part = bad.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        std::mem::take(&mut self.out)
    }

    /// Written, and the cursor still at its end: a question, perhaps.
    pub fn pending(&self) -> &str {
        self.seg.trim()
    }

    /// The question was dealt with.
    pub fn answered(&mut self) {
        self.seg.clear();
    }

    pub fn text(&self) -> Vec<String> {
        let mut all: Vec<String> = self.lines.iter().map(|l| l.iter().collect::<String>().trim_end().to_owned()).collect();
        while all.last().is_some_and(|l| l.is_empty()) {
            all.pop();
        }
        all
    }

    fn flush(&mut self) {
        let s = std::mem::take(&mut self.seg);
        if !s.trim().is_empty() {
            self.out.push(s);
        }
    }

    fn to_row(&mut self, row: usize) {
        self.row = row;
        while self.lines.len() <= self.row {
            self.lines.push(Vec::new());
        }
        if self.lines.len() > MOST {
            let n = self.lines.len() - MOST;
            self.lines.drain(..n);
            self.row = self.row.saturating_sub(n);
        }
    }

    /// The first line that is on the screen.
    fn top(&self) -> usize {
        self.lines.len().saturating_sub(self.rows)
    }

    fn put(&mut self, c: char) {
        match &mut self.state {
            State::Text => {}
            State::Esc => {
                self.state = match c {
                    '[' => State::Csi(String::new()),
                    ']' | 'P' | '_' | '^' => State::Osc(false),
                    '(' | ')' => State::One,
                    _ => State::Text,
                };
                return;
            }
            State::One => {
                self.state = State::Text;
                return;
            }
            State::Osc(esc) => {
                if c == '\u{7}' || (*esc && c == '\\') {
                    self.state = State::Text;
                } else {
                    *esc = c == '\u{1b}';
                }
                return;
            }
            State::Csi(s) => {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    let s = std::mem::take(s);
                    self.state = State::Text;
                    self.csi(&s, c);
                } else if s.len() < 40 {
                    s.push(c);
                }
                return;
            }
        }
        match c {
            '\u{1b}' => self.state = State::Esc,
            '\n' => {
                self.flush();
                self.to_row(self.row + 1);
                self.col = 0;
            }
            '\r' => {
                self.flush();
                self.col = 0;
            }
            '\u{8}' => self.col = self.col.saturating_sub(1),
            '\t' => {
                let n = 8 - self.col % 8;
                (0..n).for_each(|_| self.put(' '));
            }
            MARK => {
                self.flush();
                self.seg.push(c);
            }
            c if c.is_control() => {}
            c => {
                self.seg.push(c);
                if self.seg.starts_with(MARK) {
                    return;
                }
                if self.col >= self.cols {
                    self.to_row(self.row + 1);
                    self.col = 0;
                }
                let l = &mut self.lines[self.row];
                if l.len() <= self.col {
                    l.resize(self.col + 1, ' ');
                }
                l[self.col] = c;
                self.col += 1;
            }
        }
    }

    fn csi(&mut self, args: &str, c: char) {
        let n = |i: usize, or: usize| args.split(';').nth(i).and_then(|a| a.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(or);
        match c {
            'A' | 'F' => {
                self.flush();
                self.row = self.row.saturating_sub(n(0, 1)).max(self.top());
                if c == 'F' {
                    self.col = 0;
                }
            }
            'B' | 'E' => {
                self.flush();
                self.to_row(self.row + n(0, 1).min(self.rows));
                if c == 'E' {
                    self.col = 0;
                }
            }
            'C' => self.col = (self.col + n(0, 1)).min(self.cols),
            'D' => self.col = self.col.saturating_sub(n(0, 1)),
            'G' => self.col = (n(0, 1) - 1).min(self.cols),
            'H' | 'f' => {
                self.flush();
                self.to_row(self.top() + (n(0, 1) - 1).min(self.rows - 1));
                self.col = (n(1, 1) - 1).min(self.cols);
            }
            'K' => {
                let l = &mut self.lines[self.row];
                match args {
                    "" | "0" => l.truncate(self.col),
                    "1" => l.iter_mut().take(self.col + 1).for_each(|c| *c = ' '),
                    _ => l.clear(),
                }
            }
            'J' if matches!(args, "" | "0") => {
                let (row, col) = (self.row, self.col);
                self.lines[row].truncate(col);
                self.lines.truncate(row + 1);
            }
            'n' if args == "6" => {
                let at = format!("\u{1b}[{};{}R", self.row - self.top().min(self.row) + 1, self.col + 1);
                self.reply.extend_from_slice(at.as_bytes());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_as_they_end_up() {
        let mut t = Term::new(20, 10);
        let got = t.feed("\u{1b}[1;34m::\u{1b}[0m go\na 1%\ra 2%\r\nb\n\u{1b}[2Fa 100%\u{1b}[K\u{1b}[2Eend? ".as_bytes());
        assert_eq!(got, [":: go", "a 1%", "a 2%", "b", "a 100%"]);
        assert_eq!(t.text(), [":: go", "a 100%", "b", "end?"]);
        assert_eq!(t.pending(), "end?");
        // A character cut in two, a mark, a title, the cursor asked for.
        let mut t = Term::new(5, 10);
        let b = "я".as_bytes();
        assert!(t.feed(&b[..1]).is_empty());
        t.feed(&b[1..]);
        t.feed(b"\x1b]0;title\x07\x1b[6n");
        assert_eq!((t.text(), t.reply.as_slice()), (vec!["я".to_owned()], &b"\x1b[1;2R"[..]));
        assert_eq!(t.feed(b"\n\x1estep aur\n"), ["я", "\u{1e}step aur"]);
        assert_eq!(t.text(), ["я"]);
        t.feed(b"1234567");
        assert_eq!(t.text().last().map(String::as_str), Some("67"));
    }

    #[test]
    fn what_pacman_draws() {
        let mut t = Term::new(100, 40);
        t.feed(include_bytes!("testdata/pacman.raw"));
        let all = t.text();
        let has = |w: &str| all.iter().filter(|l| l.contains(w)).count();
        assert_eq!((has("installing jq"), has("jq-1.8.2-1-x86_64"), has("Total (4/4)")), (1, 1, 1), "{all:#?}");
        assert!(all.iter().any(|l| l.contains("(4/4) installing jq") && l.ends_with("100%")));
    }
}
