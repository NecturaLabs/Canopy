//! Digit grouping for counts, not identifiers or decimal separators.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberFormat {
    Plain,
    #[default]
    Comma,
    Dot,
}

impl NumberFormat {
    pub const ALL: [Self; 3] = [Self::Plain, Self::Comma, Self::Dot];

    /// The separator styles are shown by example.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Plain => "1000",
            Self::Comma => "1,000",
            Self::Dot => "1.000",
        }
    }

    pub fn integer(self, value: i128) -> String {
        let plain = value.to_string();
        let separator = match self {
            Self::Plain => return plain,
            Self::Comma => ',',
            Self::Dot => '.',
        };
        let digits = plain.strip_prefix('-').unwrap_or(&plain);
        if digits.len() <= 3 {
            return plain;
        }
        let mut out = String::with_capacity(plain.len() + (digits.len() - 1) / 3);
        if value < 0 {
            out.push('-');
        }
        for (i, digit) in digits.char_indices() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(separator);
            }
            out.push(digit);
        }
        out
    }
}

/// The preference for text that is written off the UI thread, as an index in [`NumberFormat::ALL`].
static CURRENT: AtomicUsize = AtomicUsize::new(NumberFormat::Comma as usize);

/// Bind the current preference once per frame; offscreen views default to comma grouping.
pub fn set_for_frame(ctx: &egui::Context, format: NumberFormat) {
    CURRENT.store(format as usize, Ordering::Relaxed);
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("number-format"), format));
}

/// `value` as the preference shows it, for a message the worker writes.
pub fn count_in_message(value: usize) -> String {
    let format = NumberFormat::ALL.get(CURRENT.load(Ordering::Relaxed));
    format.copied().unwrap_or_default().integer(value as i128)
}

pub fn in_view(ui: &egui::Ui) -> NumberFormat {
    current(ui.ctx())
}

fn current(ctx: &egui::Context) -> NumberFormat {
    ctx.data(|data| data.get_temp(egui::Id::new("number-format")))
        .unwrap_or_default()
}

pub fn count(ui: &egui::Ui, value: usize) -> String {
    in_view(ui).integer(value as i128)
}

/// [`count`] where a text is made before its place in the interface.
pub fn count_in(ctx: &egui::Context, value: usize) -> String {
    current(ctx).integer(value as i128)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_format_keeps_signs_and_groups_in_threes() {
        for (format, thousand, big, negative) in [
            (NumberFormat::Plain, "1000", "1234567", "-1234567"),
            (NumberFormat::Comma, "1,000", "1,234,567", "-1,234,567"),
            (NumberFormat::Dot, "1.000", "1.234.567", "-1.234.567"),
        ] {
            for (number, expected) in [
                (0, "0"),
                (999, "999"),
                (-999, "-999"),
                (1000, thousand),
                (1_234_567, big),
                (-1_234_567, negative),
            ] {
                assert_eq!(format.integer(number), expected);
            }
        }
        assert_eq!(NumberFormat::default(), NumberFormat::Comma);
        assert_eq!(
            NumberFormat::Dot.integer(i128::MIN),
            "-170.141.183.460.469.231.731.687.303.715.884.105.728"
        );
    }
}
