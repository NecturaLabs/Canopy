//! What Canopy says when it cannot open its window. A program started from a menu has no terminal:
//! without this, one that could not draw closed without a word.

use std::path::Path;

/// Tells the user that the window could not open: why, what helps, and where the log is. Blocks until
/// the message is closed.
pub fn show(error: &eframe::Error, log_dir: Option<&Path>) {
    if !has_desktop() {
        return;
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Canopy could not start")
        .set_description(message(&error.to_string(), log_dir))
        .show();
}

/// Whether there is a desktop to show a message on: on Linux the reason may be that there is none.
fn has_desktop() -> bool {
    !cfg!(target_os = "linux")
        || ["WAYLAND_DISPLAY", "DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn message(error: &str, log_dir: Option<&Path>) -> String {
    let lower = error.to_lowercase();
    let mut text = if ["opengl", "glutin", "egl", "wgl", "glx"]
        .iter()
        .any(|word| lower.contains(word))
    {
        "Canopy draws with OpenGL, and this computer's graphics driver does not offer the version it \
         needs.\n\nInstall the driver from the maker of your graphics card. In a virtual machine or \
         a remote desktop session, turn on 3D acceleration."
            .to_owned()
    } else {
        "Canopy could not open its window.".to_owned()
    };
    text.push_str("\n\nDetails: ");
    text.push_str(error.trim().trim_end_matches('.'));
    text.push('.');
    if let Some(dir) = log_dir {
        text.push_str("\n\nLog: ");
        text.push_str(&dir.display().to_string());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_graphics_driver_is_named_with_what_helps() {
        let said = message(
            "egui_glow: OpenGL: egui_glow requires opengl 2.0+. ",
            Some(Path::new("logs")),
        );
        assert!(said.contains("graphics driver"), "{said}");
        assert!(said.contains("3D acceleration"), "{said}");
        assert!(
            said.contains("Details: egui_glow: OpenGL: egui_glow requires opengl 2.0+.\n"),
            "{said}"
        );
        assert!(said.ends_with("Log: logs"), "{said}");
    }

    #[test]
    fn any_other_failure_gives_its_reason_without_guessing() {
        let said = message("winit EventLoopError: no display", None);
        assert_eq!(
            said,
            "Canopy could not open its window.\n\nDetails: winit EventLoopError: no display."
        );
    }
}
