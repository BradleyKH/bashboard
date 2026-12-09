//! The lines of a pty's raw output as the terminal shows them, for `bb term read`
//! (docs/design/app.md section 3.37). Shells repaint their input line in place: bash with
//! carriage returns, PSReadLine through ConPTY with cursor positions, backspaces, and erases. Those
//! are applied rather than stripped, since stripping leaves each repaint beside the text it
//! replaced. Colors, titles, and other sequences are dropped.
//!
//! Given the pty's size, text wraps at the last column the way xterm.js and ConPTY wrap it: the
//! wrap waits for the next character, so a carriage return right after the last column (readline's
//! wrap trick) returns to the start of the wrapped row. Soft-wrapped rows are joined, so a long
//! command reads as one line. The size is the pty's current one, so output written before a resize
//! is read at the new width; each character is one column.
//!
//! Rows are exact when the output is everything the pty wrote, which began on a blank screen with
//! the cursor at the top. When the tail's cap has dropped older output, it starts at an unknown
//! screen row: the first cursor position is taken to land on the row the cursor is on, and later
//! rows are exact from there. Without a size, the screen's height is taken as the deepest row a
//! cursor position named, and a row past the deepest line written stays on it, since unwrapped
//! lines may stand for several rows.

/// What is known of the terminal the output was written to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Geometry {
    pub cols: u16,
    pub rows: u16,
    /// True when the output is everything the pty wrote, so the screen's top is row 0.
    pub from_start: bool,
}

pub(super) fn screen_lines(text: &str, geometry: Option<Geometry>) -> Vec<String> {
    let mut screen = Screen::new(geometry);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                screen.feed();
                screen.col = 0;
            }
            '\r' => screen.col = 0,
            '\x08' => {
                screen.restrict();
                screen.col = screen.col.saturating_sub(1);
            }
            '\t' => screen.tab(),
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    while let Some(&n) = chars.peek() {
                        // An unterminated sequence ends at the line, as `strip_ansi` reads it.
                        if n == '\n' {
                            break;
                        }
                        chars.next();
                        if ('@'..='~').contains(&n) {
                            screen.csi(&params, n);
                            break;
                        }
                        params.push(n);
                    }
                }
                // OSC, DCS, and the other strings run to BEL or ST.
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(&n) = chars.peek() {
                        if n == '\n' {
                            break;
                        }
                        chars.next();
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                Some('7') => screen.save(),
                Some('8') => screen.restore(),
                // Character set designations carry one more byte.
                Some('(' | ')' | '*' | '+') => {
                    chars.next();
                }
                _ => {}
            },
            c if c.is_control() => {}
            c => screen.put(c),
        }
    }
    screen.into_lines()
}

/// The cells a tab skips over past the end of a row, so the tab reads back as one `\t`.
const TAB_FILL: char = '\0';

#[derive(Clone, Default)]
struct Row {
    cells: Vec<char>,
    /// True when this row continues the one above, which wrapped into it.
    wrapped: bool,
}

impl Row {
    fn is_blank(&self) -> bool {
        self.cells.iter().all(|&c| c == ' ')
    }
}

struct Screen {
    rows: Vec<Row>,
    /// Index into `rows`.
    row: usize,
    /// Equal to `cols` while a wrap is pending.
    col: usize,
    cols: Option<usize>,
    /// The screen's height, or without a size the deepest row a cursor position named.
    height: usize,
    height_known: bool,
    /// The index in `rows` of the screen's first row; negative when that row precedes the output.
    /// None until known: from the start, or from the first cursor position.
    top: Option<isize>,
    saved: (usize, usize, Option<isize>),
}

impl Screen {
    fn new(geometry: Option<Geometry>) -> Self {
        let g = geometry.filter(|g| g.cols > 0 && g.rows > 0);
        Screen {
            rows: Vec::new(),
            row: 0,
            col: 0,
            cols: g.map(|g| usize::from(g.cols)),
            height: g.map_or(0, |g| usize::from(g.rows)),
            height_known: g.is_some(),
            top: g.filter(|g| g.from_start).map(|_| 0),
            saved: (0, 0, None),
        }
    }

