//! Handing things to the operating system: web pages, folders, files in an editor, a terminal.
//!
//! Each kind of target has its own function, because each comes from a different source and
//! carries a different risk:
//!
//! - [`open_url`] takes web addresses only. API responses and the update feed reach it, so a
//!   server must not be able to make Canopy open a local file or a custom URL handler.
//! - [`open_folder`] shows a folder in the file manager.
//! - [`open_in_editor`] opens a file for editing. Files come from repositories, which can be
//!   anyone's, so a file is never handed to a launcher that might run it (Explorer runs `.cmd`,
//!   macOS `open` runs `.command`, desktop launchers run `.desktop` entries).
//!
//! Started programs are reaped on a background thread, so none is left as a zombie.
//!
//! It also asks the operating system for settings Canopy follows: reduced motion
//! ([`prefers_reduced_motion`]), reduced transparency ([`prefers_reduced_transparency`]), high
//! contrast ([`prefers_high_contrast`]) and dark mode ([`prefers_dark`]).

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Spawns `cmd` and waits for it on a background thread. The askpass port and token never reach
/// these programs, even when Canopy itself inherited them.
fn spawn(mut cmd: Command) -> std::io::Result<()> {
    for var in crate::askpass::CLIENT_ENV {
        cmd.env_remove(var);
    }
    let mut child = cmd.spawn()?;
    let _ = std::thread::Builder::new()
        .name("reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Whether `url` may be opened in the browser: `https://`, or `http://` (a self-hosted GitLab
/// without TLS), with no control characters and something after the scheme.
pub fn web_address(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty()) && !url.chars().any(char::is_control)
}

/// Opens a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    if !web_address(url) {
        tracing::warn!("refused to open a non-web address");
        return Err("Only http:// and https:// addresses can be opened.".into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Err("unsupported platform".into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    spawn(url_opener(url)).map_err(|e| e.to_string())
}

/// The platform's program that opens `url` in the default browser, with `url` as one whole
/// argument: no shell reads it, so `&` and `%` in an address stay part of the address.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[expect(
    clippy::disallowed_methods,
    reason = "starts the platform's URL opener, never git"
)]
fn url_opener(url: &str) -> Command {
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    cmd.arg(url);
    cmd
}

/// Shows `dir` in the file manager: `command` when there is one (`%d` stands for the folder,
/// which is added at the end otherwise), else the platform's.
#[expect(
    clippy::disallowed_methods,
    reason = "starts the chosen or the platform's file manager, never git"
)]
pub fn open_folder(dir: &Path, command: &str) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    if let Some((program, args)) = split_command(command.trim()) {
        let mut cmd = Command::new(&program);
        cmd.args(with_path(args, &["%d"], dir, true)?);
        return spawn(cmd).map_err(|e| format!("{program}: {e}"));
    }
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Err("unsupported platform".into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let mut cmd = Command::new(program);
        cmd.arg(dir);
        spawn(cmd).map_err(|e| e.to_string())
    }
}

/// The program and arguments of a configured command such as `code --wait` or
/// `"/opt/My Editor/edit" %f`: words are separated by spaces, and a word that starts with a
/// single or double quote runs to the matching quote, spaces included (the quotes are removed;
/// inside, the quote doubled stands for itself). A quote anywhere else is an ordinary character,
/// as is a backslash, so `/home/o'brien/bin/code` and Windows paths need no escaping. An unclosed
/// quote runs to the end.
pub fn split_command(configured: &str) -> Option<(String, Vec<String>)> {
    let mut words = Vec::new();
    let mut chars = configured.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(first) = chars.next() else { break };
        let mut word = String::new();
        if first == '"' || first == '\'' {
            while let Some(c) = chars.next() {
                if c != first {
                    word.push(c);
                } else if chars.next_if_eq(&first).is_some() {
                    word.push(first);
                } else {
                    break;
                }
            }
        } else {
            word.push(first);
        }
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            word.push(c);
        }
        words.push(word);
    }
    let mut words = words.into_iter();
    let program = words.next().filter(|p| !p.is_empty())?;
    Some((program, words.collect()))
}

/// `word` as [`split_command`] reads it back as one word: quoted when it is empty, has spaces or
/// starts with a quote.
pub fn quote(word: &str) -> String {
    if word.is_empty() || word.starts_with(['"', '\'']) || word.chars().any(char::is_whitespace) {
        format!("\"{}\"", word.replace('"', "\"\""))
    } else {
        word.to_owned()
    }
}

