//! A buffered Crossterm backend for a table with many small numeric updates.
//! Background color rarely changes within a row, so do not re-send it on every
//! foreground change. Same-line updates can move straight to the next column.
use crossterm::{
    cursor::{MoveTo, MoveToColumn},
    queue,
    style::{
        Attribute, ContentStyle, Print, SetAttribute, SetAttributes, SetBackgroundColor,
        SetForegroundColor,
    },
};
use ratatui::{
    Terminal,
    backend::{Backend, ClearType, CrosstermBackend, IntoCrossterm, WindowSize},
    buffer::{Buffer, Cell},
    layout::{Position, Size},
    style::{Color, Modifier, Style},
};
use std::io::{self, BufWriter, IsTerminal, Stdout, Write};
use unicode_width::UnicodeWidthStr;

pub enum Dashboard {
    Ansi(Terminal<TableBackend<BufWriter<Stdout>>>),
    #[cfg(windows)]
    Console(super::native_console::Console),
}

impl Dashboard {
    pub fn draw(&mut self, render: impl FnOnce(&mut Buffer)) -> io::Result<()> {
        match self {
            Self::Ansi(terminal) => terminal.draw(|f| render(f.buffer_mut())).map(|_| ()),
            #[cfg(windows)]
            Self::Console(console) => console.draw(render),
        }
    }
}

pub fn terminal(alternate: &mut bool) -> io::Result<Dashboard> {
    #[cfg(windows)]
    if let Some(console) = super::native_console::Console::fallback()? {
        return Ok(Dashboard::Console(console));
    }
    crossterm::execute!(io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    *alternate = true;
    let output = BufWriter::with_capacity(32 * 1024, io::stdout());
    Terminal::new(TableBackend(CrosstermBackend::new(output))).map(Dashboard::Ansi)
}

pub struct TableBackend<W: Write>(CrosstermBackend<W>);

// A foreground color sequence can be longer than an entire numeric field.
// Batch sparse changes by style, maintaining display order within each group.
// Large repaints stream in order, as do edits involving wide graphemes.
fn batch(changes: &mut [(u16, u16, &Cell)]) {
    if !(24..=1024).contains(&changes.len())
        || changes.iter().all(|(_, _, cell)| cell.fg == Color::Reset)
        || changes.iter().any(|(_, _, cell)| {
            let symbol = cell.symbol();
            symbol.len() != 1 && symbol.width() != 1
        })
    {
        return;
    }
    let rgb = |color| match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0; 3],
    };
    changes.sort_unstable_by_key(|&(x, y, cell)| {
        (rgb(cell.bg), cell.modifier.bits(), rgb(cell.fg), y, x)
    });
}