    fn line(&mut self) -> &mut Row {
        if self.rows.len() <= self.row {
            self.rows.resize(self.row + 1, Row::default());
        }
        &mut self.rows[self.row]
    }

    /// Ends a pending wrap, as any move but a printed character does.
    fn restrict(&mut self) {
        self.col = self.clamp_col(self.col);
    }

    fn clamp_col(&self, col: usize) -> usize {
        self.cols.map_or(col, |n| col.min(n - 1))
    }

    fn put(&mut self, c: char) {
        if self.cols.is_some_and(|n| self.col >= n) {
            self.feed();
            self.col = 0;
            self.line().wrapped = true;
        }
        let col = self.col;
        let cells = &mut self.line().cells;
        if col < cells.len() {
            cells[col] = c;
        } else {
            cells.resize(col, ' ');
            cells.push(c);
        }
        self.col += 1;
    }

    /// Moves to the next tab stop. Over blank cells the tab is kept as a `\t`; over text it only
    /// moves, as a terminal's tab does.
    fn tab(&mut self) {
        self.restrict();
        let stop = self.clamp_col((self.col / 8 + 1) * 8);
        if stop <= self.col {
            return;
        }
        let col = self.col;
        let cells = &mut self.line().cells;
        if cells.len() <= col {
            cells.resize(col, ' ');
            cells.push('\t');
            cells.resize(stop, TAB_FILL);
        }
        self.col = stop;
    }

    /// Blanks columns `from..to` of the current row, dropping them when they reach its end. A row
    /// blanked from its first column no longer continues the one above, as xterm.js reads it.
    fn erase(&mut self, from: usize, to: usize) {
        let line = self.line();
        if to >= line.cells.len() {
            line.cells.truncate(from);
        } else if from < to {
            line.cells[from..to].fill(' ');
        }
        if from == 0 && line.is_blank() {
            line.wrapped = false;
        }
    }

    /// A line feed: down a row, scrolling at the screen's foot.
    fn feed(&mut self) {
        self.row += 1;
        // A blank row a line feed lands on starts a line of its own, though a wrap once reached it
        // (a long prediction ConPTY later blanked with spaces).
        let line = self.line();
        if line.is_blank() {
            line.wrapped = false;
        }
        if let Some(top) = self.top {
            let height = self.height as isize;
            if height > 0 && self.row as isize >= top + height {
                self.top = Some(self.row as isize + 1 - height);
            }
        }
    }

    /// Down `n` rows without scrolling.
    fn down(&mut self, n: usize) {
        self.row += n;
        if let (true, Some(top)) = (self.height_known, self.top) {
            let bottom = (top + self.height as isize - 1).max(0) as usize;
            self.row = self.row.min(bottom.max(self.row - n));
        }
        self.line();
    }

    fn up(&mut self, n: usize) {
        let floor = self.top.map_or(0, |t| t.max(0) as usize).min(self.row);
        self.row = self.row.saturating_sub(n).max(floor);
    }

    /// Moves to screen row `to` (1-based).
    fn to_screen_row(&mut self, to: usize) {
        let to = if self.height_known {
            to.min(self.height)
        } else {
            self.height = self.height.max(to);
            to
        };
        let below_top = to as isize - 1;
        let Some(top) = self.top else {
            self.top = Some(self.row as isize - below_top);
            return;
        };
        let mut target = top + below_top;
        if self.cols.is_none() {
            target = target.min(self.rows.len().saturating_sub(1).max(self.row) as isize);
        }
        let target = target.max(0);
        // A row this model cannot place moves the screen to match where the cursor went.
        if target != top + below_top {
            self.top = Some(target - below_top);
        }
        self.row = target as usize;
        self.line();
    }

    fn save(&mut self) {
        self.saved = (self.row, self.col, self.top);
    }

    /// Restores the saved cursor to the same screen row, though the screen scrolled since.
    fn restore(&mut self) {
        let (row, col, top) = self.saved;
        self.row = match (top, self.top) {
            (Some(then), Some(now)) => (row as isize - then + now).max(0) as usize,
            _ => row,
        };
        self.col = col;
        self.line();
    }

