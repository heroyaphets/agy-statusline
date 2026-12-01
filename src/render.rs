// 双行仪表盘排版与自适应列宽渲染

use crate::ansi::{
    c_amber, c_amber_soft, c_blue, c_cyan, c_dim, c_frame, c_green, c_green_soft, c_muted,
    c_orange, c_purple, c_purple_soft, c_red, c_teal, c_text, c_white, format_context_pair,
    format_tokens, render_progress_bar, truncate_str, visible_width, BOLD, RESET,
};
use crate::quota::{format_reset_compact, QuotaBucket, QuotaSummary};
use crate::route::RouteMode;
use crate::speed::SpeedDisplay;

pub struct DashboardInput<'a> {
    pub route: &'a RouteMode,
    pub model_name: &'a str,
    pub effort: &'a str,
    pub agent_state: &'a str,
    pub tool_confirm_pending: bool,
    pub speed: &'a SpeedDisplay,
    pub used_tokens: u64,
    pub window_size: u64,
    pub used_pct: Option<f64>,
    pub total_in: u64,
    pub total_out: u64,
    pub cache_hit_pct: Option<f64>,
    pub quota: Option<&'a QuotaSummary>,
    pub cost_usd: Option<f64>,
    pub term_width: usize,
}

pub fn render_state_badge(agent_state: &str, tool_confirm_pending: bool) -> String {
    if tool_confirm_pending {
        return format!("{}⚠ 待确认{}", c_amber(), RESET);
    }
    match agent_state.to_ascii_lowercase().as_str() {
        "authenticating" => format!("{}✦ 认证{}", c_cyan(), RESET),
        "initializing" => format!("{}✦ 初始化{}", c_cyan(), RESET),
        "thinking" => format!("{}✦ 思考{}", c_purple(), RESET),
        "working" | "running" | "streaming" | "generating" | "responding" => {
            format!("{}✦ 生成{}", c_cyan(), RESET)
        }
        "tool_use" | "tool" => format!("{}⚙ 工具{}", c_orange(), RESET),
        "reviewing" => format!("{}◉ 待审阅{}", c_amber(), RESET),
        "error" => format!("{}✕ 异常{}", c_red(), RESET),
        _ => format!("{}▸ 空闲{}", c_dim(), RESET),
    }
}

pub fn format_speed(speed: &SpeedDisplay, compact: bool) -> String {
    let unit = if compact { "t/s" } else { "tok/s" };
    match speed {
        SpeedDisplay::Live(v) => {
            format!("⚡ {}{}{:.1} {}{}", BOLD, c_amber(), v, unit, RESET)
        }
        SpeedDisplay::Thinking(sec) => {
            if *sec < 0.5 {
                if compact {
                    format!("⚡ {}…{}", c_amber_soft(), RESET)
                } else {
                    format!("⚡ {}思考中…{}", c_amber_soft(), RESET)
                }
            } else if compact {
                format!("⚡ {}{:.1}s{}", c_amber_soft(), sec, RESET)
            } else {
                format!("⚡ {}思考 {:.1}s{}", c_amber_soft(), sec, RESET)
            }
        }
        SpeedDisplay::Cached(v) => {
            format!("⚡ {}{:.1} {}{}", c_muted(), v, unit, RESET)
        }
        SpeedDisplay::None => {
            format!("⚡ {}--{}", c_dim(), RESET)
        }
    }
}

pub fn render_route_badge(route: &RouteMode, compact: bool) -> String {
    match route {
        RouteMode::Gateway(host) => {
            if !host.is_empty() && !compact {
                format!("{}◆{} {}网关·{}{}", c_purple(), RESET, c_purple_soft(), host, RESET)
            } else {
                format!("{}◆{} {}网关{}", c_purple(), RESET, c_purple_soft(), RESET)
            }
        }
        RouteMode::ApiKey(label) => {
            if !compact {
                format!("{}◆{} {}{}{}", c_cyan(), RESET, c_cyan(), label, RESET)
            } else {
                format!("{}◆{} {}API{}", c_cyan(), RESET, c_cyan(), RESET)
            }
        }
        RouteMode::Direct(tier) => {
            if !tier.is_empty() && !compact {
                format!("{}●{} {}直连·{}{}", c_green(), RESET, c_green_soft(), tier, RESET)
            } else {
                format!("{}●{} {}直连{}", c_green(), RESET, c_green_soft(), RESET)
            }
        }
    }
}

