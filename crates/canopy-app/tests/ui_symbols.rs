//! Every symbol Canopy's own text uses has a glyph in the fonts Canopy ships, in the interface
//! and the monospace face. No system font is ever read, so a symbol that passes here looks the
//! same on every computer and one that fails would be an empty box on all of them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egui::{FontFamily, FontId};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs")
            && path.file_name().is_some_and(|n| n != "tests.rs")
        {
            out.push(path);
        }
    }
    Ok(())
}

/// The characters outside ASCII that a source line writes, plainly or as `\u{..}`.
fn symbols(line: &str) -> Vec<char> {
    let code = line.split(" // ").next().unwrap_or(line);
    if code.trim_start().starts_with("//") {
        return Vec::new();
    }
    let escaped = code
        .split("\\u{")
        .skip(1)
        .filter_map(|rest| rest.split('}').next())
        .filter_map(|hex| u32::from_str_radix(hex, 16).ok().and_then(char::from_u32));
    code.chars()
        .chain(escaped)
        .filter(|c| !c.is_ascii())
        // Private-use characters are icons or the bounds of an icon check, not text; U+FFFD is
        // what undecodable bytes are searched by.
        .filter(|c| !('\u{E000}'..='\u{F8FF}').contains(c) && *c != '\u{FFFD}')
        .collect()
}

#[test]
fn every_symbol_in_the_interface_is_in_a_bundled_font() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for name in ["canopy-app", "canopy-core", "canopy-hosting", "nectura-ui"] {
        rust_files(&crates.join(name).join("src"), &mut files).unwrap();
    }
    let mut used: BTreeMap<char, String> = BTreeMap::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        // Up to the file's test module; a test-only item before it does not end the scan.
        let lines: Vec<&str> = text.lines().collect();
        let tests = (0..lines.len()).find(|&at| {
            lines[at] == "#[cfg(test)]"
                && lines[at + 1..]
                    .iter()
                    .find(|line| !line.starts_with("#["))
                    .is_some_and(|line| line.starts_with("mod ") && line.ends_with('{'))
        });
        let shipped = lines[..tests.unwrap_or(lines.len())].iter();
        for (at, line) in shipped.enumerate() {
            // The invisible characters that are taken out of a host's text, not shown.
            if file.ends_with("canopy-hosting/src/http.rs") && line.contains("'\\u{") {
                continue;
            }
            for c in symbols(line) {
                // The component gallery's sample keycap; the app writes "Enter".
                if c == '↵' && file.ends_with("kit/chip.rs") {
                    continue;
                }
                used.entry(c)
                    .or_insert_with(|| format!("{}:{}", file.display(), at + 1));
            }
        }
    }
    assert!(used.contains_key(&'…'), "the scan reads the sources");

    let ctx = egui::Context::default();
    nectura_ui::fonts::install(&ctx);
    let mut missing = Vec::new();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx().fonts_mut(|fonts| {
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let font = FontId::new(14.0, family);
                assert!(
                    !fonts.has_glyph(&font, '\u{10FFFD}'),
                    "a missing glyph is told"
                );
                for (c, place) in &used {
                    if !fonts.has_glyph(&font, *c) {
                        missing.push(format!("{:?} U+{:04X} at {place}", font.family, *c as u32));
                    }
                }
            }
        });
    });
    out.textures_delta.clear();
    assert!(missing.is_empty(), "no glyph for: {missing:#?}");
}
