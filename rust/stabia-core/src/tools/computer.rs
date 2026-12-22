//! The desktop, after Kodinn's `ComputerControl`: Windows through PowerShell and the system's own
//! libraries, macOS with `screencapture`, `osascript` and `cliclick`, Linux (X11) with `xdotool`
//! and `scrot`, `grim` or ImageMagick.

use std::path::{Path, PathBuf};

use super::ops::run_program;

pub fn supported() -> bool {
    cfg!(any(windows, target_os = "macos", target_os = "linux"))
}

fn point(text: &str) -> Result<(i32, i32), String> {
    let mut parts = text.split_whitespace();
    let mut next = || parts.next().and_then(|p| p.parse::<i32>().ok()).ok_or("coordinates are 'X Y'".to_string());
    Ok((next()?, next()?))
}

/// `ctrl+shift+t` as the modifiers and the key.
fn chord(text: &str) -> Result<(Vec<String>, String), String> {
    let mut parts: Vec<String> = text.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
    let key = parts.pop().ok_or("key needs a chord")?;
    if parts.iter().chain([&key]).any(|p| !p.chars().all(char::is_alphanumeric)) {
        return Err("a chord is names joined by +".into());
    }
    Ok((parts, key))
}

#[cfg(windows)]
const PRELUDE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,int d,int e);
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'
[void][W.U]::SetProcessDPIAware()
"#;

#[cfg(windows)]
async fn powershell(script: &str, root: &Path) -> Result<String, String> {
    let args = ["-NoProfile", "-NonInteractive", "-Command", &format!("$ErrorActionPreference='Stop'\n{PRELUDE}\n{script}")]
        .map(String::from);
    run_program("powershell.exe", &args, root).await
}

/// Text inside a single-quoted PowerShell string.
#[cfg(windows)]
fn literal(text: &str) -> String {
    text.replace(['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'], "''")
}

/// What `SendKeys` wants for typed text.
#[cfg(windows)]
fn typed(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '+' | '^' | '%' | '~' | '(' | ')' | '{' | '}' | '[' | ']' => format!("{{{c}}}"),
            '\n' => "{ENTER}".into(),
            '\t' => "{TAB}".into(),
            '\r' => String::new(),
            c => c.to_string(),
        })
        .collect()
}

#[cfg(windows)]
async fn act(action: &str, args: &str, shot: &Path, root: &Path) -> Result<String, String> {
    let click = |button: &str, times: usize| {
        let (down, up) = match button {
            "right" => (8, 16),
            "middle" => (32, 64),
            _ => (2, 4),
        };
        format!("[W.U]::mouse_event({down},0,0,0,0); [W.U]::mouse_event({up},0,0,0,0); ").repeat(times)
    };
    let script = match action {
        "screenshot" => format!(
            "$b=[System.Windows.Forms.SystemInformation]::VirtualScreen; $i=New-Object System.Drawing.Bitmap $b.Width,$b.Height; \
             $g=[System.Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); \
             $i.Save('{}'); \"$($b.Width)x$($b.Height)\"",
            literal(&shot.display().to_string())
        ),
        "cursor" => "$p=[System.Windows.Forms.Cursor]::Position; \"$($p.X) $($p.Y)\"".into(),
        "move" => {
            let (x, y) = point(args)?;
            format!("[void][W.U]::SetCursorPos({x},{y})")
        }
        "click" | "double" => {
            let button = ["right", "middle"].into_iter().find(|b| args.contains(b)).unwrap_or("left");
            let place = point(args).map(|(x, y)| format!("[void][W.U]::SetCursorPos({x},{y}); ")).unwrap_or_default();
            format!("{place}{}", click(button, if action == "double" { 2 } else { 1 }))
        }
        "type" => format!("[System.Windows.Forms.SendKeys]::SendWait('{}')", literal(&typed(args))),
        "key" => {
            let (modifiers, key) = chord(args)?;
            let prefix: String = modifiers
                .iter()
                .map(|m| match m.as_str() {
                    "ctrl" | "control" => Ok("^"),
                    "alt" => Ok("%"),
                    "shift" => Ok("+"),
                    other => Err(format!("'{other}' cannot be held here")),
                })
                .collect::<Result<_, _>>()?;
            let key = match key.as_str() {
                "enter" | "tab" | "esc" | "home" | "end" | "delete" | "up" | "down" | "left" | "right" | "backspace" => {
                    format!("{{{}}}", key.to_uppercase())
                }
                "pageup" => "{PGUP}".into(),
                "pagedown" => "{PGDN}".into(),
                "space" => " ".into(),
                k if k.len() == 1 || (k.starts_with('f') && k[1..].parse::<u8>().is_ok()) => {
                    if k.len() == 1 { k.to_string() } else { format!("{{{}}}", k.to_uppercase()) }
                }
                other => return Err(format!("unknown key '{other}'")),
            };
            format!("[System.Windows.Forms.SendKeys]::SendWait('{prefix}{key}')")
        }
        "scroll" => {
            let notches: i32 = args.trim().parse().map_err(|_| "scroll takes a number")?;
            format!("[W.U]::mouse_event(0x800,0,0,{},0)", notches.clamp(-50, 50) * 120)
        }
        _ => return Err("unknown action".into()),
    };
    powershell(&script, root).await
}

