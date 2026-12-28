//! What Canopy says when it cannot open its window or keep it open. A program started from a menu
//! has no terminal: without this, one that could not draw closed without a word.

use std::path::Path;

/// Fits both: eframe reports an error of a window that has been open for an hour the same way.
const TITLE: &str = "Canopy had to close";

/// Tells the user why there is no window, what helps and where the log is. Blocks until the message
/// is closed.
pub fn show(error: &eframe::Error, log_dir: Option<&Path>) {
    if !has_desktop() {
        return;
    }
    let text = message(&error.to_string(), log_dir);
    #[cfg(target_os = "linux")]
    if !show_with(&linux_messengers(&text)) {
        tracing::warn!("no program to show the message with (zenity, kdialog, notify-send)");
    }
    #[cfg(not(target_os = "linux"))]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(TITLE)
        .set_description(text)
        .show();
}

/// The programs a Linux desktop may have for showing `text`, best first: GNOME's and KDE's message
/// windows, then a notification, which nearly every desktop can show.
#[cfg(target_os = "linux")]
fn linux_messengers(text: &str) -> [(&'static str, Vec<String>); 3] {
    let args = |list: &[&str]| list.iter().map(|&a| a.to_owned()).collect();
    [
        (
            "zenity",
            args(&[
                "--error",
                "--no-markup",
                "--width=480",
                &format!("--title={TITLE}"),
                &format!("--text={text}"),
            ]),
        ),
        ("kdialog", args(&["--title", TITLE, "--error", text])),
        (
            "notify-send",
            args(&[
                "--urgency=critical",
                "--app-name=Canopy",
                "--icon=io.necturalabs.Canopy",
                TITLE,
                text,
            ]),
        ),
    ]
}

/// Runs the first of `programs` that works, until it ends; `false` when none did. zenity ends with 1
/// when its window is closed by its close button.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "starts the desktop's own message program, never git"
)]
fn show_with(programs: &[(&str, Vec<String>)]) -> bool {
    programs.iter().any(|(program, args)| {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| matches!(status.code(), Some(0 | 1)))
    })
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
        "Canopy could not show its window.".to_owned()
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_or_failing_program_leaves_it_to_the_next() {
        let run = |program: &'static str, script: &str| {
            (program, vec!["-c".to_owned(), script.to_owned()])
        };
        let missing = run("canopy-test-no-such-program", "");
        assert!(!show_with(&[missing.clone(), run("sh", "exit 255")]));
        assert!(show_with(&[missing.clone(), run("sh", "exit 0")]));
        assert!(show_with(&[missing, run("sh", "exit 1")]), "closed with x");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_text_is_one_argument_as_written() {
        for (program, args) in linux_messengers("Canopy;\n<b>x</b>") {
            let bare = args.iter().any(|a| a == "Canopy;\n<b>x</b>");
            assert_eq!(bare, program != "zenity", "{program}: {args:?}");
        }
    }

    #[test]
    fn any_other_failure_gives_its_reason_without_guessing() {
        let said = message("winit EventLoopError: no display", None);
        assert_eq!(
            said,
            "Canopy could not show its window.\n\nDetails: winit EventLoopError: no display."
        );
    }
}