/// A program's name without its folder (and `.exe`), as typed in commands: `code` for
/// `/usr/bin/code` or `C:\…\Code.exe`.
pub fn program_name(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = name.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

/// A command's arguments with `placeholders` (`%f`, `%d`) replaced by `path`, which is added at
/// the end when no argument names it (and `add` is set). A placeholder must be a word of its own:
/// spliced into a larger word, a file name could become part of a shell's program or of another
/// option, so such a command is refused.
fn with_path(
    args: Vec<String>,
    placeholders: &[&str],
    path: &Path,
    add: bool,
) -> Result<Vec<OsString>, String> {
    let mut used = false;
    let mut out = Vec::with_capacity(args.len() + 1);
    for arg in args {
        if placeholders.contains(&arg.as_str()) {
            used = true;
            out.push(path.as_os_str().to_owned());
        } else {
            // Desktop Exec uses %% for a literal percent. Test the original word before
            // unescaping, so %%f remains literal rather than becoming a file placeholder.
            let literal_free = arg.replace("%%", "");
            if let Some(code) = placeholders.iter().find(|c| literal_free.contains(**c)) {
                return Err(format!(
                    "In the command, {code} must be a word of its own, not part of {arg}, so a file \
                     name can never become part of another argument. Change it in Settings → \
                     Integrations."
                ));
            }
            out.push(OsString::from(arg.replace("%%", "%")));
        }
    }
    if add && !used {
        out.push(path.as_os_str().to_owned());
    }
    Ok(out)
}

/// Whether the desktop's default handler might run `file` instead of showing it.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only Linux opens files with the desktop's handler"
    )
)]
fn launchable(file: &Path) -> bool {
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if matches!(ext.as_str(), "desktop" | "appimage" | "run" | "bin") {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
            return true;
        }
    }
    false
}

/// Opens `file` for editing: with the editor configured in Settings when there is one,
/// otherwise with the platform's text editor (TextEdit's default on macOS, Notepad on Windows,
/// the desktop's handler on Linux unless it could run the file, in which case the folder opens).
#[expect(
    clippy::disallowed_methods,
    reason = "starts the configured or the platform's editor, never git"
)]
pub fn open_in_editor(file: &Path, configured: &str) -> Result<(), String> {
    if let Some((program, args)) = split_command(configured.trim()) {
        let mut cmd = Command::new(&program);
        cmd.args(with_path(args, &["%f", "%F"], file, true)?);
        return spawn(cmd).map_err(|e| format!("{program}: {e}"));
    }
    #[cfg(target_os = "macos")]
    {
        // `-t` opens with the default text editor, never by running the file.
        let mut cmd = Command::new("open");
        cmd.arg("-t").arg(file);
        spawn(cmd).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("notepad");
        cmd.arg(file);
        spawn(cmd).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        if launchable(file) {
            return match file.parent() {
                Some(dir) => open_folder(dir, "").and(Err(
                    "This file could be run rather than opened, so its folder was opened instead. \
                     Set an editor in Settings → Integrations to open it directly."
                        .into(),
                )),
                None => Err("No editor configured.".into()),
            };
        }
        let mut cmd = Command::new("xdg-open");
        cmd.arg(file);
        spawn(cmd).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err("unsupported platform".into())
    }
}

/// Opens a terminal in `dir`: the configured command first, then the platform's usual ones.
#[expect(
    clippy::disallowed_methods,
    reason = "starts the configured or the platform's terminal, never git"
)]
pub fn open_terminal(dir: &Path, configured: &str) -> Result<(), String> {
    if let Some((program, args)) = split_command(configured.trim()) {
        let mut cmd = Command::new(&program);
        cmd.args(with_path(args, &["%d"], dir, false)?)
            .current_dir(dir);
        return spawn(cmd).map_err(|e| format!("{program}: {e}"));
    }
    #[cfg(target_os = "linux")]
    {
        let candidates: Vec<String> = std::env::var("TERMINAL")
            .ok()
            .into_iter()
            .chain(crate::system_apps::linux_terminals().map(str::to_owned))
            .collect();
        for term in candidates {
            let mut cmd = Command::new(&term);
            cmd.current_dir(dir);
            if spawn(cmd).is_ok() {
                return Ok(());
            }
        }
        Err("No terminal emulator found. Set one in Settings → Integrations.".into())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.args(["-a", "Terminal"]).arg(dir);
        spawn(cmd).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "cmd"]).current_dir(dir);
        spawn(cmd).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = dir;
        Err("unsupported platform".into())
    }
}

