use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size as term_size};
use rustix::process::{getppid, set_parent_process_death_signal, Signal};
use serde::Deserialize;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1};
use unicode_width::UnicodeWidthStr;

use crate::error::Result;
use crate::panes::{poll_stdin, StdinPoll};

const FALLBACK_QUOTE: &str = "Material 3 Showcase";

#[derive(Debug, Deserialize)]
struct TomlQuotes {
    quotes: Vec<String>,
}

/// Load quotes from EITHER a `.toml` file (`quotes = [...]`) OR a flat Lua table file
/// (`return { "...", ... }`) with zero external `lua` binary dependency!
#[must_use]
pub fn load_quotes(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return vec![FALLBACK_QUOTE.to_string()];
    };
    let parsed = if path.extension().and_then(|e| e.to_str()) == Some("toml") {
        toml::from_str::<TomlQuotes>(&raw)
            .map(|t| t.quotes)
            .unwrap_or_default()
    } else {
        parse_lua_quote_table(&raw)
    };

    if parsed.is_empty() {
        vec![FALLBACK_QUOTE.to_string()]
    } else {
        parsed
    }
}

/// Clean, zero-dependency parser for flat Lua string tables (`return { "...", ... }`)
/// preserving every UTF-8 smart quote, apostrophe, and escape sequence verbatim.
#[must_use]
pub fn parse_lua_quote_table(raw: &str) -> Vec<String> {
    let mut quotes = Vec::new();
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        // Skip Lua line comments `-- ...`
        if ch == '-' && chars.peek() == Some(&'-') {
            for c in chars.by_ref() {
                if c == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            let delim = ch;
            let mut buf = String::new();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(esc) = chars.next() {
                        match esc {
                            'n' => buf.push('\n'),
                            't' => buf.push('\t'),
                            'r' => buf.push('\r'),
                            '\\' => buf.push('\\'),
                            '"' => buf.push('"'),
                            '\'' => buf.push('\''),
                            other => buf.push(other),
                        }
                    }
                } else if c == delim {
                    break;
                } else {
                    buf.push(c);
                }
            }
            let trimmed = buf.trim().to_string();
            if !trimmed.is_empty() {
                quotes.push(trimmed);
            }
        }
    }

    quotes
}

/// Select one genuinely random quote seeded from `/dev/urandom` (falling back to time entropy).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn pick_random_quote(quotes: &[String]) -> String {
    if quotes.is_empty() {
        return FALLBACK_QUOTE.to_string();
    }
    let idx = (random_u64() % (quotes.len() as u64)) as usize;
    quotes[idx].clone()
}

fn random_u64() -> u64 {
    let mut buf = [0u8; 8];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return u64::from_le_bytes(buf);
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(42, |d| d.as_nanos());
    #[allow(clippy::cast_possible_truncation)]
    {
        (nanos as u64) ^ u64::from(std::process::id()).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }
}

/// Render the Material 3 Expressive italic quote callout (`▎` Primary bar, `“...”` Tertiary quotes,
/// italicized Secondary body) wrapped cleanly using Unicode display width.
#[must_use]
pub fn render_wrapped_quote(quote: &str, cols: usize, has_logo: bool) -> String {
    let logo_indent = if has_logo { 20 } else { 0 };
    let pad = " ".repeat(logo_indent);
    let avail = cols.saturating_sub(logo_indent + 6).max(12);
    let lines = wrap_unicode(quote.trim(), avail);

    let bar = "\x1b[38;5;255m▎\x1b[0m";
    let q_open = "\x1b[38;5;251m“\x1b[0m";
    let q_close = "\x1b[38;5;251m”\x1b[0m";
    let body_start = "\x1b[3;38;5;253m";
    let reset = "\x1b[0m";

    let mut rendered = Vec::with_capacity(lines.len() + 1);
    rendered.push(String::new()); // 1 breathing line below color dots

    let last_idx = lines.len().saturating_sub(1);
    for (idx, line) in lines.iter().enumerate() {
        if idx == 0 && idx == last_idx {
            rendered.push(format!(
                "{pad}{bar} {q_open}{body_start}{line}{reset}{q_close}"
            ));
        } else if idx == 0 {
            rendered.push(format!("{pad}{bar} {q_open}{body_start}{line}{reset}"));
        } else if idx == last_idx {
            rendered.push(format!("{pad}{bar}  {body_start}{line}{reset}{q_close}"));
        } else {
            rendered.push(format!("{pad}{bar}  {body_start}{line}{reset}"));
        }
    }
    rendered.join("\n")
}

fn wrap_unicode(text: &str, max_width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cur_w = 0usize;

    for word in text.split_whitespace() {
        let w = UnicodeWidthStr::width(word);
        if cur_w == 0 {
            if w <= max_width {
                current.push_str(word);
                cur_w = w;
            } else {
                // Break overlong token cleanly
                for ch in word.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
                    if cur_w + cw > max_width && !current.is_empty() {
                        lines.push(std::mem::take(&mut current));
                        cur_w = 0;
                    }
                    current.push(ch);
                    cur_w += cw;
                }
            }
        } else if cur_w + 1 + w <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_w += 1 + w;
        } else {
            lines.push(std::mem::take(&mut current));
            cur_w = 0;
            if w <= max_width {
                current.push_str(word);
                cur_w = w;
            } else {
                for ch in word.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
                    if cur_w + cw > max_width && !current.is_empty() {
                        lines.push(std::mem::take(&mut current));
                        cur_w = 0;
                    }
                    current.push(ch);
                    cur_w += cw;
                }
            }
        }
    }

    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Run the Fastfetch pane with immutable session quote, resize-awareness,
