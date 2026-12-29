use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, Timelike};
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Terminal;
use rustix::process::{getppid, set_parent_process_death_signal, Signal};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1};

use crate::error::Result;
use crate::panes::{poll_stdin, StdinPoll};

const DIGITS_LG: [[&str; 7]; 10] = [
    [
        " ██████ ",
        "██    ██",
        "██    ██",
        "██    ██",
        "██    ██",
        "██    ██",
        " ██████ ",
    ],
    [
        "   ███  ",
        " █████  ",
        "   ███  ",
        "   ███  ",
        "   ███  ",
        "   ███  ",
        " ██████ ",
    ],
    [
        " ██████ ",
        "██    ██",
        "      ██",
        "  █████ ",
        " ██     ",
        "██      ",
        "████████",
    ],
    [
        " ██████ ",
        "██    ██",
        "      ██",
        "  █████ ",
        "      ██",
        "██    ██",
        " ██████ ",
    ],
    [
        "██    ██",
        "██    ██",
        "██    ██",
        "████████",
        "      ██",
        "      ██",
        "      ██",
    ],
    [
        "████████",
        "██      ",
        "███████ ",
        "      ██",
        "      ██",
        "██    ██",
        " ██████ ",
    ],
    [
        " ██████ ",
        "██      ",
        "███████ ",
        "██    ██",
        "██    ██",
        "██    ██",
        " ██████ ",
    ],
    [
        "████████",
        "      ██",
        "     ██ ",
        "    ██  ",
        "   ██   ",
        "   ██   ",
        "   ██   ",
    ],
    [
        " ██████ ",
        "██    ██",
        "██    ██",
        " ██████ ",
        "██    ██",
        "██    ██",
        " ██████ ",
    ],
    [
        " ██████ ",
        "██    ██",
        "██    ██",
        " ███████",
        "      ██",
        "      ██",
        " ██████ ",
    ],
];

const DIGITS_SM: [[&str; 5]; 10] = [
    [" ███ ", "█   █", "█   █", "█   █", " ███ "],
    ["  ██ ", " ███ ", "  ██ ", "  ██ ", " ████"],
    [" ███ ", "█   █", "  ██ ", " █   ", "█████"],
    [" ███ ", "█   █", "  ██ ", "█   █", " ███ "],
    ["█   █", "█   █", "█████", "    █", "    █"],
    ["█████", "█    ", "████ ", "    █", "████ "],
    [" ███ ", "█    ", "████ ", "█   █", " ███ "],
    ["█████", "    █", "   █ ", "  █  ", "  █  "],
    [" ███ ", "█   █", " ███ ", "█   █", " ███ "],
    [" ███ ", "█   █", " ████", "    █", " ███ "],
];

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Run the transparent Material 3 Expressive HH:MM:SS TUI clock (`ratatui` + `crossterm`).
/// Uses `Color::Reset` background exclusively so terminal transparency is 100% preserved.
pub fn run_clock(powersave_flag: &Path, initial_24h: bool, use_nerd_icons: bool) -> Result<()> {
    let initial_ppid = getppid();
    let _ = set_parent_process_death_signal(Some(Signal::TERM));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let wake_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(SIGTERM, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGINT, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGHUP, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGUSR1, Arc::clone(&wake_flag));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.hide_cursor()?;

    clock_loop(
        &mut terminal,
        powersave_flag,
        initial_24h,
        use_nerd_icons,
        initial_ppid,
        &stop_flag,
        &wake_flag,
    );

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    Ok(())
}