/// How long a settings query may take before Canopy gives up on it. PowerShell loading .NET on
/// a cold start is the slowest case.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(6);

/// Asks the operating system whether the user wants reduced motion. Blocks while a helper
/// program answers (up to a few seconds), so call it off the UI thread. `None` when the system
/// does not say.
#[cfg_attr(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    expect(
        clippy::disallowed_methods,
        reason = "asks the platform's settings tools, never git"
    )
)]
pub fn prefers_reduced_motion() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // The desktop portal works across GNOME, KDE and others; older GNOME only has gsettings.
        let mut portal = Command::new("gdbus");
        portal.args([
            "call",
            "--session",
            "--timeout",
            "2",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.ReadOne",
            "org.freedesktop.appearance",
            "reduced-motion",
        ]);
        output_within(portal, QUERY_TIMEOUT)
            .and_then(|out| parse_portal(&out))
            .or_else(|| {
                let mut gsettings = Command::new("gsettings");
                gsettings.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
                output_within(gsettings, QUERY_TIMEOUT).and_then(|out| parse_gsettings(&out))
            })
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("defaults");
        cmd.args(["read", "com.apple.universalaccess", "reduceMotion"]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_defaults(&out))
    }
    #[cfg(target_os = "windows")]
    {
        // "Show animations in Windows" (SPI_GETCLIENTAREAANIMATION), read through .NET so Canopy
        // needs no unsafe system call.
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -AssemblyName PresentationFramework; \
             [System.Windows.SystemParameters]::ClientAreaAnimation",
        ]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_windows(&out))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Asks the operating system whether the user wants reduced transparency (macOS "Reduce
/// transparency", Windows "Transparency effects" off). Blocks while a helper program answers, so
/// call it off the UI thread. `None` when the system does not say; Linux desktops have no
/// standard setting.
#[cfg_attr(
    any(target_os = "macos", target_os = "windows"),
    expect(
        clippy::disallowed_methods,
        reason = "asks the platform's settings tools, never git"
    )
)]
pub fn prefers_reduced_transparency() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("defaults");
        cmd.args(["read", "com.apple.universalaccess", "reduceTransparency"]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_defaults(&out))
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new(registry_tool()?);
        cmd.args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "EnableTransparency",
        ]);
        output_within(cmd, QUERY_TIMEOUT)
            .and_then(|out| parse_reg_dword(&out, "EnableTransparency"))
            .map(|enabled| enabled == 0)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Asks the system whether it is in dark mode. Blocks while a helper program answers, so call it
