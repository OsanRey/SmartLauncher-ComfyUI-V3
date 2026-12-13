use launcher_contracts::ConsoleLine;
use std::{collections::VecDeque, fmt::Write};

const MAX_BYTES: usize = 48_000;
const MAX_ROWS: usize = 800;

#[derive(Default)]
pub struct ConsoleBuffer {
    rows: VecDeque<ConsoleLine>,
    bytes: usize,
}
impl ConsoleBuffer {
    pub fn styled(
        &self,
        error: slint::Color,
        warning: slint::Color,
        accent: slint::Color,
    ) -> slint::StyledText {
        let mut markup = String::with_capacity(self.bytes);
        for (index, row) in self.rows.iter().enumerate() {
            if index != 0 {
                markup.push_str("&#10;");
            }
            let text = row.text.to_lowercase();
            let color = if [
                "error:",
                "error ",
                "exception:",
                "traceback",
                "ошибка",
                "failed",
            ]
            .iter()
            .any(|marker| text.contains(marker))
            {
                Some(error)
            } else if ["warning", "warn:", "предупреждение", "повторная попытка"]
                .iter()
                .any(|marker| text.contains(marker))
            {
                Some(warning)
            } else if text.starts_with("[лаунчер") {
                Some(accent)
            } else {
                None
            };
            if let Some(color) = color {
                let _ = write!(
                    markup,
                    "<font color=\"#{:02x}{:02x}{:02x}\">",
                    color.red(),
                    color.green(),
                    color.blue()
                );
            }
            // Entities keep log data literal, including spacing and line breaks.
            for character in row.text.chars() {
                if character.is_ascii_punctuation() || matches!(character, ' ' | '\t') {
                    let _ = write!(markup, "&#{};", character as u32);
                } else {
                    markup.push(character);
                }
            }
            if color.is_some() {
                markup.push_str("</font>");
            }
        }
        slint::StyledText::from_markdown(&markup)
            .unwrap_or_else(|_| slint::StyledText::from_plain_text(&self.render()))
    }

    /// Returns the number of oldest rows discarded, for anchoring a manual scroll.
    pub fn push(&mut self, mut line: ConsoleLine) -> usize {
        if line.text.len() >= MAX_BYTES {
            line.text
                .truncate(line.text.floor_char_boundary(MAX_BYTES - 1));
        }
        let size = line.text.len() + 1;
        if let Some(id) = line.replace_id
            && let Some(previous) = self
                .rows
                .iter_mut()
                .rev()
                .find(|row| row.replace_id == Some(id))
        {
            self.bytes -= previous.text.len() + 1;
            *previous = line;
        } else {
            self.rows.push_back(line);
        }
        self.bytes += size;
        let mut removed = 0;
        while self.bytes > MAX_BYTES || self.rows.len() > MAX_ROWS {
            if let Some(row) = self.rows.pop_front() {
                self.bytes -= row.text.len() + 1;
                removed += 1;
            }
        }
        removed
    }
    pub fn into_rows(self) -> impl Iterator<Item = ConsoleLine> {
        self.rows.into_iter()
    }
    pub fn render(&self) -> String {
        let mut text = String::with_capacity(self.bytes);
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&row.text);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(text: &str, replace_id: Option<u64>) -> ConsoleLine {
        ConsoleLine {
            text: text.into(),
            replace_id,
        }
    }
    #[test]
    fn keeps_interleaved_messages_while_replacing_in_place() {
        let mut buffer = ConsoleBuffer::default();
        for row in [
            line("Git 10%", Some(1)),
            line("Python 30%", Some(2)),
            line("Warning", None),
            line("Git 100%", Some(1)),
            line("Python 70%", Some(2)),
            line("Error", None),
        ] {
            assert_eq!(buffer.push(row), 0);
        }
        assert_eq!(buffer.render(), "Git 100%\nPython 70%\nWarning\nError");
    }
    #[test]
    fn bounds_bytes_and_rows_and_reports_evictions() {
        let mut buffer = ConsoleBuffer::default();
        for _ in 0..MAX_ROWS {
            buffer.push(line("", None));
        }
        assert_eq!(buffer.push(line("new", None)), 1);
        assert!(buffer.push(line(&"я".repeat(MAX_BYTES), None)) > 0);
        assert!(buffer.render().len() < MAX_BYTES);
    }

    #[test]
    fn styled_output_preserves_literal_console_characters_and_color() {
        let mut buffer = ConsoleBuffer::default();
        let color = slint::Color::from_rgb_u8(170, 165, 245);
        for text in ["  [x] <font> &amp; _hash_ `tick`\tend  ", "", "кириллица"] {
            buffer.push(line(text, None));
        }
        assert_eq!(
            buffer.styled(color, color, color),
            slint::StyledText::from_plain_text(&buffer.render())
        );
        buffer.push(line("WARNING: retained", None));
        assert_ne!(
            buffer.styled(color, color, color),
            slint::StyledText::from_plain_text(&buffer.render())
        );
    }
}