fn clock_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    powersave_flag: &Path,
    mut use_24h: bool,
    use_nerd_icons: bool,
    initial_ppid: Option<rustix::process::Pid>,
    stop_flag: &AtomicBool,
    wake_flag: &AtomicBool,
) {
    let mut last_sec: u32 = 99;
    let mut last_draw = Instant::now()
        .checked_sub(Duration::from_secs(60))
        .unwrap_or_else(Instant::now);
    let mut was_powersave = false;
    let mut force_redraw = true;

    while !stop_flag.load(Ordering::Relaxed) {
        // Exit immediately if parent Kitty exited (prevents 99%-CPU orphan spin on closed PTY!)
        if getppid() != initial_ppid {
            break;
        }
        let in_powersave = powersave_flag.exists();
        if wake_flag.swap(false, Ordering::Relaxed) || in_powersave != was_powersave {
            was_powersave = in_powersave;
            force_redraw = true;
        }

        let now = Local::now();
        let should_draw = if force_redraw {
            true
        } else if in_powersave {
            last_draw.elapsed() >= Duration::from_secs(10)
        } else {
            now.second() != last_sec
        };

        if should_draw {
            if terminal
                .draw(|frame| {
                    let area = frame.area();
                    draw_clock_frame(frame.buffer_mut(), area, &now, use_24h, use_nerd_icons);
                })
                .is_err()
            {
                break;
            }
            last_sec = now.second();
            last_draw = Instant::now();
            force_redraw = false;
        }

        // Active: sleep accurately to next second boundary.
        // Power-save: poll in 250ms slices (zero redraws for 10s, <250ms wake on SIGUSR1).
        let wait_ms = if in_powersave {
            250
        } else {
            ms_until_next_second(&now)
        };

        match poll_stdin(wait_ms) {
            StdinPoll::Ready => match event::read() {
                Ok(Event::Key(key)) => match key.code {
                    KeyCode::Char('q' | 'Q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Char('h' | 'H') => {
                        use_24h = !use_24h;
                        force_redraw = true;
                    }
                    _ => {}
                },
                Ok(Event::Resize(_, _)) => force_redraw = true,
                Ok(_) => {}
                Err(_) => break,
            },
            StdinPoll::Timeout | StdinPoll::Interrupted => {}
            StdinPoll::Closed => break,
        }
    }
}

fn ms_until_next_second(now: &chrono::DateTime<Local>) -> u64 {
    let sub_ms = u64::from(now.timestamp_subsec_millis());
    let rem = 1000u64.saturating_sub(sub_ms) + 12;
    rem.clamp(25, 1000)
}

fn day_phase(hour: u32, nerd: bool) -> (&'static str, &'static str) {
    match hour {
        5..=11 => (if nerd { "󰖜" } else { "*" }, "Morning"),
        12..=16 => (if nerd { "󰖙" } else { "o" }, "Afternoon"),
        17..=20 => (if nerd { "󰖕" } else { "~" }, "Evening"),
        _ => (if nerd { "󰖔" } else { ")" }, "Night"),
    }
}

/// Strictly transparent `Style` (NEVER paints an opaque background cell).
fn style_fg(fg: Color, bold: bool) -> Style {
    let s = Style::default().fg(fg).bg(Color::Reset);
    if bold {
        s.add_modifier(Modifier::BOLD)
    } else {
        s
    }
}