pub fn format_effort_tag(model_name: &str, effort: &str) -> String {
    let e = effort.trim();
    if e.is_empty() {
        return String::new();
    }
    let lower_m = model_name.to_ascii_lowercase();
    let lower_e = e.to_ascii_lowercase();
    if lower_m.contains(&format!("({})", lower_e)) || lower_m.ends_with(&format!("-{}", lower_e)) {
        return String::new();
    }
    let pretty = match lower_e.as_str() {
        "xhigh" => "XHigh",
        "high" => "High",
        "medium" => "Med",
        "low" => "Low",
        "max" => "Max",
        _ => e,
    };
    format!(" {}· {}{}", c_dim(), pretty, RESET)
}

fn quota_color(pct: f64) -> String {
    if pct <= 20.0 {
        c_red()
    } else if pct <= 50.0 {
        c_amber()
    } else {
        c_green()
    }
}

fn format_quota_item(label: &str, bucket: &QuotaBucket, tight: bool, show_low_reset: bool) -> String {
    let pct = bucket.remaining_pct.clamp(0.0, 100.0);
    let pct_str = if tight {
        format!("{:.0}%", pct)
    } else {
        format!("{:.2}%", pct)
    };
    let color = quota_color(pct);
    let space = if tight { "" } else { " " };
    let reset_hint = if show_low_reset && pct <= 20.0 {
        bucket
            .reset_in_secs
            .map(|s| format!("{}({}){}", c_dim(), format_reset_compact(s), RESET))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!(
        "{}{}{}{}{}{}{}{}",
        c_muted(),
        label,
        RESET,
        space,
        color,
        pct_str,
        RESET,
        reset_hint
    )
}

fn render_direct_quota(d: &DashboardInput<'_>, level: u8) -> Option<String> {
    // 严格约束：仅直连模式展示 5 小时与周限剩余额度，网关 / API Key 模式永不显示
    if !matches!(d.route, RouteMode::Direct(_)) {
        return None;
    }
    let q = d.quota?;
    if q.is_empty() {
        return None;
    }
    let tight = level >= 3;
    let show_low_reset = level <= 2;
    let joiner = if level == 0 { "  " } else { " " };
    let mut parts = Vec::with_capacity(2);
    if let Some(ref b5) = q.five_hour {
        parts.push(format_quota_item("5h", b5, tight, show_low_reset));
    }
    if let Some(ref bw) = q.weekly {
        parts.push(format_quota_item("周", bw, tight, show_low_reset));
    }
    (!parts.is_empty()).then(|| parts.join(joiner))
}

fn build_line2(d: &DashboardInput<'_>, level: u8) -> String {
    // level: 0 = 宽屏完整, 1 = 中宽保留全部指标(缩进度条与分隔), 2 = 紧凑去容量括号保缓存+配额, 3 = 极简窄屏保配额, 4 = 超窄兜底
    let ultra_compact = level >= 3;
    let compact = level >= 2;
    let sep = if level >= 1 {
        format!(" {}│{} ", c_frame(), RESET)
    } else {
        format!("  {}│{}  ", c_frame(), RESET)
    };
    let prefix2 = format!("{}╰─{} ", c_frame(), RESET);
    let bar_len = match level {
        0 => 16,
        1 => 10,
        2 => 8,
        _ => 6,
    };

    let ctx_seg = match (d.used_pct, d.window_size > 0) {
        (Some(pct), true) => {
            let (bar, color) = render_progress_bar(pct, bar_len);
            if ultra_compact {
                format!("{} {}{:.0}%{}", bar, color, pct, RESET)
            } else if compact {
                format!("{} {}{}{:.1}%{}", bar, BOLD, color, pct, RESET)
            } else {
                let (used_str, limit_str) = format_context_pair(d.used_tokens, d.window_size);
                format!(
                    "{}上下文{} {} {}{}{:.1}%{} {}({}/{}){}",
                    c_muted(),
                    RESET,
                    bar,
                    BOLD,
                    color,
                    pct,
                    RESET,
                    c_muted(),
                    used_str,
                    limit_str,
                    RESET
                )
            }
        }
        _ => format!(
            "{}上下文{} {}{}{}",
            c_muted(),
            RESET,
            c_text(),
            format_tokens(d.used_tokens),
            RESET
        ),
    };

    let mut tok_seg = format!(
        "{}↑{} {}{}{}  {}↓{} {}{}{}",
        c_blue(),
        RESET,
        c_text(),
        format_tokens(d.total_in),
        RESET,
        c_purple(),
        RESET,
        c_text(),
        format_tokens(d.total_out),
        RESET
    );

    if let Some(hit) = d.cache_hit_pct {
        if !ultra_compact {
            let cache_part = if compact {
                format!("  {}↺{:.2}%{}", c_teal(), hit, RESET)
            } else {
                format!("  {}↺ {:.2}%缓存{}", c_teal(), hit, RESET)
            };
            tok_seg.push_str(&cache_part);
        }
    }

    let mut line2 = format!("{}{}{}{}", prefix2, ctx_seg, sep, tok_seg);

    if level <= 3 {
        if let Some(quota_seg) = render_direct_quota(d, level) {
            line2 = format!("{}{}{}", line2, sep, quota_seg);
        }
    }

    if let Some(usd) = d.cost_usd {
        if level <= 1 {
            let cost_seg = format!("{}${:.2}{}", c_muted(), usd, RESET);
            let candidate = format!("{}{}{}", line2, sep, cost_seg);
            if visible_width(&candidate) + 1 <= d.term_width {
                line2 = candidate;
            }
        }
    }
    line2
}

pub fn render_dashboard(d: &DashboardInput<'_>) -> String {
    let term_width = d.term_width.clamp(48, 240);
    let ultra_compact = term_width < 74;
    let compact = term_width < 96;
    let sep = if ultra_compact {
        format!(" {}│{} ", c_frame(), RESET)
    } else {
        format!("  {}│{}  ", c_frame(), RESET)
    };

    // 网关模式下剥离模型名重复的 "[Gateway] " 前缀，保持视觉干净
    let clean_model = if matches!(d.route, RouteMode::Gateway(_)) {
        d.model_name.strip_prefix("[Gateway] ").unwrap_or(d.model_name)
    } else {
        d.model_name
    };

    let route_seg = render_route_badge(d.route, ultra_compact);
    let speed_seg = format_speed(d.speed, compact);
    let state_seg = render_state_badge(d.agent_state, d.tool_confirm_pending);
    let effort_tag = if ultra_compact {
        String::new()
    } else {
        format_effort_tag(clean_model, d.effort)
    };

    let prefix1 = format!("{}╭─{} ", c_frame(), RESET);
    let fixed_w1 = visible_width(&prefix1)
        + visible_width(&route_seg)
        + visible_width(&sep) * (if ultra_compact { 2 } else { 3 })
        + 2 // "◈ "
        + visible_width(&effort_tag)
        + visible_width(&speed_seg)
        + if ultra_compact { 0 } else { visible_width(&state_seg) }
        + 2;
    let max_model_cols = term_width.saturating_sub(fixed_w1).max(10);
    let model_shown = truncate_str(clean_model, max_model_cols);
    let model_seg = format!(
        "{}◈{} {}{}{}{}{}",
        c_cyan(),
        RESET,
        BOLD,
        c_white(),
        model_shown,
        RESET,
        effort_tag
    );

    let line1 = if ultra_compact {
        format!("{}{}{}{}{}{}", prefix1, route_seg, sep, model_seg, sep, speed_seg)
    } else {
        format!(
            "{}{}{}{}{}{}{}{}",
            prefix1, route_seg, sep, model_seg, sep, speed_seg, sep, state_seg
        )
    };

    // 第二行根据实际测量列宽自动降级，优先保住上下文、Token 消耗与直连 5h/周配额，确保永不溢出折行
    let start_level = if ultra_compact { 3 } else if compact { 1 } else { 0 };
    let mut line2 = build_line2(d, start_level);
    for next_level in (start_level + 1)..=4 {
        if visible_width(&line2) + 1 <= term_width {
            break;
        }
        line2 = build_line2(d, next_level);
    }

    format!("{}\n{}", line1, line2)
}
