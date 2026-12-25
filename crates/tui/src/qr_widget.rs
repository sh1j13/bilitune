use qrcode::{Color as QrColor, EcLevel, QrCode};

/// Encodes `data` as a compact QR matrix using Unicode half-block characters
/// (`█`, `▀`, `▄`, ` `) with a 1-module quiet zone around the code.
///
/// Uses low error correction (`EcLevel::L`) to keep ~100-byte Bilibili QR login
/// URLs compact enough to fit standard 80x24 terminals.
///
/// Intended to be rendered with dark foreground on a light background so
/// phone cameras scan it reliably even on dark terminals.
pub fn render_qr_halfblocks(data: &str) -> Result<Vec<String>, String> {
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::L)
        .map_err(|err| format!("QR encode failed: {err}"))?;
    let quiet = 1usize;
    let matrix_w = code.width();
    let total = matrix_w + quiet * 2;
    let colors = code.to_colors();

    let is_dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= matrix_w + quiet || y >= matrix_w + quiet {
            return false;
        }
        let mx = x - quiet;
        let my = y - quiet;
        colors[my * matrix_w + mx] == QrColor::Dark
    };

    let mut lines = Vec::with_capacity(total.div_ceil(2));
    for y in (0..total).step_by(2) {
        let mut line = String::with_capacity(total * 3);
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total {
                is_dark(x, y + 1)
            } else {
                false
            };
            let ch = match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            line.push(ch);
        }
        lines.push(line);
    }

    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_halfblock_renders_compact_non_empty_matrix() {
        let lines = render_qr_halfblocks(
            "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1",
        )
        .unwrap();
        assert!(!lines.is_empty());
        assert!(
            lines
                .iter()
                .any(|l| l.contains('▀') || l.contains('▄') || l.contains('█'))
        );
    }

    #[test]
    fn qr_halfblock_lines_have_uniform_width_and_quiet_zone() {
        let lines = render_qr_halfblocks("https://example.com").unwrap();
        let width = lines[0].chars().count();
        assert!(width > 10);
        assert!(lines.iter().all(|l| l.chars().count() == width));
        // Quiet zone puts light cells on outer left/right columns
        assert!(lines.iter().all(|l| l.starts_with(' ') || l.starts_with('▄')));
    }

    #[test]
    fn qr_halfblock_uses_low_ec_for_compact_bilibili_login_url() {
        let url = "https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=0123456789abcdef0123456789abcdef";
        assert!(url.len() >= 100);
        let lines = render_qr_halfblocks(url).unwrap();
        // Version 5 (37x37) + 1-module quiet zone = 39 modules -> 20 half-block rows.
        assert_eq!(lines.len(), 20);
        assert_eq!(lines[0].chars().count(), 39);
        assert!(lines.iter().all(|l| l.chars().count() == 39));
        // Both top and bottom finder patterns should appear inside the quiet zone.
        assert!(lines[0].contains('▄'));
        assert!(lines[18].contains('▀'));
    }
}