fn put_str(buf: &mut Buffer, area: Rect, y: u16, x: u16, text: &str, style: Style) {
    if y >= area.height || x >= area.width {
        return;
    }
    let max_w = usize::from(area.width - x);
    buf.set_stringn(area.x + x, area.y + y, text, max_w, style);
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
pub fn draw_clock_frame(
    buf: &mut Buffer,
    area: Rect,
    now: &chrono::DateTime<Local>,
    use_24h: bool,
    nerd: bool,
) {
    // End4Dots / Standalone unified semantic 256-color indices (transparent Reset bg)
    let st_text = style_fg(Color::Reset, true);
    let st_primary_bold = style_fg(Color::Indexed(255), true);
    let st_primary = style_fg(Color::Indexed(255), false);
    let st_secondary = style_fg(Color::Indexed(253), false);
    let st_tertiary_bold = style_fg(Color::Indexed(251), true);
    let st_tertiary = style_fg(Color::Indexed(251), false);
    let st_muted = style_fg(Color::Indexed(245), false);

    let h = area.height;
    let w = area.width;
    if w == 0 || h == 0 {
        return;
    }

    let raw_hour = now.hour();
    let (disp_hour, period) = if use_24h {
        (raw_hour, "")
    } else {
        let p = if raw_hour >= 12 { "PM" } else { "AM" };
        let h12 = if raw_hour % 12 == 0 {
            12
        } else {
            raw_hour % 12
        };
        (h12, p)
    };

    let hh = [(disp_hour / 10) as usize, (disp_hour % 10) as usize];
    let mm = [(now.minute() / 10) as usize, (now.minute() % 10) as usize];
    let ss = [(now.second() / 10) as usize, (now.second() % 10) as usize];

    let weekday = WEEKDAYS[now.weekday().num_days_from_monday() as usize];
    let month = MONTHS[(now.month() - 1) as usize];
    let date_str = format!("{month} {}, {}", now.day(), now.year());
    let short_date = format!("{} {}, {}", &month[..3], now.day(), now.year());
    let tz_name = now.format("%Z").to_string();
    let (phase_icon, phase_name) = day_phase(raw_hour, nerd);

    // Compact fallback for tiny panes
    if w < 44 || h < 12 {
        let t_str = if period.is_empty() {
            format!("{disp_hour:02}:{:02}:{:02}", now.minute(), now.second())
        } else {
            format!(
                "{disp_hour:02}:{:02}:{:02} {period}",
                now.minute(),
                now.second()
            )
        };
        let d_str = format!("{} · {short_date}", &weekday[..3]);
        let cy = (h / 2).saturating_sub(1);
        let tx = w.saturating_sub(t_str.len() as u16) / 2;
        put_str(buf, area, cy, tx, &t_str, st_primary_bold);
        if cy + 1 < h {
            let dx = w.saturating_sub(d_str.chars().count() as u16) / 2;
            put_str(buf, area, cy + 1, dx, &d_str, st_secondary);
        }
        return;
    }

    let use_large = w >= 72 && h >= 18;
    let digit_h: u16 = if use_large { 7 } else { 5 };
    let digit_w: u16 = if use_large { 8 } else { 5 };
    let pair_gap: u16 = if use_large { 2 } else { 1 };
    let colon_w: u16 = if use_large { 4 } else { 3 };

    let clock_w = digit_w * 6 + pair_gap * 3 + colon_w * 2;
    let min_frame = if use_large { 68 } else { 44 };
    let frame_w = (w.saturating_sub(4)).min(min_frame.max(clock_w + 10));
    let frame_x = (w.saturating_sub(frame_w) / 2).max(1);

    let top_gap: u16 = if h >= 21 { 2 } else { 1 };
    let bot_gap: u16 = if h >= 21 { 2 } else { 1 };
    let total_h = 1 + 1 + top_gap + digit_h + bot_gap + 1 + 1 + 1;
    let start_y = h.saturating_sub(total_h) / 2;

    // 1. Header metadata row
    let left_meta = format!("{phase_icon}  {phase_name}");
    let fmt_str = if use_24h {
        "24H".to_string()
    } else {
        format!("12H · {period}")
    };
    let right_meta = if tz_name.is_empty() {
        fmt_str
    } else {
        format!("{tz_name}  ·  {fmt_str}")
    };
    put_str(buf, area, start_y, frame_x + 2, &left_meta, st_primary_bold);
    let left_len = left_meta.chars().count() as u16;
    let right_len = right_meta.chars().count() as u16;
    if frame_w >= left_len + right_len + 6 {
        put_str(
            buf,
            area,
            start_y,
            frame_x + frame_w - right_len - 2,
            &right_meta,
            st_secondary,
        );
    }

    // Rounded top hairline
    let rule_y = start_y + 1;
    if frame_w >= 6 {
        let mid = "─".repeat(usize::from(frame_w - 2));
        put_str(buf, area, rule_y, frame_x, "╭", st_primary);
        put_str(buf, area, rule_y, frame_x + 1, &mid, st_muted);
        put_str(buf, area, rule_y, frame_x + frame_w - 1, "╮", st_primary);
    }

    // 2. Hero HH : MM : SS digits
    let digits_y = rule_y + 1 + top_gap;
    let digits_x = (w.saturating_sub(clock_w) / 2).max(1);

    let h1_x = digits_x;
    let h2_x = h1_x + digit_w + pair_gap;
    let c1_x = h2_x + digit_w;
    let m1_x = c1_x + colon_w;
    let m2_x = m1_x + digit_w + pair_gap;
    let c2_x = m2_x + digit_w;
    let s1_x = c2_x + colon_w;
    let s2_x = s1_x + digit_w + pair_gap;

    for r in 0..usize::from(digit_h) {
        let ry = digits_y + r as u16;
        let [hour_tens, hour_ones, min_tens, min_ones, sec_tens, sec_ones] = if use_large {
            [
                DIGITS_LG[hh[0]][r],
                DIGITS_LG[hh[1]][r],
                DIGITS_LG[mm[0]][r],
                DIGITS_LG[mm[1]][r],
                DIGITS_LG[ss[0]][r],
                DIGITS_LG[ss[1]][r],
            ]
        } else {
            [
                DIGITS_SM[hh[0]][r],
                DIGITS_SM[hh[1]][r],
                DIGITS_SM[mm[0]][r],
                DIGITS_SM[mm[1]][r],
                DIGITS_SM[ss[0]][r],
                DIGITS_SM[ss[1]][r],
            ]
        };
        put_str(buf, area, ry, h1_x, hour_tens, st_text);
        put_str(buf, area, ry, h2_x, hour_ones, st_text);
        put_str(buf, area, ry, m1_x, min_tens, st_primary_bold);
        put_str(buf, area, ry, m2_x, min_ones, st_primary_bold);
        put_str(buf, area, ry, s1_x, sec_tens, st_tertiary_bold);
        put_str(buf, area, ry, s2_x, sec_ones, st_tertiary_bold);
    }

    // Pulsing colons
    let colon_char = if use_large { "██" } else { "█" };
    let colon_style = if now.second() % 2 == 0 {
        st_tertiary_bold
    } else {
        st_muted
    };
    let c_pad = (colon_w - colon_char.chars().count() as u16) / 2;
    let dot_rows: [u16; 2] = if use_large { [2, 4] } else { [1, 3] };
    for dr in dot_rows {
        put_str(
            buf,
            area,
            digits_y + dr,
            c1_x + c_pad,
            colon_char,
            colon_style,
        );
        put_str(
            buf,
            area,
            digits_y + dr,
            c2_x + c_pad,
            colon_char,
            colon_style,
        );
    }

    // 3. 60-second progress track
    let prog_y = digits_y + digit_h + bot_gap;
    let bar_w = frame_w.saturating_sub(2).max(12);
    let bar_x = frame_x + 1;
    let filled = ((f64::from(now.second()) / 59.0) * f64::from(bar_w - 1)).round() as u16;
    if filled > 0 {
        put_str(
            buf,
            area,
            prog_y,
            bar_x,
            &"━".repeat(usize::from(filled)),
            st_primary,
        );
    }
    put_str(buf, area, prog_y, bar_x + filled, "●", st_tertiary_bold);
    let rem = bar_w.saturating_sub(filled + 1);
    if rem > 0 {
        put_str(
            buf,
            area,
            prog_y,
            bar_x + filled + 1,
            &"─".repeat(usize::from(rem)),
            st_muted,
        );
    }

    // Rounded bottom hairline
    let brule_y = prog_y + 1;
    if frame_w >= 6 {
        let mid = "─".repeat(usize::from(frame_w - 2));
        put_str(buf, area, brule_y, frame_x, "╰", st_tertiary);
        put_str(buf, area, brule_y, frame_x + 1, &mid, st_muted);
        put_str(buf, area, brule_y, frame_x + frame_w - 1, "╯", st_tertiary);
    }

    // 4. Bottom Date & Weekday row
    let date_y = brule_y + 1;
    let cal_icon = if nerd { "󰃭" } else { "#" };
    let wd_part = format!("✦  {weekday}");
    let mut sep_part = "   ·   ";
    let mut dt_part = format!("{cal_icon}  {date_str}");
    let mut full_len =
        (wd_part.chars().count() + sep_part.chars().count() + dt_part.chars().count()) as u16;
    if full_len > w.saturating_sub(4) {
        sep_part = "  ·  ";
        dt_part = format!("{cal_icon}  {short_date}");
        full_len =
            (wd_part.chars().count() + sep_part.chars().count() + dt_part.chars().count()) as u16;
    }
    let dx = (w.saturating_sub(full_len) / 2).max(1);
    put_str(buf, area, date_y, dx, &wd_part, st_tertiary_bold);
    let sx = dx + wd_part.chars().count() as u16;
    put_str(buf, area, date_y, sx, sep_part, st_muted);
    put_str(
        buf,
        area,
        date_y,
        sx + sep_part.chars().count() as u16,
        &dt_part,
        st_secondary,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_renders_with_strictly_transparent_background_across_all_sizes() {
        let now = Local::now();
        for (w, h) in [(110, 30), (60, 16), (30, 8)] {
            let area = Rect::new(0, 0, w, h);
            let mut buf = Buffer::empty(area);
            draw_clock_frame(&mut buf, area, &now, true, true);
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        buf[(x, y)].bg,
                        Color::Reset,
                        "opaque background painted at ({x},{y}) for {w}x{h}"
                    );
                }
            }
        }
    }
}