    fn csi(&mut self, params: &str, fin: char) {
        // Private modes (`?25h`, `>c`) never move the cursor.
        if params.starts_with(['?', '>', '<', '=']) {
            return;
        }
        let nums: Vec<usize> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
        let arg = |i: usize| nums.get(i).copied().unwrap_or(0);
        let count = arg(0).max(1);
        match fin {
            'G' | '`' => self.col = self.clamp_col(count - 1),
            'C' | 'a' => self.col = self.clamp_col(self.col + count),
            'D' => {
                self.restrict();
                self.col = self.col.saturating_sub(count);
            }
            'A' => {
                self.up(count);
                self.restrict();
            }
            'B' | 'e' => {
                self.down(count);
                self.restrict();
            }
            'E' => {
                self.down(count);
                self.col = 0;
            }
            'F' => {
                self.up(count);
                self.col = 0;
            }
            'H' | 'f' => {
                self.to_screen_row(count);
                self.col = self.clamp_col(arg(1).max(1) - 1);
            }
            'd' => {
                self.to_screen_row(count);
                self.restrict();
            }
            'K' => {
                self.restrict();
                match arg(0) {
                    0 => self.erase(self.col, usize::MAX),
                    1 => self.erase(0, self.col + 1),
                    _ => self.erase(0, usize::MAX),
                }
            }
            'X' => {
                self.restrict();
                self.erase(self.col, self.col + count);
            }
            // Erasing below the cursor. Erasing the whole screen keeps what was written, as the
            // scrollback a terminal moves it into would.
            'J' if arg(0) == 0 => {
                self.restrict();
                self.erase(self.col, usize::MAX);
                for line in self.rows.iter_mut().skip(self.row + 1) {
                    *line = Row::default();
                }
            }
            's' if params.is_empty() => self.save(),
            'u' if params.is_empty() => self.restore(),
            _ => {}
        }
    }

    /// The rows as text, each soft-wrapped run joined into one line.
    fn into_lines(self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let joins_next = self.rows.get(i + 1).is_some_and(|r| r.wrapped);
            let text = render(&row.cells, if joins_next { self.cols } else { None });
            match out.last_mut() {
                Some(last) if row.wrapped => last.push_str(&text),
                _ => out.push(text),
            }
        }
        out.into_iter().map(|l| l.trim_end().to_string()).collect()
    }
}