/// off the UI thread. `None` when the system does not say, and on Windows, where the window
/// toolkit always knows.
#[cfg_attr(
    any(target_os = "linux", target_os = "macos"),
    expect(
        clippy::disallowed_methods,
        reason = "asks the platform's settings tools, never git"
    )
)]
pub fn prefers_dark() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // Set once the portal has answered: gsettings is not asked after that, since its unset
        // default reads as light on a desktop that does not use it.
        static PORTAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let ask = |method: &str| {
            let mut portal = Command::new("gdbus");
            portal.args([
                "call",
                "--session",
                "--timeout",
                "2",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
                "--method",
                method,
                "org.freedesktop.appearance",
                "color-scheme",
            ]);
            output_within(portal, QUERY_TIMEOUT).and_then(|out| parse_portal_scheme(&out))
        };
        // The desktop portal works across GNOME, KDE and others; before 1.17.1 it has only Read.
        // Older GNOME only has gsettings.
        let portal = ask("org.freedesktop.portal.Settings.ReadOne")
            .or_else(|| ask("org.freedesktop.portal.Settings.Read"));
        if portal.is_some() {
            PORTAL.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if portal.is_some() || PORTAL.load(std::sync::atomic::Ordering::Relaxed) {
            return portal;
        }
        let mut gsettings = Command::new("gsettings");
        gsettings.args(["get", "org.gnome.desktop.interface", "color-scheme"]);
        let gnome = std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|names| names.split(':').any(|name| name == "GNOME"));
        output_within(gsettings, QUERY_TIMEOUT).and_then(|out| parse_gsettings_scheme(&out, gnome))
    }
    #[cfg(target_os = "macos")]
    {
        // The key exists only in dark mode, whether chosen or switched to by Auto.
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.args([
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('Foundation'); String(ObjC.unwrap(\
             $.NSUserDefaults.standardUserDefaults.stringForKey('AppleInterfaceStyle')) === 'Dark')",
        ]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_contrast_bool(&out))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Starts a program that prints a line for each of the desktop portal's change notices
/// ([`parse_scheme_notice`] reads them), as [`while_canopy_runs`] runs one. `None` when it cannot
/// start.
#[cfg(target_os = "linux")]
pub fn monitor_dark() -> Option<std::process::Child> {
    while_canopy_runs(&[
        "gdbus",
        "monitor",
        "--session",
        "--dest",
        "org.freedesktop.portal.Desktop",
        "--object-path",
        "/org/freedesktop/portal/desktop",
    ])
}

/// Starts `program` so that it lives no longer than the pipe to the returned process's standard
/// input, which closes when it is dropped and when Canopy ends, killed or not. The returned
/// process is a shell that waits for that. Its output ends when the program does.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "listens to the desktop portal, never git"
)]
pub fn while_canopy_runs(program: &[&str]) -> Option<std::process::Child> {
    let mut cmd = Command::new("sh");
    cmd.args([
        "-c",
        // Ctrl-C in the terminal Canopy was started from reaches the shell too, but not the
        // program, which a shell shields from it: the shell stays to end it.
        "trap '' INT QUIT; \"$@\" & exec >/dev/null; read -r _; kill $! 2>/dev/null; wait",
        "sh",
    ]);
    cmd.args(program);
    for var in crate::askpass::CLIENT_ENV {
        cmd.env_remove(var);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// What a line of [`monitor_dark`]'s output says about dark mode.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemeNotice {
    /// The system is now dark, or light.
    Changed(bool),
    /// The portal is there (now, or again): only a query says what the mode is.
    PortalStarted,
}

/// Reads a line such as `/org/freedesktop/portal/desktop:
/// org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme',
/// <uint32 1>)`, or `The name org.freedesktop.portal.Desktop is owned by :1.5`.
#[cfg(any(target_os = "linux", test))]
pub fn parse_scheme_notice(line: &str) -> Option<SchemeNotice> {
    if line.starts_with("The name org.freedesktop.portal.Desktop is owned by ") {
        return Some(SchemeNotice::PortalStarted);
    }
    let value = line
        .strip_prefix(
            "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged \
             ('org.freedesktop.appearance', 'color-scheme', <",
        )?
        .strip_suffix(">)")?;
    scheme_is_dark(value).map(SchemeNotice::Changed)
}

/// `(<uint32 1>,)`, the portal's answer to `ReadOne` for `color-scheme`, or `(<<uint32 1>>,)`, its
/// answer to `Read`.
#[cfg(any(target_os = "linux", test))]
fn parse_portal_scheme(out: &str) -> Option<bool> {
    let value = out.trim().strip_prefix("(<")?.strip_suffix(">,)")?;
    let inner = value
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'));
    scheme_is_dark(inner.unwrap_or(value))
}

/// The portal's `color-scheme`: 1 prefers dark, 2 prefers light, and 0, no preference, is what
/// GNOME reports for its Light style.
#[cfg(any(target_os = "linux", test))]
fn scheme_is_dark(value: &str) -> Option<bool> {
    match value {
        "uint32 1" => Some(true),
        "uint32 0" | "uint32 2" => Some(false),
        _ => None,
    }
}

/// `'prefer-dark'`, `'prefer-light'` or `'default'` for `color-scheme`. The last is GNOME's Light
/// style, and says nothing on another desktop, where the key is only unset.
#[cfg(any(target_os = "linux", test))]
fn parse_gsettings_scheme(out: &str, gnome: bool) -> Option<bool> {
    match out.trim().trim_matches('\'') {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        "default" if gnome => Some(false),
        _ => None,
    }
}

/// Reads the desktop's high-contrast preference. Call off the UI thread.
#[cfg_attr(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    expect(
        clippy::disallowed_methods,
        reason = "reads the platform's high-contrast setting, never git"
    )
)]
pub fn prefers_high_contrast() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let mut portal = Command::new("gdbus");
        portal.args([
            "call",
            "--session",
            "--timeout",
            "2",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.ReadOne",
            "org.freedesktop.appearance",
            "contrast",
        ]);
        output_within(portal, QUERY_TIMEOUT)
            .and_then(|out| parse_portal_contrast(&out))
            .or_else(|| {
                let mut gsettings = Command::new("gsettings");
                gsettings.args(["get", "org.gnome.desktop.a11y.interface", "high-contrast"]);
                output_within(gsettings, QUERY_TIMEOUT).and_then(|out| parse_contrast_bool(&out))
            })
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.args([
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('AppKit'); var enabled = \
             $.NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast; \
             typeof enabled === 'boolean' ? String(enabled) : ''",
        ]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_contrast_bool(&out))
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new(registry_tool()?);
        cmd.args([
            "query",
            r"HKCU\Control Panel\Accessibility\HighContrast",
            "/v",
            "Flags",
        ]);
        output_within(cmd, QUERY_TIMEOUT).and_then(|out| parse_reg_high_contrast(&out))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_portal_contrast(out: &str) -> Option<bool> {
    match out.trim() {
        "(<uint32 0>,)" => Some(false),
        "(<uint32 1>,)" => Some(true),
        _ => None,
    }
}

