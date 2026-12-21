use qrcode::{Color, QrCode};

/// Renders a QR code to a terminal-ready string using compact Unicode half-blocks (or ASCII fallback).
/// Dark modules are rendered on light cells so mobile Steam Guard scanners read reliably on dark terminals.
pub fn render_terminal_qr(data: &str, ascii: bool) -> Result<String, String> {
    let code = QrCode::new(data.as_bytes()).map_err(|e| format!("Failed encoding QR: {}", e))?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2usize;
    let total = width + quiet * 2;

    let is_light = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= width + quiet || y >= width + quiet {
            return true;
        }
        let mx = x - quiet;
        let my = y - quiet;
        colors[my * width + mx] == Color::Light
    };

    let mut out = String::new();
    if ascii {
        for y in 0..total {
            for x in 0..total {
                out.push_str(if is_light(x, y) { "##" } else { "  " });
            }
            out.push('\n');
        }
        return Ok(out);
    }

    let mut y = 0usize;
    while y < total {
        for x in 0..total {
            let top = is_light(x, y);
            let bottom = if y + 1 < total {
                is_light(x, y + 1)
            } else {
                true
            };
            let ch = match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::render_terminal_qr;

    #[test]
    fn renders_unicode_and_ascii_qr() {
        let uni = render_terminal_qr("https://s.team/q/1/1234567890", false).unwrap();
        assert!(uni.contains('█'));
        assert!(uni.lines().count() >= 10);

        let asc = render_terminal_qr("https://s.team/q/1/1234567890", true).unwrap();
        assert!(asc.contains("##"));
        assert!(asc.lines().count() >= 20);
    }
}
