use crossterm::event::{self, Event, KeyCode as K, KeyEventKind, KeyModifiers as M};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::{collections::VecDeque, io, time::Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MINT: Color = Color::Rgb(98, 223, 179);
const SKY: Color = Color::Rgb(113, 193, 255);
const MUTED: Color = Color::Rgb(139, 157, 181);
const ROSE: Color = Color::Rgb(255, 132, 145);
const INK: Color = Color::Rgb(16, 21, 32);

#[derive(Default)]
struct Console {
    world: crate::Session,
    log: VecDeque<(Color, String)>,
    input: String,
    cursor: usize,
    history: VecDeque<String>,
    draft: String,
    back: usize,
    offset: usize,
}

impl Console {
    fn push(&mut self, color: Color, text: impl Into<String>) {
        if self.log.len() >= 5000 {
            self.log.pop_front();
        }
        self.log.push_back((color, text.into()));
    }
    fn submit(&mut self) {
        let cmd = self.input.trim().to_owned();
        self.input.clear();
        self.cursor = 0;
        self.offset = 0;
        self.back = 0;
        if cmd.is_empty() {
            return;
        }
        if self.history.len() == 256 {
            self.history.pop_front();
        }
        self.history.push_back(cmd.clone());
        if cmd == ":clear" {
            self.log.clear();
            return;
        }
        self.push(SKY, format!("› {cmd}"));
        if cmd == ":help" {
            for s in [
                r#"Player("tom")   ·   -Player("tom")   ·   ?Player(name)"#,
                "CanGo(p,d) :- At(p,r), Exit(r,d)",
                if matches!(self.world, crate::Session::Local(_)) {
                    "save world.mud   verify world.mud   load world.mud"
                } else {
                    "Connected to game · checkpoint commands disabled"
                },
                "begin   commit   rollback   tables Can   rules Can   compact",
                "↑ ↓ history   Home End edit   PgUp PgDn scroll   :clear   Ctrl+C quit",
            ] {
                self.push(MUTED, s)
            }
            return;
        }
        let start = Instant::now();
        let batch = self.world.in_transaction();
        let reply = self.world.execute(&cmd);
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let v = match reply {
            Ok(v) => v,
            Err(msg) => {
                self.push(
                    ROSE,
                    if batch
                        && !self.world.in_transaction()
                        && !matches!(self.world, crate::Session::Disconnected)
                    {
                        format!("{msg} · transaction rolled back")
                    } else {
                        msg
                    },
                );
                return;
            }
        };
        let mut summary = vec![];
        for (key, color) in [
            ("added", MINT),
            ("removed", ROSE),
            ("rows", Color::White),
            ("tables", Color::White),
            ("rules", MINT),
        ] {
            if let Some(rows) = v[key].as_array() {
                let label = if rows.len() == 1 {
                    key.trim_end_matches('s')
                } else {
                    key
                };
                summary.push(format!("{} {label}", rows.len()));
                for row in rows.iter().take(1000) {
                    let text = match key {
                        "added" | "removed" => format!(
                            "{} {}({})",
                            if key == "added" { "+" } else { "−" },
                            row["table"].as_str().unwrap(),
                            row["row"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        "rules" => row.as_str().unwrap().into(),
                        "tables" => format!(
                            "{}/{}   {} rows",
                            row["name"].as_str().unwrap(),
                            row["arity"],
                            row["count"]
                        ),
                        _ => row.to_string(),
                    };
                    self.push(color, format!("  {text}"));
                }
                if rows.len() > 1000 {
                    self.push(MUTED, "  … showing first 1,000");
                }
            }
        }
        if let Some(op) = v["checkpoint"].as_str() {
            summary.push(format!("{op} OK  {}", v["path"]));
        }
        if let Some(n) = v["reclaimed"].as_u64() {
            summary.push(format!(
                "reclaimed {n} symbols · {} remaining",
                v["symbols_after"]
            ));
        }
        if summary.is_empty() {
            summary.push("OK".into())
        }
        self.push(MUTED, format!("  {}   ·   {ms:.3} ms", summary.join("   ")));
    }

    fn recall(&mut self, older: bool) {
        if self.back == 0 {
            self.draft = self.input.clone();
        }
        self.back = if older {
            (self.back + 1).min(self.history.len())
        } else {
            self.back.saturating_sub(1)
        };
        self.input = self
            .history
            .get(self.history.len() - self.back)
            .unwrap_or(&self.draft)
            .clone();
        self.cursor = self.input.len();
    }

    fn key(&mut self, k: K, mods: M, page: usize) -> bool {
        let left = self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let right = self.cursor
            + self.input[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match k {
            K::Char('c' | 'd') if mods.contains(M::CONTROL) => return false,
            K::Char('l') if mods.contains(M::CONTROL) => {
                self.log.clear();
                self.offset = 0
            }
            K::Char(c) if !mods.contains(M::CONTROL) && !c.is_control() => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8()
            }
            K::Enter if self.input.trim() == ":quit" => return false,
            K::Enter => self.submit(),
            K::Up | K::Down => self.recall(k == K::Up),
            K::Left => self.cursor = left,
            K::Right => self.cursor = right,
            K::Home => self.cursor = 0,
            K::End => self.cursor = self.input.len(),
            K::Backspace => {
                self.input.drain(left..self.cursor);
                self.cursor = left;
            }
            K::Delete => {
                self.input.drain(self.cursor..right);
            }
            K::PageUp => self.offset = self.offset.saturating_add(page),
            K::PageDown => self.offset = self.offset.saturating_sub(page),
            K::Esc => {
                self.input.clear();
                self.cursor = 0;
                self.back = 0;
                self.offset = 0
            }
            _ => {}
        }
        true
    }

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        f.render_widget(Block::default().bg(INK), area);
        if area.width < 12 || area.height < 6 {
            return;
        }
        let [title, log, editor, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(area);
        let mode = if matches!(self.world, crate::Session::Disconnected) {
            " OFFLINE ".black().bg(ROSE)
        } else if self.world.in_transaction() {
            " TRANSACTION ".black().on_yellow()
        } else {
            " LIVE ".black().bg(MINT)
        };
        f.render_widget(
            Line::from(vec![
                " MUD ".bold().fg(SKY),
                match self.world {
                    crate::Session::Remote { .. } => " /  Attached to game   ".fg(SKY),
                    crate::Session::Disconnected => " /  Disconnected   ".fg(ROSE),
                    _ => " /  Rules console   ".fg(MUTED),
                },
                mode,
            ]),
            title,
        );
        let width = log.width as usize;
        let height = log.height as usize;
        let mut lines = Vec::new();
        // Wrap only the visible tail and any lines scrolled past.
        for (color, text) in self.log.iter().rev() {
            let first = lines.len();
            let (mut start, mut used) = (0, 0);
            for (i, c) in text.char_indices() {
                let size = c.width().unwrap_or(0);
                if used + size > width {
                    lines.push(Line::from(&text[start..i]).fg(*color));
                    start = i;
                    used = 0;
                }
                used += size;
            }
            lines.push(Line::from(&text[start..]).fg(*color));
            lines[first..].reverse();
            if lines.len() >= self.offset + height {
                break;
            }
        }
        lines.reverse();
        self.offset = self.offset.min(lines.len().saturating_sub(height));
        let end = lines.len() - self.offset;
        f.render_widget(
            Paragraph::new(lines[end.saturating_sub(height)..end].to_vec()),
            log,
        );
        let mut prefix = &self.input[..self.cursor];
        let mut cells = prefix.width();
        while cells >= width - 2 {
            let c = prefix.chars().next().unwrap();
            prefix = &prefix[c.len_utf8()..];
            cells = prefix.width();
        }
        let block = Block::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::new().fg(SKY))
            .title(" Command ");
        f.render_widget(
            Paragraph::new(&self.input[self.cursor - prefix.len()..])
                .block(block)
                .white(),
            editor,
        );
        f.set_cursor_position((editor.x + 1 + cells as u16, editor.y + 1));
        f.render_widget(
            Line::from(if self.offset > 0 {
                " PgDn  newer output    Esc  reset"
            } else {
                " Enter  run    ↑↓  history    PgUp/Dn  scroll    :help    Ctrl+C  quit"
            })
            .fg(MUTED),
            hints,
        );
    }
}

pub fn run(world: crate::Session) -> io::Result<()> {
    let mut app = Console {
        world,
        ..Default::default()
    };
    app.push(MINT, "  Ready   ·   Type :help for commands");
    app.push(MUTED, r#"  Try Player("tom") followed by ?Player(name)"#);
    let mut terminal = ratatui::try_init()?;
    let result = (|| {
        loop {
            let page = terminal
                .draw(|f| app.draw(f))?
                .area
                .height
                .saturating_sub(6)
                .max(1);
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Release
                    && !app.key(key.code, key.modifiers, page.into())
                {
                    break;
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_editing_history_and_rollback() {
        let mut app = Console::default();
        for c in "begin".chars() {
            app.key(K::Char(c), M::NONE, 5);
        }
        app.submit();
        assert!(app.world.in_transaction());
        for c in "A(\"猫x\")".chars() {
            app.key(K::Char(c), M::NONE, 5);
        }
        for key in [K::Left, K::Left, K::Backspace, K::Enter, K::Up] {
            app.key(key, M::NONE, 5);
        }
        assert_eq!(app.input, "A(\"猫\")");
        app.input = "A(1,2)".into();
        app.submit();
        assert!(!app.world.in_transaction());
        assert!(app.log.back().unwrap().1.contains("rolled back"));
        assert_eq!(app.world.respond("?A(x)"), r#"{"rows":[]}"#);
    }
}