impl<W: Write> Backend for TableBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, mut changes: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        #[cfg(windows)]
        if !crossterm::ansi_support::supports_ansi() {
            return self.0.draw(changes);
        }
        let mut cursor = None;
        let mut fg = Color::Reset;
        let mut bg = Color::Reset;
        let mut attrs = Modifier::empty();
        let out = &mut self.0;
        let mut first: Vec<_> = changes.by_ref().take(1025).collect();
        batch(&mut first);
        for (x, y, cell) in first.into_iter().chain(changes) {
            match cursor {
                Some((col, row)) if row == y && col == x => {}
                Some((_, row)) if row == y => queue!(out, MoveToColumn(x))?,
                _ => queue!(out, MoveTo(x, y))?,
            }
            let symbol = cell.symbol();
            let width = if symbol.len() == 1 {
                1
            } else {
                symbol.width() as u16
            };
            cursor = Some((x.saturating_add(width), y));
            if cell.modifier != attrs {
                let mut diff: ContentStyle = Style::new()
                    .add_modifier(cell.modifier - attrs)
                    .remove_modifier(attrs - cell.modifier)
                    .into_crossterm();
                // SGR 21 means double underline in many terminals. SGR 22 reliably
                // restores normal intensity when leaving a bold cell.
                if diff.attributes.has(Attribute::NoBold) {
                    diff.attributes.unset(Attribute::NoBold);
                    diff.attributes.set(Attribute::NormalIntensity);
                }
                queue!(out, SetAttributes(diff.attributes))?;
                attrs = cell.modifier;
            }
            if cell.bg != bg {
                queue!(out, SetBackgroundColor(cell.bg.into_crossterm()))?;
                bg = cell.bg;
            }
            // Foreground is invisible on unadorned whitespace.
            if cell.fg != fg && (symbol != " " || !attrs.is_empty()) {
                queue!(out, SetForegroundColor(cell.fg.into_crossterm()))?;
                fg = cell.fg;
            }
            queue!(out, Print(symbol))?;
        }
        if cursor.is_some() {
            queue!(out, SetAttribute(Attribute::Reset))?;
        }
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        self.0.clear()
    }
    fn clear_region(&mut self, kind: ClearType) -> io::Result<()> {
        self.0.clear_region(kind)
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.0.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, pos: P) -> io::Result<()> {
        self.0.set_cursor_position(pos)
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        // Terminal::drop reports a cursor error to stderr. When the entire
        // PTY is gone, that report would itself fail during cleanup.
        if io::stdout().is_terminal() {
            self.0.show_cursor()
        } else {
            Ok(())
        }
    }
    fn size(&self) -> io::Result<Size> {
        self.0.size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.0.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.0)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn sparse_updates_group_colors_and_preserve_column_positions() {
        let mut a = Cell::default();
        a.set_symbol("1").set_fg(Color::Rgb(0, 200, 120));
        let mut b = Cell::default();
        b.set_symbol("2").set_fg(Color::Rgb(200, 140, 50));
        let mut cells: Vec<_> = (0..64)
            .map(|x| (x, 0, if x % 2 == 0 { &a } else { &b }))
            .collect();
        batch(&mut cells);
        assert_eq!(cells.chunk_by(|a, b| a.2.fg == b.2.fg).count(), 2);
        let mut out = Vec::new();
        let mut backend = TableBackend(CrosstermBackend::new(&mut out));
        backend.draw(cells.iter().copied()).unwrap();
        let expected = if *crate::ui::render::NO_COLOR { 0 } else { 2 };
        assert_eq!(
            String::from_utf8(out).unwrap().matches("38;2;").count(),
            expected
        );
        cells.sort_by_key(|entry| entry.0);
        for (expected, &(x, _, cell)) in cells.iter().enumerate() {
            assert_eq!(x as usize, expected);
            assert_eq!(cell.symbol(), if x % 2 == 0 { "1" } else { "2" });
        }
    }

    #[test]
    fn tracks_wide_cells_and_skips_redundant_moves() {
        let mut output = Vec::new();
        let mut backend = TableBackend(CrosstermBackend::new(&mut output));
        let mut wide = Cell::default();
        wide.set_symbol("中");
        let mut narrow = Cell::default();
        narrow.set_symbol("A");
        backend
            .draw([(0, 0, &wide), (2, 0, &narrow), (9, 0, &narrow)].into_iter())
            .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\x1b[1;1H中A\x1b[10GA\x1b[0m"
        );
    }
    #[test]
    fn leaving_bold_does_not_turn_on_double_underlining() {
        let mut out = Vec::new();
        let mut backend = TableBackend(CrosstermBackend::new(&mut out));
        let mut bold = Cell::default();
        bold.set_symbol("A")
            .set_style(Style::new().add_modifier(Modifier::BOLD));
        let normal = Cell::default();
        backend
            .draw([(0, 0, &bold), (1, 0, &normal)].into_iter())
            .unwrap();
        let emitted = String::from_utf8(out).unwrap();
        assert!(emitted.contains("\x1b[22m"));
        assert!(!emitted.contains("\x1b[21m"));
    }
}
