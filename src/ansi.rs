// 终端配色、Token 数字格式化、可见列宽测量与进度条渲染

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";

fn fg(r: u8, g: u8, b: u8) -> String {
    format!("\x1b[38;2;{};{};{}m", r, g, b)
}

// 现代深色终端配色板（适配 Windows Terminal Dark / Tokyo Night 风格）
pub fn c_frame() -> String { fg(75, 85, 99) }          // #4B5563 柔和框架线
pub fn c_dim() -> String { fg(100, 116, 139) }         // #64748B 次要暗灰
pub fn c_muted() -> String { fg(148, 163, 184) }       // #94A3B8 柔和灰白
pub fn c_text() -> String { fg(226, 232, 240) }        // #E2E8F0 标准亮字
pub fn c_white() -> String { fg(248, 250, 252) }       // #F8FAFC 高亮雪白
pub fn c_green() -> String { fg(52, 211, 153) }        // #34D399 翠绿（直连 / 低占用）
pub fn c_green_soft() -> String { fg(167, 243, 208) }  // #A7F3D0 柔绿文字
pub fn c_purple() -> String { fg(192, 132, 252) }      // #C084FC 亮紫（网关 / 输出）
pub fn c_purple_soft() -> String { fg(233, 213, 255) } // #E9D5FF 柔紫文字
pub fn c_cyan() -> String { fg(56, 189, 248) }         // #38BDF8 天青（模型 / API）
pub fn c_blue() -> String { fg(96, 165, 250) }         // #60A5FA 冰蓝（输入 token）
pub fn c_teal() -> String { fg(45, 212, 191) }         // #2DD4BF 青绿（缓存命中）
pub fn c_amber() -> String { fg(251, 191, 36) }        // #FBBF24 琥珀金（实时速度 / 中占用）
pub fn c_amber_soft() -> String { fg(252, 211, 77) }   // #FCD34D 思考计时
pub fn c_orange() -> String { fg(251, 146, 60) }       // #FB923C 亮橙（高占用 / 工具）
pub fn c_red() -> String { fg(248, 113, 113) }         // #F87171 警示红（危急占用 / 异常）
pub fn c_track() -> String { fg(51, 65, 85) }          // #334155 进度条底槽

pub fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        format!("{}", n)
    } else if n < 100_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else if n < 999_500 {
        format!("{}K", (n + 500) / 1_000)
    } else if n == 1_048_576 {
        "1.0M".to_string()
    } else if n == 2_097_152 {
        "2.0M".to_string()
    } else if n < 10_000_000 {
        let m = n as f64 / 1_000_000.0;
        if (m * 10.0).fract().abs() < 0.05 {
            format!("{:.1}M", m)
        } else {
            format!("{:.2}M", m)
        }
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// 格式化上下文 (已用/上限)，避免 1,048,576 窗口在 96%~99% 时出现 "1.03M/1.0M" 倒挂。
pub fn format_context_pair(used_tokens: u64, window_size: u64) -> (String, String) {
    let limit_str = format_tokens(window_size);
    let used_str = if window_size == 1_048_576 && used_tokens >= 999_500 && used_tokens <= window_size {
        "1.0M".to_string()
    } else if window_size == 2_097_152 && used_tokens >= 1_999_500 && used_tokens <= window_size {
        "2.0M".to_string()
    } else {
        format_tokens(used_tokens)
    };
    (used_str, limit_str)
}

pub fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp == 0x26A1 || cp == 0x26A0 {
        // ⚡ / ⚠ 在 Windows Terminal 中按 2 列宽预留，防折行
        return 2;
    }
    if (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE10..=0xFE19).contains(&cp)
        || (0xFE30..=0xFE6F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
        || (0x1F300..=0x1FAFF).contains(&cp)
    {
        2
    } else {
        1
    }
}

pub fn visible_width(s: &str) -> usize {
    let mut w = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c2 in chars.by_ref() {
                    if ('@'..='~').contains(&c2) {
                        break;
                    }
                }
            }
        } else {
            w += char_display_width(ch);
        }
    }
    w
}

pub fn truncate_str(s: &str, max_cols: usize) -> String {
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = char_display_width(ch);
        if w + cw > max_cols {
            if max_cols >= 2 {
                while w + 1 > max_cols {
                    if let Some(last) = out.pop() {
                        w = w.saturating_sub(char_display_width(last));
                    } else {
                        break;
                    }
                }
                out.push('…');
            }
            break;
        }
        out.push(ch);
        w += cw;
    }
    out
}

pub fn render_progress_bar(pct: f64, width: usize) -> (String, String) {
    let clamped = pct.clamp(0.0, 100.0);
    let color = if clamped >= 90.0 {
        c_red()
    } else if clamped >= 75.0 {
        c_orange()
    } else if clamped >= 50.0 {
        c_amber()
    } else {
        c_green()
    };

    let exact = clamped / 100.0 * width as f64;
    let full = (exact.floor() as usize).min(width);
    let frac = exact - full as f64;
    let has_half = full < width && frac >= 0.35;
    let empty = width.saturating_sub(full + usize::from(has_half));

    let mut bar = String::new();
    if full > 0 || has_half {
        bar.push_str(&color);
        for _ in 0..full {
            bar.push('█');
        }
        if has_half {
            bar.push('▓');
        }
    }
    if empty > 0 {
        bar.push_str(&c_track());
        for _ in 0..empty {
            bar.push('░');
        }
    }
    bar.push_str(RESET);
    (bar, color)
}