/// One row's cells as text, padded to `width` when the next row continues it.
fn render(cells: &[char], width: Option<usize>) -> String {
    let mut text = String::with_capacity(cells.len());
    let mut in_tab = false;
    for &c in cells {
        match c {
            TAB_FILL if in_tab => {}
            TAB_FILL => text.push(' '),
            c => {
                in_tab = c == '\t';
                text.push(c);
            }
        }
    }
    if let Some(width) = width {
        text.extend(std::iter::repeat(' ').take(width.saturating_sub(cells.len())));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(raw: &[u8]) -> Vec<String> {
        screen_lines(&String::from_utf8_lossy(raw), None)
    }

    /// Captured from pwsh 7 through ConPTY: `echo hi-typed` typed a key at a time, with PSReadLine
    /// showing a history prediction (dim italic) and repainting from the prompt's end each time.
    const PSREADLINE_TYPED: &[u8] = b"\x1b[34m\x1b[1m\r\n/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m \x1b[?25l\x1b[93me\x1b[97m\x1b[2m\x1b[3mcho hi-ordinary\x1b[5;19H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x08ec\x1b[97m\x1b[2m\x1b[3mho hi-ordinary\x1b[5;20H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hech\x1b[97m\x1b[2m\x1b[3mo hi-ordinary\x1b[5;21H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho\x1b[97m\x1b[2m\x1b[3m hi-ordinary\x1b[5;22H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[97m\x1b[2m\x1b[3mhi-ordinary\x1b[5;23H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mh\x1b[97m\x1b[2m\x1b[3mi-ordinary\x1b[5;24H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi\x1b[97m\x1b[2m\x1b[3m-ordinary\x1b[5;25H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-\x1b[97m\x1b[2m\x1b[3mordinary\x1b[5;26H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-t       \x1b[5;27H\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-ty\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-typ\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-type\x1b[?25h\x1b[m\x1b[?25l\x1b[93m\x1b[5;18Hecho \x1b[37mhi-typed\x1b[?25h\x1b[m\r\nhi-typed\r\n\x1b]7502;aws;;\x07\x1b]9;9;\"C:/repo\"\x07\x1b[34m\x1b[1m\r\n/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m ";

    /// Captured from pwsh 7: a whole line arriving at once (as `bb term send` types it), whose
    /// shorter command blanks the rest of the prediction with spaces and moves back.
    const PSREADLINE_SENT: &[u8] = b"\x1b[34m\x1b[1m\r\n/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m \x1b[?25l\x1b[93mecho \x1b[37mhi-ordinary           \x1b[m    \x1b[2;34H\x1b[?25h\r\nhi-ordinary\r\n";

    /// Captured from Git Bash through ConPTY: `echo hi-bassh`, two backspaces, `h`, two left
    /// arrows, a backspace, then Enter, so the line ran `echo hi-bsh`.
    const GIT_BASH_EDITED: &[u8] = b"\x1b[?2004h\x1b[34m\x1b[1m\r\n/scratchpad\x1b[m  echo hi-bassh\x08\x1b[K\x08\x1b[Kh\x08\x08\x08\x1b[?25lsh\x1b[K\x1b[4;23H\x1b[?25h\r\n\x1b[?2004l\x1b]133;C\x1b\x5chi-bsh\r\n\x1b]133;D;0\x1b\x5c\x1b]9;9;C:/repo\x1b\x5c\x1b[?2004h\x1b[34m\x1b[1m\r\n/scratchpad\x1b[m  ";

    #[test]
    fn psreadline_repaints_show_the_command_once() {
        assert_eq!(
            lines(PSREADLINE_TYPED),
            [
                "",
                "/bashboard  main echo hi-typed",
                "hi-typed",
                "",
                "/bashboard  main"
            ]
        );
        assert_eq!(
            lines(PSREADLINE_SENT),
            ["", "/bashboard  main echo hi-ordinary", "hi-ordinary", ""]
        );
    }

    #[test]
    fn git_bash_edits_apply_in_place() {
        assert_eq!(
            lines(GIT_BASH_EDITED),
            ["", "/scratchpad  echo hi-bsh", "hi-bsh", "", "/scratchpad"]
        );
    }

    #[test]
    fn moves_and_erases_within_a_line() {
        let one = |raw: &[u8]| lines(raw).join("\n");
        assert_eq!(one(b"abcdef\x1b[3D\x1b[K"), "abc");
        assert_eq!(one(b"abcdef\x1b[2G\x1b[2X"), "a  def");
        assert_eq!(one(b"abcdef\r\x1b[3C\x1b[1K"), "    ef");
        assert_eq!(one(b"abc\x1b[2Kx"), "   x");
        assert_eq!(one(b"ab\x1b[5Cz"), "ab     z");
        assert_eq!(one(b"abc\x1b[Dz"), "abz");
        assert_eq!(one(b"abc\x08\x08z"), "azc");
        assert_eq!(one(b"abc\x1b7\x1b[Gx\x1b8y"), "xbcy");
        assert_eq!(one(b"abc\x1b[s\x1b[Gx\x1b[uy"), "xbcy");
        assert_eq!(one(b"a\x1b[?25l\x1b[2Jb\x1b[31mc\x1b[m"), "abc");
        assert_eq!(one(b"\x1bPq#0\x1b\x5cx\x1b(By"), "xy");
    }

    #[test]
    fn rows_move_up_and_down() {
        assert_eq!(lines(b"one\r\ntwo\x1b[A\rONE\x1b[Bo"), ["ONE", "twoo"]);
        assert_eq!(
            lines(b"one\r\ntwo\r\nthree\x1b[2F1\x1b[E2"),
            ["1ne", "2wo", "three"]
        );
        assert_eq!(lines(b"one\r\ntwo\x1b[A\x1b[J"), ["one", ""]);
    }

    #[test]
    fn a_cursor_position_reads_its_row_against_the_last_one() {
        // The first position only sets the column; the next moves up two rows from it.
        assert_eq!(
            lines(b"\x1b[10;1H\x1b[3;1Hone\r\ntwo\r\nthree\x1b[3;1HONE\x1b[5;6H!"),
            ["ONE", "two", "three!"]
        );
        // At the screen's foot, newlines scroll, so the same row is the line the cursor is on.
        assert_eq!(
            lines(b"PS> \x1b[30;5Hecho\r\nout\r\n\r\nPS> \x1b[30;5Hab\x1b[30;5Habc\r\n"),
            ["PS> echo", "out", "", "PS> abc", ""]
        );
        // Without a size, a row past the deepest line written stays on it, since lines are kept
        // whole.
        assert_eq!(lines(b"\x1b[2;1Hlong\r\n\x1b[9;3Hx"), ["long", "  x"]);
    }

    fn sized(raw: &[u8], cols: u16, rows: u16, from_start: bool) -> Vec<String> {
        let geometry = Geometry {
            cols,
            rows,
            from_start,
        };
        screen_lines(&String::from_utf8_lossy(raw), Some(geometry))
    }

    #[test]
    fn captures_read_the_same_with_a_size() {
        let wide = |raw| sized(raw, 176, 40, false);
        assert_eq!(wide(PSREADLINE_TYPED), lines(PSREADLINE_TYPED));
        assert_eq!(wide(PSREADLINE_SENT), lines(PSREADLINE_SENT));
        assert_eq!(wide(GIT_BASH_EDITED), lines(GIT_BASH_EDITED));
    }

    #[test]
    fn readlines_wrap_trick_continues_on_the_wrapped_row() {
        // At the last column readline writes a space, which wraps, then returns to the new row's
        // start, so the rest of the command overwrites that space rather than the prompt.
        let raw = b"$ echo abcdefghijklm \rnopqrstuvwxyz\r\nabcdefghijklmnopqrstuvwxyz\r\n$ ";
        assert_eq!(
            sized(raw, 20, 10, true),
            [
                "$ echo abcdefghijklmnopqrstuvwxyz",
                "abcdefghijklmnopqrstuvwxyz",
                "$"
            ]
        );
    }

    #[test]
    fn the_wrap_waits_for_the_next_character() {
        let one = |raw: &[u8]| sized(raw, 10, 5, true).join("\n");
        // A carriage return at the last column goes back to the start of the same row.
        assert_eq!(one(b"0123456789\rX"), "X123456789");
        assert_eq!(one(b"0123456789\x08Z"), "01234567Z9");
        assert_eq!(one(b"0123456789\x1b[KZ"), "012345678Z");
        // Long output wraps and reads back as one line, a space at the last column included.
        assert_eq!(
            one(b"012345678 abcdefghi jklmn\r\nnext"),
            "012345678 abcdefghi jklmn\nnext"
        );
        // A newline after a full row is a line of its own, not a wrap.
        assert_eq!(one(b"0123456789\r\nabc"), "0123456789\nabc");
        // Tabs move to the next stop and count toward the wrap.
        assert_eq!(one(b"a\tbcd"), "a\tbcd");
        assert_eq!(one(b"abcdefghij\r\tX"), "abcdefghXj");
    }

    #[test]
    fn a_prediction_wider_than_the_pane_leaves_nothing_behind() {
        // Modeled on pwsh 7 through ConPTY at 40 columns: `G` brings a prediction that wraps onto
        // the next row; the next key blanks the first row with spaces to its last column, then
        // erases the wrapped part on the row below with ECH. The screen has not scrolled.
        let raw = b"PS> \x1b[93mG\x1b[97m\x1b[2m\x1b[3met-ChildItem env:BASHBOARD_* | Sort-Object Name\x1b[1;6H\x1b[m\x1b[93m\x1b[1;5HGet-L                               \r\n\x1b[12X\x1b[1;10H\x1b[1;5HGet-Lation\r\nGet-Lation: not recognized\r\nPS> ";
        assert_eq!(
            sized(raw, 40, 10, true),
            ["PS> Get-Lation", "Get-Lation: not recognized", "PS>"]
        );
    }

    #[test]
    fn rows_are_exact_from_a_blank_screen() {
        assert_eq!(sized(b"\x1b[4;1Hx", 20, 10, true), ["", "", "", "x"]);
        assert_eq!(
            sized(b"PS> \x1b[1;5Hab\r\nout\r\nPS> \x1b[3;5Hxy", 20, 10, true),
            ["PS> ab", "out", "PS> xy"]
        );
        // At the screen's foot, a newline scrolls, so the same row is the next line.
        assert_eq!(
            sized(b"a\r\nb\r\nc\x1b[3;1HC\r\nd\x1b[3;1HD", 20, 3, true),
            ["a", "b", "C", "D"]
        );
    }

    #[test]
    fn a_tail_that_starts_mid_screen_takes_its_first_position_as_the_cursors_row() {
        assert_eq!(
            sized(
                b"old\r\nPS> \x1b[5;5Hab\r\nout\r\nPS> \x1b[5;5Hxy",
                20,
                5,
                false
            ),
            ["old", "PS> ab", "out", "PS> xy"]
        );
    }

    /// Captured from pwsh 7 through ConPTY in a 20-column pane at the screen's foot: typing `e`
    /// shows a prediction that wraps, so ConPTY scrolls with a newline, then returns to the last
    /// column of the row above to write the part that wraps.
    const PSREADLINE_NARROW: &[u8] = b"\x1b[34m\x1b[1m\x0d\x0a/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m    \x1b[30;18H\x1b[?25h\x1b[?25l\x1b[93me\x1b[97m\x1b[2m\x1b[3mch\x1b[m\x0d\x0a\x1b[97m\x1b[2m\x1b[3m\x1b[29;20Hho abcdefghijklmnopqr\x1b[m\x0d\x0a\x1b[93m\x1b[28;18Hecho \x1b[37mabcdefghijklmnopqrstuvwxyz0123456789  \x1b[30;19H\x1b[?25h\x1b[m\x0d\x0aabcdefghijklmnopqrst\x0d\x0a\x1b[29;20Htuvwxyz0123456789    \x0d\x0a\x1b]7502;aws;;\x07\x1b]9;9;\"C:/repo\"\x07\x0a\x1b[34m\x1b[1m/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m    \x1b[30;18H";

    /// Captured from Git Bash through ConPTY in a 20-column pane at the screen's foot: a command
    /// and its output, each wrapping twice.
    const GIT_BASH_NARROW: &[u8] = b"\x1b[34m\x1b[1m\x0d\x0a/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m    \x1b[30;18H\x1b[?25hech\x0d\x0a\x1b[29;20Hho abcdefghijklmnopqr\x1b[?25l\x0d\x0a\x1b[29;20Hrstuvwxyz0123456789  \x1b[30;19H\x1b[?25h\x0d\x0a\x1b[?2004l\x1b]133;C\x1b\\\x1b[?25labcdefghijklmnopqrst\x0d\x0a\x1b[29;20Htuvwxyz0123456789    \x1b[30;17H\x1b[?25h\x0d\x0a\x1b]133;D;0\x1b\\\x1b]9;9;C:/repo\x1b\\\x1b]7502;aws;;\x1b\\\x1b[?2004h\x0a\x1b[34m\x1b[1m/bashboard\x1b[m \x1b[32m\x1b[1m main\x1b[m    \x1b[30;18H";

    #[test]
    fn narrow_captures_read_as_typed() {
        let expected = [
            "",
            "/bashboard  main echo abcdefghijklmnopqrstuvwxyz0123456789",
            "abcdefghijklmnopqrstuvwxyz0123456789",
            "",
            "/bashboard  main",
        ];
        assert_eq!(sized(PSREADLINE_NARROW, 20, 30, false), expected);
        assert_eq!(sized(GIT_BASH_NARROW, 20, 30, false), expected);
    }
}