/// Windows' `reg.exe` by its full path: it starts without being asked, so no other program of that
/// name may answer.
#[cfg(target_os = "windows")]
pub(crate) fn registry_tool() -> Option<std::path::PathBuf> {
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot")?);
    system
        .is_absolute()
        .then(|| system.join("System32").join("reg.exe"))
}

/// The `Flags` of Windows' `HIGHCONTRAST` structure as `reg query` prints them:
/// `    Flags    REG_SZ    126`. The lowest bit (`HCF_HIGHCONTRASTON`) says it is on.
#[cfg(any(target_os = "windows", test))]
fn parse_reg_high_contrast(out: &str) -> Option<bool> {
    const HCF_HIGHCONTRASTON: u32 = 1;
    out.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        if words.next()? != "Flags" || words.next()? != "REG_SZ" {
            return None;
        }
        let flags: u32 = words.next()?.parse().ok()?;
        Some(flags & HCF_HIGHCONTRASTON != 0)
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn parse_contrast_bool(out: &str) -> Option<bool> {
    match out.trim() {
        "true" | "True" => Some(true),
        "false" | "False" => Some(false),
        _ => None,
    }
}

/// Runs `cmd` and returns its standard output when it exits successfully within `timeout`.
/// A background reader drains the pipe. Both output and exit must finish before the same deadline.
pub fn output_within(mut cmd: Command, timeout: Duration) -> Option<String> {
    const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
    const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

    for var in crate::askpass::CLIENT_ENV {
        cmd.env_remove(var);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let started = Instant::now();
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("query-output".into())
        .spawn(move || {
            let mut out = String::new();
            let read = stdout.take(MAX_OUTPUT + 1).read_to_string(&mut out);
            let _ = tx.send(
                read.ok()
                    .filter(|&count| count as u64 <= MAX_OUTPUT)
                    .map(|_| out),
            );
        });
    if reader.is_ok() {
        let remaining = timeout.saturating_sub(started.elapsed());
        if let Ok(Some(out)) = rx.recv_timeout(remaining) {
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return status.success().then_some(out),
                    Ok(None) => {}
                    Err(_) => break,
                }
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(EXIT_POLL_INTERVAL));
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    tracing::debug!("system settings query did not complete within its limits");
    None
}

/// `(<uint32 1>,)` from the portal: 1 asks for reduced motion.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux query and the tests read this answer"
    )
)]
fn parse_portal(out: &str) -> Option<bool> {
    let value = out
        .trim()
        .trim_start_matches("(<")
        .trim_end_matches(">,)")
        .trim_start_matches("uint32")
        .trim();
    match value {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// `true` or `false` for `enable-animations`; disabled animations mean reduced motion.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux query and the tests read this answer"
    )
)]
fn parse_gsettings(out: &str) -> Option<bool> {
    match out.trim() {
        "true" => Some(false),
        "false" => Some(true),
        _ => None,
    }
}

/// `1` or `0` from `defaults read`.
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(
        dead_code,
        reason = "only the macOS query and the tests read this answer"
    )
)]
fn parse_defaults(out: &str) -> Option<bool> {
    match out.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// `True` or `False` for client-area animation; animations off mean reduced motion.
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(
        dead_code,
        reason = "only the Windows query and the tests read this answer"
    )
)]
fn parse_windows(out: &str) -> Option<bool> {
    match out.trim().to_ascii_lowercase().as_str() {
        "true" => Some(false),
        "false" => Some(true),
        _ => None,
    }
}

