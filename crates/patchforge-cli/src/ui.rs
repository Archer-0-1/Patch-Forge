use std::io::{self, BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

#[cfg(windows)]
fn enable_windows_vt_mode() -> bool {
    const STD_OUTPUT_HANDLE: i32 = -11;
    const STD_ERROR_HANDLE: i32 = -12;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    extern "system" {
        fn GetStdHandle(n_std_handle: i32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    }

    let mut any_ok = false;
    for std_handle in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let handle = unsafe { GetStdHandle(std_handle) };
        if handle == 0 || handle == -1 {
            continue;
        }
        let mut mode: u32 = 0;
        if unsafe { GetConsoleMode(handle, &mut mode) } != 0 {
            if (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0 {
                any_ok = true;
            } else if unsafe { SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) }
                != 0
            {
                any_ok = true;
            }
        }
    }
    any_ok
}

pub struct TermStyle {
    color: bool,
    is_tty: bool,
    vt_enabled: bool,
}

impl TermStyle {
    pub fn new(no_color_flag: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR").is_some();
        let out_tty = io::stdout().is_terminal();
        let err_tty = io::stderr().is_terminal();
        let is_tty = err_tty;

        #[cfg(windows)]
        let vt_enabled = (out_tty || err_tty) && enable_windows_vt_mode();
        #[cfg(not(windows))]
        let vt_enabled = out_tty || err_tty;

        Self {
            color: vt_enabled && out_tty && err_tty && !no_color_flag && !env_no_color,
            is_tty,
            vt_enabled,
        }
    }

    pub fn is_tty(&self) -> bool {
        self.is_tty
    }

    pub fn vt_enabled(&self) -> bool {
        self.vt_enabled
    }

    pub fn green(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[32m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }

    pub fn cyan(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[36m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }

    pub fn yellow(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[33m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }

    pub fn red(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[31m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }

    pub fn bold(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[1m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }

    pub fn dim(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[2m{}\x1b[0m", s)
        } else {
            s.to_string()
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_signed_bytes(bytes: i64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    let sign = if bytes > 0 { "+" } else { "-" };
    format!("{}{}", sign, format_bytes(bytes.unsigned_abs()))
}

pub fn format_eta(done: u64, total: u64, speed_mb_s: f64) -> String {
    if speed_mb_s <= 0.05 || done >= total {
        return "--".to_string();
    }
    let remaining_mb = (total.saturating_sub(done)) as f64 / (1024.0 * 1024.0);
    let secs = (remaining_mb / speed_mb_s).round() as u64;
    if secs >= 3600 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}s", secs)
    }
}

pub struct ProgressPrinter {
    is_tty: bool,
    vt_enabled: bool,
    last_line_len: usize,
    last_emit: Instant,
    last_phase: String,
    active_line: bool,
}

impl ProgressPrinter {
    pub fn new(is_tty: bool, vt_enabled: bool) -> Self {
        Self {
            is_tty,
            vt_enabled,
            last_line_len: 0,
            last_emit: Instant::now() - Duration::from_secs(10),
            last_phase: String::new(),
            active_line: false,
        }
    }

    pub fn update(&mut self, phase: &str, label: &str, done: u64, total: u64, speed_mb_s: f64) {
        let min_gap = if self.is_tty {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(1000)
        };
        let finished = done >= total && total > 0;
        if self.last_phase == phase && !finished && self.last_emit.elapsed() < min_gap {
            return;
        }
        self.last_emit = Instant::now();
        self.last_phase = phase.to_string();

        let pct = if total > 0 {
            ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let eta = format_eta(done, total, speed_mb_s);

        if self.is_tty {
            let bar_w = 24usize;
            let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
            let mut bar = String::with_capacity(bar_w);
            for i in 0..bar_w {
                bar.push(if i < filled { '#' } else { '-' });
            }
            let line = format!(
                "[{}] {:5.1}%  {} / {}  {:.1} MB/s  ETA {}  {}",
                bar,
                pct,
                format_bytes(done),
                format_bytes(total),
                speed_mb_s,
                eta,
                label
            );
            if self.vt_enabled {
                let _ = write!(io::stderr(), "\r\x1b[K{}", line);
            } else {
                let pad = self.last_line_len.saturating_sub(line.len());
                let _ = write!(io::stderr(), "\r{}{}", line, " ".repeat(pad));
            }
            self.last_line_len = line.len();
            let _ = io::stderr().flush();
            self.active_line = true;
        } else {
            let _ = writeln!(
                io::stderr(),
                "[{}] {:5.1}%  {} / {}  {:.1} MB/s  ETA {}  {}",
                phase,
                pct,
                format_bytes(done),
                format_bytes(total),
                speed_mb_s,
                eta,
                label
            );
        }
    }

    pub fn finish_line(&mut self) {
        if self.active_line {
            let _ = writeln!(io::stderr());
            let _ = io::stderr().flush();
            self.active_line = false;
        }
    }
}

pub fn read_line_prompt(prompt: &str) -> Result<String, String> {
    eprint!("{}", prompt);
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("Failed reading input: {}", e))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

pub fn confirm_prompt(prompt: &str) -> Result<bool, String> {
    if !io::stdin().is_terminal() {
        return Err("Refusing interactive prompt without a TTY. Re-run with --yes.".to_string());
    }
    let ans = read_line_prompt(&format!("{} [y/N]: ", prompt))?;
    Ok(matches!(
        ans.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(windows)]
pub fn read_password(prompt: &str) -> Result<String, String> {
    if !io::stdin().is_terminal() {
        return read_line_prompt(prompt);
    }

    const STD_INPUT_HANDLE: i32 = -10;
    const ENABLE_ECHO_INPUT: u32 = 0x0004;

    extern "system" {
        fn GetStdHandle(n_std_handle: i32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    }

    struct ModeGuard {
        handle: isize,
        orig_mode: u32,
    }
    impl Drop for ModeGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SetConsoleMode(self.handle, self.orig_mode);
            }
            eprintln!();
        }
    }

    eprint!("{}", prompt);
    let _ = io::stderr().flush();

    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode: u32 = 0;
    let _guard = if handle != 0 && handle != -1 && unsafe { GetConsoleMode(handle, &mut mode) } != 0
    {
        unsafe {
            let _ = SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
        }
        Some(ModeGuard {
            handle,
            orig_mode: mode,
        })
    } else {
        None
    };

    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("Failed reading password: {}", e))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(not(windows))]
pub fn read_password(prompt: &str) -> Result<String, String> {
    if !io::stdin().is_terminal() {
        return read_line_prompt(prompt);
    }

    struct SttyGuard;
    impl Drop for SttyGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("stty").arg("echo").status();
            eprintln!();
        }
    }

    eprint!("{}", prompt);
    let _ = io::stderr().flush();
    let _ = std::process::Command::new("stty").arg("-echo").status();
    let _guard = SttyGuard;

    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("Failed reading password: {}", e))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}