#[cfg(target_os = "linux")]
async fn act(action: &str, args: &str, shot: &Path, root: &Path) -> Result<String, String> {
    let xdo = |list: Vec<String>| async move { run_program("xdotool", &list, root).await };
    let words = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match action {
        "screenshot" => {
            let file = shot.display().to_string();
            for (program, list) in [("grim", vec![file.clone()]), ("scrot", vec![file.clone()]), ("import", words(&["-window", "root", &file]))] {
                if run_program(program, &list, root).await.is_ok() {
                    return Ok(String::new());
                }
            }
            Err("no screenshot program: install grim, scrot or ImageMagick".into())
        }
        "cursor" => xdo(words(&["getmouselocation"])).await,
        "move" => {
            let (x, y) = point(args)?;
            xdo(words(&["mousemove", &x.to_string(), &y.to_string()])).await
        }
        "click" | "double" => {
            let button = if args.contains("right") { "3" } else if args.contains("middle") { "2" } else { "1" };
            if let Ok((x, y)) = point(args) {
                xdo(words(&["mousemove", &x.to_string(), &y.to_string()])).await?;
            }
            let times = if action == "double" { "2" } else { "1" };
            xdo(words(&["click", "--repeat", times, button])).await
        }
        "type" => xdo(words(&["type", "--", args])).await,
        "key" => {
            let (mut parts, key) = chord(args)?;
            let key = match key.as_str() {
                "enter" => "Return".into(),
                "esc" => "Escape".into(),
                "tab" => "Tab".into(),
                "backspace" => "BackSpace".into(),
                _ => key,
            };
            parts.push(key);
            xdo(words(&["key", "--", &parts.join("+")])).await
        }
        "scroll" => {
            let notches: i32 = args.trim().parse().map_err(|_| "scroll takes a number")?;
            let button = if notches > 0 { "4" } else { "5" };
            xdo(words(&["click", "--repeat", &notches.unsigned_abs().min(50).to_string(), button])).await
        }
        _ => Err("unknown action".into()),
    }
}

#[cfg(target_os = "macos")]
async fn act(action: &str, args: &str, shot: &Path, root: &Path) -> Result<String, String> {
    let words = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let click = |list: Vec<String>| async move { run_program("cliclick", &list, root).await };
    match action {
        "screenshot" => run_program("screencapture", &words(&["-x", "-t", "png", &shot.display().to_string()]), root).await,
        "cursor" => click(words(&["p"])).await,
        "move" | "click" | "double" => {
            let at = point(args).map(|(x, y)| format!("{x},{y}")).unwrap_or_else(|_| ".".into());
            let verb = match action {
                "move" => "m",
                "double" => "dc",
                _ if args.contains("right") => "rc",
                _ => "c",
            };
            click(vec![format!("{verb}:{at}")]).await
        }
        "type" => click(vec![format!("t:{args}")]).await,
        "key" => {
            let (modifiers, key) = chord(args)?;
            let using: Vec<String> = modifiers
                .iter()
                .map(|m| match m.as_str() {
                    "ctrl" | "control" => "control down",
                    "alt" | "option" => "option down",
                    "shift" => "shift down",
                    _ => "command down",
                }
                .to_string())
                .collect();
            let held = if using.is_empty() { String::new() } else { format!(" using {{{}}}", using.join(", ")) };
            let stroke = match key.as_str() {
                "enter" => "key code 36".into(),
                "tab" => "key code 48".into(),
                "esc" => "key code 53".into(),
                k if k.len() == 1 => format!("keystroke \"{k}\""),
                other => return Err(format!("unknown key '{other}'")),
            };
            let script = format!("tell application \"System Events\" to {stroke}{held}");
            run_program("osascript", &words(&["-e", &script]), root).await
        }
        _ => Err("this action needs cliclick and is not available for scrolling".into()),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
async fn act(_: &str, _: &str, _: &Path, _: &Path) -> Result<String, String> {
    Err("computer control is not available on this system".into())
}

pub async fn call(action: &str, args: &str, root: &Path) -> Result<String, String> {
    let folder = root.join(".stabia").join("screenshots");
    let shot: PathBuf = folder.join(format!("desktop-{}.png", chrono::Utc::now().timestamp_millis()));
    if action == "screenshot" {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    }
    let said = act(action.trim(), args, &shot, root).await?;
    Ok(match action {
        "screenshot" => format!("screenshot: {} {said}", shot.display()),
        _ if said.is_empty() => "done".into(),
        _ => said,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn coordinates_and_chords_are_checked() {
        assert_eq!(super::point("10 20 right").unwrap(), (10, 20));
        assert!(super::point("x").is_err());
        assert_eq!(super::chord("Ctrl+Shift+T").unwrap(), (vec!["ctrl".into(), "shift".into()], "t".into()));
        assert!(super::chord("a;rm").is_err());
    }
}