/// The value of `name` in `reg query` output: `    EnableTransparency    REG_DWORD    0x1`.
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(
        dead_code,
        reason = "only the Windows query and the tests read this answer"
    )
)]
fn parse_reg_dword(out: &str, name: &str) -> Option<u32> {
    out.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        if words.next()? != name || words.next()? != "REG_DWORD" {
            return None;
        }
        let value = words.next()?;
        u32::from_str_radix(value.strip_prefix("0x")?, 16).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_parsers_only_accept_the_platform_values() {
        assert_eq!(parse_portal_contrast("(<uint32 0>,)"), Some(false));
        assert_eq!(parse_portal_contrast("(<uint32 1>,)\n"), Some(true));
        assert_eq!(parse_portal_contrast("(<uint32 2>,)"), None);
        assert_eq!(parse_portal_contrast("(<int32 1>,)"), None);
        assert_eq!(parse_portal_contrast("(<uint32 1>,) extra"), None);
        assert_eq!(parse_contrast_bool("true\n"), Some(true));
        assert_eq!(parse_contrast_bool("False\r\n"), Some(false));
        assert_eq!(parse_contrast_bool("1"), None);
        assert_eq!(parse_contrast_bool("true\nfalse"), None);
        assert_eq!(parse_contrast_bool(""), None);
        let flags = |value: &str| {
            parse_reg_high_contrast(&format!(
                "\r\nHKEY_CURRENT_USER\\Control Panel\\Accessibility\\HighContrast\r\n    \
                 Flags    REG_SZ    {value}\r\n\r\n"
            ))
        };
        assert_eq!(flags("126"), Some(false));
        assert_eq!(flags("127"), Some(true));
        assert_eq!(flags("on"), None);
        assert_eq!(parse_reg_high_contrast(""), None);
    }

    /// Every Windows user profile has the setting, so its query must answer.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_says_whether_high_contrast_is_on() {
        assert!(prefers_high_contrast().is_some());
    }

    #[test]
    fn only_web_addresses_open_in_the_browser() {
        assert!(web_address("https://github.com/o/r/pull/1"));
        assert!(web_address("HTTPS://gitlab.com/o/r"));
        assert!(web_address("http://gitlab.internal/group/repo"));
        assert!(!web_address("https://"));
        assert!(!web_address("file:///etc/passwd"));
        assert!(!web_address("/home/someone/run.sh"));
        assert!(!web_address("C:\\Windows\\evil.cmd"));
        assert!(!web_address("javascript:alert(1)"));
        assert!(!web_address("vscode://open?x"));
        assert!(!web_address(" https://github.com/o/r"));
        assert!(!web_address("ssh://git@github.com/o/r.git"));
        assert!(!web_address("https://github.com/\u{7f}"));
        assert!(!web_address("--help"));
        assert!(!web_address("https://a\nb"));
    }

    #[test]
    fn a_page_reaches_the_systems_opener_as_one_argument() {
        let url = "https://gitlab.example.com:8443/team/demo/-/tree/fix%2Fa?x=1&y=%20#notes";
        let cmd = url_opener(url);
        let args: Vec<_> = cmd.get_args().collect();
        #[cfg(target_os = "linux")]
        let (program, expected) = ("xdg-open", vec![url]);
        #[cfg(target_os = "macos")]
        let (program, expected) = ("open", vec![url]);
        #[cfg(target_os = "windows")]
        let (program, expected) = ("rundll32", vec!["url.dll,FileProtocolHandler", url]);
        assert_eq!(cmd.get_program(), program);
        assert_eq!(args, expected);
    }

    #[test]
    fn system_answers_are_read() {
        assert_eq!(parse_portal("(<uint32 1>,)\n"), Some(true));
        assert_eq!(parse_portal("(<uint32 0>,)"), Some(false));
        assert_eq!(parse_portal("Error: no such key"), None);
        assert_eq!(parse_gsettings("false\n"), Some(true));
        assert_eq!(parse_gsettings("true"), Some(false));
        assert_eq!(parse_defaults("1\n"), Some(true));
        assert_eq!(
            parse_defaults("The domain/default pair does not exist"),
            None
        );
        assert_eq!(parse_windows("False\r\n"), Some(true));
        assert_eq!(parse_windows("True"), Some(false));
        let reg = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\r\n    EnableTransparency    REG_DWORD    0x0\r\n\r\n";
        assert_eq!(parse_reg_dword(reg, "EnableTransparency"), Some(0));
        assert_eq!(
            parse_reg_dword(
                "    EnableTransparency    REG_DWORD    0x1",
                "EnableTransparency"
            ),
            Some(1)
        );
        assert_eq!(
            parse_reg_dword(
                "    EnableTransparency    REG_SZ    yes",
                "EnableTransparency"
            ),
            None
        );
        assert_eq!(
            parse_reg_dword(
                "ERROR: The system was unable to find the specified registry key",
                "EnableTransparency"
            ),
            None
        );
    }

    #[test]
    fn the_desktop_colour_scheme_answers_are_read() {
        assert_eq!(parse_portal_scheme("(<uint32 1>,)\n"), Some(true));
        assert_eq!(parse_portal_scheme("(<uint32 2>,)"), Some(false));
        assert_eq!(parse_portal_scheme("(<<uint32 1>>,)\n"), Some(true));
        assert_eq!(parse_portal_scheme("(<<uint32 2>,)"), None);
        // GNOME's Light style reports no preference.
        assert_eq!(parse_portal_scheme("(<uint32 0>,)"), Some(false));
        assert_eq!(parse_portal_scheme("Error: no such key"), None);
        assert_eq!(parse_gsettings_scheme("'prefer-dark'\n", true), Some(true));
        assert_eq!(parse_gsettings_scheme("'prefer-light'", true), Some(false));
        assert_eq!(parse_gsettings_scheme("'default'", true), Some(false));
        assert_eq!(parse_gsettings_scheme("No such key", true), None);
        assert_eq!(parse_gsettings_scheme("'default'", false), None);
        assert_eq!(parse_gsettings_scheme("'prefer-dark'", false), Some(true));
    }

    #[test]
    fn the_desktop_change_notices_are_read() {
        let changed = |rest: &str| {
            parse_scheme_notice(&format!(
                "/org/freedesktop/portal/desktop: \
                 org.freedesktop.portal.Settings.SettingChanged ({rest})"
            ))
        };
        let scheme = |value: &str| {
            changed(&format!(
                "'org.freedesktop.appearance', 'color-scheme', <{value}>"
            ))
        };
        assert_eq!(scheme("uint32 1"), Some(SchemeNotice::Changed(true)));
        assert_eq!(scheme("uint32 2"), Some(SchemeNotice::Changed(false)));
        assert_eq!(scheme("uint32 0"), Some(SchemeNotice::Changed(false)));
        assert_eq!(scheme("uint32 7"), None);
        assert_eq!(
            changed("'org.freedesktop.appearance', 'contrast', <uint32 1>"),
            None
        );
        assert_eq!(
            changed("'org.gnome.desktop.interface', 'color-scheme', <'prefer-dark'>"),
            None
        );
        assert_eq!(
            parse_scheme_notice("The name org.freedesktop.portal.Desktop is owned by :1.5"),
            Some(SchemeNotice::PortalStarted)
        );
        assert_eq!(
            parse_scheme_notice("The name org.freedesktop.portal.Desktop does not have an owner"),
            None
        );
    }

    /// macOS answers with or without the key, which exists only in dark mode.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_says_whether_it_is_dark() {
        assert!(prefers_dark().is_some());
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test runs sh to stand in for a settings tool"
    )]
    fn slow_or_failing_queries_give_up() {
        let mut ok = Command::new("sh");
        ok.args(["-c", "echo hello"]);
        assert_eq!(
            output_within(ok, Duration::from_secs(5)).as_deref(),
            Some("hello\n")
        );

        let mut fails = Command::new("sh");
        fails.args(["-c", "echo partial; exit 3"]);
        assert_eq!(output_within(fails, Duration::from_secs(5)), None);

        let started = Instant::now();
        let mut slow = Command::new("sh");
        slow.args(["-c", "sleep 30"]);
        assert_eq!(output_within(slow, Duration::from_millis(200)), None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the slow query was not killed"
        );

        let started = Instant::now();
        let mut closes_output_first = Command::new("sh");
        closes_output_first.args(["-c", "exec 1>&-; exec sleep 2"]);
        assert_eq!(
            output_within(closes_output_first, Duration::from_millis(200)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(1));

        // Lots of output must not stall the program on a full pipe.
        let mut chatty = Command::new("sh");
        chatty.args(["-c", "yes canopy | head -c 1000000"]);
        let out = output_within(chatty, Duration::from_secs(10));
        assert_eq!(out.map(|o| o.len()), Some(1_000_000));
    }

    #[test]
    fn configured_commands_split_into_program_and_arguments() {
        assert_eq!(
            split_command("code --wait"),
            Some(("code".into(), vec!["--wait".into()]))
        );
        assert_eq!(split_command("   "), None);
        // Quotes keep a path with spaces together; backslashes stay as they are.
        assert_eq!(
            split_command(r#""C:\Program Files\Zed\zed.exe" --new 'a "b"' %f"#),
            Some((
                r"C:\Program Files\Zed\zed.exe".into(),
                vec!["--new".into(), "a \"b\"".into(), "%f".into()]
            ))
        );
        assert_eq!(split_command("\"\" x"), None, "an empty program");
        for word in ["plain", "with space", "say \"hi\"", ""] {
            let line = format!("prog {}", quote(word));
            assert_eq!(split_command(&line).unwrap().1, [word], "{line}");
        }
        assert_eq!(program_name("/usr/bin/code"), "code");
        assert_eq!(program_name(r"C:\Apps\Code.EXE"), "code");
    }

    #[test]
    fn escaped_percent_sequences_are_not_file_placeholders() {
        let file = Path::new("/repo/real file.rs");
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            with_path(args(&["--label", "%%f"]), &["%f", "%F"], file, true).unwrap(),
            ["--label", "%f", "/repo/real file.rs"]
        );
        assert_eq!(
            with_path(args(&["--file=%%f"]), &["%f", "%F"], file, true).unwrap(),
            ["--file=%f", "/repo/real file.rs"]
        );
        let bad = with_path(args(&["--file=%%%f"]), &["%f"], file, true).unwrap_err();
        assert!(bad.contains("word of its own"), "{bad}");
    }

    #[test]
    fn the_path_goes_where_its_placeholder_is_or_at_the_end() {
        let file = Path::new("/repo/src/a b.rs");
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            with_path(args(&["--goto", "%f"]), &["%f", "%F"], file, true).unwrap(),
            ["--goto", "/repo/src/a b.rs"]
        );
        assert_eq!(
            with_path(args(&["--wait"]), &["%f"], file, true).unwrap(),
            ["--wait", "/repo/src/a b.rs"]
        );
        assert_eq!(
            with_path(args(&["--cwd"]), &["%d"], file, false).unwrap(),
            ["--cwd"],
            "a terminal runs in the folder instead"
        );
    }

    #[test]
    fn a_path_never_lands_inside_a_larger_word() {
        // A shell would run the file name's `$(...)` if the name were spliced into its program.
        let file = Path::new("/repo/$(printf CANOPY_INJECTED).rs");
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        for words in [
            &["-c", "printf '%s\\n' \"%f\""][..],
            &["--goto", "%f:1"],
            &["--file=%F"],
        ] {
            let refused = with_path(args(words), &["%f", "%F"], file, true).unwrap_err();
            assert!(refused.contains("a word of its own"), "{refused}");
        }
        let refused = with_path(args(&["--cwd=%d"]), &["%d"], file, false).unwrap_err();
        assert!(refused.contains("%d"), "{refused}");
        // As a word of its own, the name is one argument, passed on exactly as it is.
        let out = with_path(
            args(&["-c", "printf '%s' \"$1\"", "sh", "%f"]),
            &["%f"],
            file,
            true,
        )
        .unwrap();
        assert_eq!(out.last().map(OsString::as_os_str), Some(file.as_os_str()));
    }

    #[test]
    fn quoting_round_trips_every_word() {
        for word in [
            "a' --wait \"",
            "x' y\" z",
            "'starts",
            "\"starts",
            "it's",
            "\"\"",
            "''",
            "a\"\"b c",
        ] {
            let line = format!("prog {}", quote(word));
            assert_eq!(split_command(&line).unwrap().1, [word], "{line}");
        }
        // An apostrophe inside a word, as in a saved path, is an ordinary character.
        assert_eq!(
            split_command("/home/o'brien/bin/code --wait %f"),
            Some((
                "/home/o'brien/bin/code".into(),
                vec!["--wait".into(), "%f".into()]
            ))
        );
    }

    #[test]
    fn files_that_could_run_are_recognised() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let text = dir.path().join("notes.md");
        std::fs::write(&text, "x")?;
        assert!(!launchable(&text));
        assert!(launchable(&dir.path().join("app.desktop")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.path().join("setup");
            std::fs::write(&script, "#!/bin/sh")?;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
            assert!(launchable(&script));
        }
        Ok(())
    }
}