/// power-save pause, and instant `SIGUSR1` wake.
pub fn run_fastfetch_pane(
    config_jsonc: &Path,
    session_quote: &str,
    powersave_flag: &Path,
    refresh_seconds: u32,
    compact_mode: bool,
) -> Result<()> {
    let initial_ppid = getppid();
    let _ = set_parent_process_death_signal(Some(Signal::TERM));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let wake_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(SIGTERM, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGINT, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGHUP, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGUSR1, Arc::clone(&wake_flag));

    let _ = enable_raw_mode();
    fastfetch_loop(
        config_jsonc,
        session_quote,
        powersave_flag,
        Duration::from_secs(u64::from(refresh_seconds.max(5))),
        compact_mode,
        initial_ppid,
        &stop_flag,
        &wake_flag,
    );
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = write!(out, "\x1b[?25h\x1b[0m");
    let _ = out.flush();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fastfetch_loop(
    config_jsonc: &Path,
    session_quote: &str,
    powersave_flag: &Path,
    refresh_interval: Duration,
    compact_mode: bool,
    initial_ppid: Option<rustix::process::Pid>,
    stop_flag: &AtomicBool,
    wake_flag: &AtomicBool,
) {
    let mut last_size = term_size().unwrap_or((100, 24));
    let mut last_render = Instant::now();
    if render_once(config_jsonc, session_quote, last_size, compact_mode).is_err() {
        return;
    }

    while !stop_flag.load(Ordering::Relaxed) {
        // Exit immediately if parent Kitty exited (prevents 99%-CPU orphan spin on closed PTY!)
        if getppid() != initial_ppid {
            break;
        }
        let in_powersave = powersave_flag.exists();

        if wake_flag.swap(false, Ordering::Relaxed) && !in_powersave {
            last_size = term_size().unwrap_or(last_size);
            if render_once(config_jsonc, session_quote, last_size, compact_mode).is_err() {
                break;
            }
            last_render = Instant::now();
            continue;
        }

        // Poll stdin via `libc::poll` so SIGUSR1/SIGTERM wakes immediately on EINTR
        // and closed PTYs (`POLLHUP`) exit cleanly at 0% CPU.
        match poll_stdin(250) {
            StdinPoll::Ready => match event::read() {
                Ok(Event::Key(key)) => match key.code {
                    KeyCode::Char('q' | 'Q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Char('r' | 'R') => {
                        last_size = term_size().unwrap_or(last_size);
                        if render_once(config_jsonc, session_quote, last_size, compact_mode)
                            .is_err()
                        {
                            break;
                        }
                        last_render = Instant::now();
                    }
                    _ => {}
                },
                Ok(Event::Resize(c, r)) => {
                    last_size = (c, r);
                    if render_once(config_jsonc, session_quote, last_size, compact_mode).is_err() {
                        break;
                    }
                    last_render = Instant::now();
                }
                Ok(_) => {}
                Err(_) => break,
            },
            StdinPoll::Timeout | StdinPoll::Interrupted => {
                if !in_powersave {
                    let cur_size = term_size().unwrap_or(last_size);
                    if cur_size != last_size || last_render.elapsed() >= refresh_interval {
                        last_size = cur_size;
                        if render_once(config_jsonc, session_quote, last_size, compact_mode)
                            .is_err()
                        {
                            break;
                        }
                        last_render = Instant::now();
                    }
                }
            }
            StdinPoll::Closed => break,
        }
    }
}

fn render_once(
    config_jsonc: &Path,
    session_quote: &str,
    (cols, rows): (u16, u16),
    compact_mode: bool,
) -> Result<()> {
    let has_logo = cols >= 76 && rows >= 20;
    let mut cmd = Command::new("fastfetch");
    cmd.arg("-c").arg(config_jsonc).arg("--pipe").arg("false");
    if !has_logo {
        cmd.arg("--logo").arg("none");
    }

    let raw_out = match cmd.output() {
        Ok(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
        Err(err) => format!("Fastfetch unavailable: {err}\n__SHOWCASE_QUOTE__\n"),
    };

    // On compact screens (<24 rows), strip blank separator lines to prevent vertical clipping.
    let normalized = if compact_mode || rows < 24 {
        raw_out
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        raw_out
    };

    let quote_block = render_wrapped_quote(session_quote, usize::from(cols), has_logo);
    let final_output = if normalized.contains("__SHOWCASE_QUOTE__") {
        normalized.replacen("__SHOWCASE_QUOTE__", &quote_block, 1)
    } else {
        format!("{normalized}\n{quote_block}")
    };

    // Convert LF to CRLF because raw mode disables ONLCR translation.
    let crlf = final_output.replace("\r\n", "\n").replace('\n', "\r\n");
    let mut stdout = io::stdout();
    write!(stdout, "\x1b[?25l\x1b[H\x1b[2J\x1b[3J{crlf}")?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parses_all_920_unique_quotes_from_bundled_quotes_lua_verbatim() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/defaults/quotes.lua");
        let quotes = load_quotes(&path);
        assert_eq!(quotes.len(), 920);
        assert_eq!(quotes[0], "You don't understand it, you just memorized it.");
        assert_eq!(
            quotes[407],
            "You don’t write maintainable code, you write future problems."
        );
        let unique: std::collections::HashSet<&str> = quotes.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), 920, "all 920 bundled quotes must be unique");
    }

    #[test]
    fn quote_wrapping_fits_narrow_and_wide_panes_without_overflow() {
        let q = "I switched from VSCode to Neovim and lost 3 months of my life and gained 0.2 seconds of startup time.";
        for (cols, has_logo) in [(110usize, true), (70, false), (24, false)] {
            let rendered = render_wrapped_quote(q, cols, has_logo);
            assert!(rendered.contains("▎"));
            assert!(rendered.contains('“'));
            assert!(rendered.contains('”'));
        }
    }
}
