// agy-statusline: 零依赖 Rust 原生 Antigravity CLI (agy) 实时双行仪表盘状态栏
// 支持：登录直连 / 各类网关全自动识别、模型与思考强度、实时 Token 速度、Token 消耗与缓存率、动态色阶上下文进度条

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// ============================ 1. 极简零依赖 JSON 解析器 ============================

#[derive(Debug, Clone)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(key),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Num(n) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }
    fn as_obj(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Obj(o) => Some(o),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self { b: s.as_bytes(), i: 0 }
    }
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.b.get(self.i).copied()
    }
    fn parse_val(&mut self, depth: usize) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        match self.peek()? {
            b'{' => self.parse_obj(depth + 1),
            b'[' => self.parse_arr(depth + 1),
            b'"' => self.parse_str().map(Json::Str),
            b't' => self.consume(b"true").then_some(Json::Bool(true)),
            b'f' => self.consume(b"false").then_some(Json::Bool(false)),
            b'n' => self.consume(b"null").then_some(Json::Null),
            b'-' | b'0'..=b'9' => self.parse_num().map(Json::Num),
            _ => None,
        }
    }
    fn consume(&mut self, lit: &[u8]) -> bool {
        self.skip_ws();
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }
    fn parse_obj(&mut self, depth: usize) -> Option<Json> {
        self.i += 1; // '{'
        let mut map = BTreeMap::new();
        if self.peek()? == b'}' {
            self.i += 1;
            return Some(Json::Obj(map));
        }
        loop {
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.parse_str()?;
            if self.peek()? != b':' {
                return None;
            }
            self.i += 1;
            let val = self.parse_val(depth)?;
            map.insert(key, val);
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Json::Obj(map));
                }
                _ => return None,
            }
        }
    }
    fn parse_arr(&mut self, depth: usize) -> Option<Json> {
        self.i += 1; // '['
        let mut arr = Vec::new();
        if self.peek()? == b']' {
            self.i += 1;
            return Some(Json::Arr(arr));
        }
        loop {
            arr.push(self.parse_val(depth)?);
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Json::Arr(arr));
                }
                _ => return None,
            }
        }
    }
    fn parse_hex4(&mut self) -> Option<u16> {
        if self.i + 4 > self.b.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4]).ok()?;
        let v = u16::from_str_radix(s, 16).ok()?;
        self.i += 4;
        Some(v)
    }
    fn parse_str(&mut self) -> Option<String> {
        self.skip_ws();
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let start = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                self.i += 1;
            }
            if self.i > start {
                out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            }
            if self.i >= self.b.len() {
                return None;
            }
            if self.b[self.i] == b'"' {
                self.i += 1;
                return Some(out);
            }
            self.i += 1;
            let esc = *self.b.get(self.i)?;
            self.i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let u1 = self.parse_hex4()?;
                    if (0xD800..=0xDBFF).contains(&u1)
                        && self.b.get(self.i..self.i + 2) == Some(b"\\u")
                    {
                        self.i += 2;
                        let u2 = self.parse_hex4()?;
                        if (0xDC00..=0xDFFF).contains(&u2) {
                            let cp = 0x10000
                                + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                            if let Some(ch) = char::from_u32(cp) {
                                out.push(ch);
                            }
                        }
                    } else if let Some(ch) = char::from_u32(u1 as u32) {
                        out.push(ch);
                    }
                }
                _ => out.push(esc as char),
            }
        }
        None
    }
    fn parse_num(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.i;
        if self.b.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok()?.parse::<f64>().ok()
    }
}

fn parse_json(s: &str) -> Option<Json> {
    let mut p = JsonParser::new(s);
    p.parse_val(0)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ============================ 2. 颜色与终端排版工具 ============================

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";

fn fg(r: u8, g: u8, b: u8) -> String {
    format!("\x1b[38;2;{};{};{}m", r, g, b)
}

// 现代深色终端配色板（适配 Windows Terminal Dark / Tokyo Night 风格）
fn c_frame() -> String { fg(75, 85, 99) }          // #4B5563 柔和框架线
fn c_dim() -> String { fg(100, 116, 139) }         // #64748B 次要暗灰
fn c_muted() -> String { fg(148, 163, 184) }       // #94A3B8 柔和灰白
fn c_text() -> String { fg(226, 232, 240) }        // #E2E8F0 标准亮字
fn c_white() -> String { fg(248, 250, 252) }       // #F8FAFC 高亮雪白
fn c_green() -> String { fg(52, 211, 153) }        // #34D399 翠绿（直连 / 低占用）
fn c_green_soft() -> String { fg(167, 243, 208) }  // #A7F3D0 柔绿文字
fn c_purple() -> String { fg(192, 132, 252) }      // #C084FC 亮紫（网关 / 输出）
fn c_purple_soft() -> String { fg(233, 213, 255) } // #E9D5FF 柔紫文字
fn c_cyan() -> String { fg(56, 189, 248) }         // #38BDF8 天青（模型 / API）
fn c_blue() -> String { fg(96, 165, 250) }         // #60A5FA 冰蓝（输入 token）
fn c_teal() -> String { fg(45, 212, 191) }         // #2DD4BF 青绿（缓存命中）
fn c_amber() -> String { fg(251, 191, 36) }        // #FBBF24 琥珀金（实时速度 / 中占用）
fn c_amber_soft() -> String { fg(252, 211, 77) }   // #FCD34D 思考计时
fn c_orange() -> String { fg(251, 146, 60) }       // #FB923C 亮橙（高占用 / 工具）
fn c_red() -> String { fg(248, 113, 113) }         // #F87171 警示红（危急占用 / 异常）
fn c_track() -> String { fg(51, 65, 85) }          // #334155 进度条底槽

fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        format!("{}", n)
    } else if n < 100_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else if n < 999_500 {
        format!("{}K", (n + 500) / 1_000)
    } else if n == 1_048_576 {
        "1.0M".to_string()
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

fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp == 0x26A1 {
        // ⚡ 在 Windows Terminal 中按 2 列宽计（留足余量防折行）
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

fn visible_width(s: &str) -> usize {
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

fn truncate_str(s: &str, max_cols: usize) -> String {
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

fn render_progress_bar(pct: f64, width: usize) -> (String, String) {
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

    // 使用半格过渡字符 ▓ 提升进度条精细度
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

// ============================ 3. 路径、设置与通道识别 ============================

fn home_dir() -> PathBuf {
    if let Ok(p) = env::var("USERPROFILE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(p) = env::var("HOME") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(".")
}

fn read_json_file(path: &Path) -> Option<Json> {
    let content = fs::read_to_string(path).ok()?;
    parse_json(&content)
}

fn extract_host(url: &str) -> String {
    let s = url.trim();
    let without_scheme = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let host_port = without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .split('?')
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if host_port.is_empty() {
        return String::new();
    }
    truncate_str(host_port, 24)
}

#[derive(Debug, Clone)]
enum RouteMode {
    Gateway(String), // 网关 + host（可为空）
    ApiKey(String),  // 直连 API Key 模式（如 Gemini API）
    Direct(String),  // 登录直连 + 订阅等级（可为空）
}

fn simplify_plan_tier(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("ultra") {
        "Ultra".to_string()
    } else if lower.contains("enterprise") {
        "Ent".to_string()
    } else if lower.contains("pro") {
        "Pro".to_string()
    } else if lower.contains("free") {
        "Free".to_string()
    } else {
        truncate_str(t, 12)
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn detect_route(payload: Option<&Json>, cli_settings: Option<&Json>, user_settings: Option<&Json>) -> RouteMode {
    // 1. 环境变量：Enterprise LLM Gateway 优先级最高
    if let Some(url) = non_empty_env("AGY_LLM_GATEWAY_URL") {
        return RouteMode::Gateway(extract_host(&url));
    }

    // 2. 配置文件中的 gateway 配置（CLI settings.json / ~/.antigravity/settings.json）
    for cfg in [cli_settings, user_settings].into_iter().flatten() {
        if let Some(gw) = cfg.get("gateway") {
            let enabled = gw.get("enabled").and_then(|v| v.as_bool());
            let url = gw
                .get("url")
                .or_else(|| gw.get("baseUrl"))
                .or_else(|| gw.get("base_url"))
                .or_else(|| gw.get("endpoint"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if enabled == Some(true) || (enabled.is_none() && !url.is_empty()) {
                return RouteMode::Gateway(extract_host(url));
            }
        }
    }

    // 3. 环境变量：Gemini / Vertex 自定义 Base URL（走第三方或私有网关）
    if let Some(url) = non_empty_env("GOOGLE_GEMINI_BASE_URL")
        .or_else(|| non_empty_env("GOOGLE_VERTEX_BASE_URL"))
    {
        return RouteMode::Gateway(extract_host(&url));
    }

    // 4. 配置文件显式设置 modelProvider == "gemini"（无自定义 URL 则是官方 Gemini API Key）
    let model_provider = cli_settings
        .and_then(|c| c.get("modelProvider"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let has_gemini_key = non_empty_env("GEMINI_API_KEY").is_some();
    if model_provider == "gemini" {
        return RouteMode::ApiKey("Gemini API".to_string());
    }

    // 5. Payload 存在直连 OAuth 账户信息（plan_tier / email）
    let plan_tier = payload
        .and_then(|p| p.get("plan_tier"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let email = payload
        .and_then(|p| p.get("email"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !plan_tier.is_empty() || !email.is_empty() {
        return RouteMode::Direct(simplify_plan_tier(plan_tier));
    }

    // 6. 无直连账号但配了 GEMINI_API_KEY
    if has_gemini_key {
        return RouteMode::ApiKey("API Key".to_string());
    }

    // 7. 默认兜底
    RouteMode::Direct(String::new())
}

// ============================ 4. 模型上下文窗口兜底与 Transcript 回退 ============================

fn infer_context_window(model_name: &str) -> u64 {
    let m = model_name.to_ascii_lowercase();
    if m.is_empty() {
        return 0;
    }
    if m.contains("gemini") {
        return 1_048_576;
    }
    if m.contains("claude") {
        if m.contains("1m") {
            return 1_000_000;
        }
        return 200_000;
    }
    if m.contains("gpt-4.1") {
        return 1_048_576;
    }
    if m.contains("gpt-6") || m.contains("gpt-5") || m.starts_with("o3") || m.starts_with("o4") {
        return 200_000;
    }
    if m.contains("gpt-4") || m.contains("deepseek") || m.contains("kimi") || m.contains("glm") {
        return 128_000;
    }
    if m.contains("qwen") {
        return 131_072;
    }
    0
}

#[derive(Default)]
struct TranscriptFallback {
    model: String,
    last_in: u64,
    last_cache_read: u64,
    last_out: u64,
    sum_in: u64,
    sum_out: u64,
}

fn read_transcript_tail(path_str: &str) -> Option<TranscriptFallback> {
    let path = Path::new(path_str);
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let max_read: u64 = 131_072; // 最多读尾部 128KB，保证亚毫秒级性能
    if len > max_read {
        f.seek(SeekFrom::End(-(max_read as i64))).ok()?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);

    let mut fb = TranscriptFallback::default();
    let mut found = false;
    for line in text.lines() {
        if !line.contains("PLANNER_RESPONSE") {
            continue;
        }
        if let Some(obj) = parse_json(line) {
            if obj.get("type").and_then(|v| v.as_str()) != Some("PLANNER_RESPONSE") {
                continue;
            }
            found = true;
            if let Some(m) = obj.get("model").and_then(|v| v.as_str()) {
                if !m.is_empty() {
                    fb.model = m.to_string();
                }
            }
            let inp = obj.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let cache = obj.get("cache_read_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let out = obj.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
            fb.last_in = inp;
            fb.last_cache_read = cache;
            fb.last_out = out;
            fb.sum_in = fb.sum_in.saturating_add(inp).saturating_add(cache);
            fb.sum_out = fb.sum_out.saturating_add(out);
        }
    }
    found.then_some(fb)
}

// ============================ 5. 实时 Token 速度（tok/s）引擎 ============================

#[derive(Debug, Clone, Default)]
struct SessionMetrics {
    last_ts_ms: u64,
    last_state: String,
    last_total_out: u64,
    active_start_ms: u64,
    turn_base_out: u64,
    samples: Vec<(u64, u64)>, // (ts_ms, total_out)
    last_speed_tps: f64,
    last_speed_ts_ms: u64,
}

#[derive(Debug, Clone)]
enum SpeedDisplay {
    Live(f64),     // 正在实时生成，亮金高亮
    Thinking(f64), // 正在思考/等待首字，显示已等待秒数
    Cached(f64),   // 空闲或工具阶段，暗色定格上次速度
    None,          // 尚无速度数据
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn metrics_cache_path() -> PathBuf {
    env::temp_dir().join("agy_statusline_metrics.json")
}

fn load_metrics_store(path: &Path) -> BTreeMap<String, SessionMetrics> {
    let mut store = BTreeMap::new();
    let Some(Json::Obj(root)) = read_json_file(path) else {
        return store;
    };
    for (sid, val) in root {
        let Some(obj) = val.as_obj() else { continue };
        let mut m = SessionMetrics::default();
        m.last_ts_ms = obj.get("last_ts_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        m.last_state = obj.get("last_state").and_then(|v| v.as_str()).unwrap_or("").to_string();
        m.last_total_out = obj.get("last_total_out").and_then(|v| v.as_u64()).unwrap_or(0);
        m.active_start_ms = obj.get("active_start_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        m.turn_base_out = obj.get("turn_base_out").and_then(|v| v.as_u64()).unwrap_or(0);
        m.last_speed_tps = obj.get("last_speed_tps").and_then(|v| v.as_f64()).unwrap_or(0.0);
        m.last_speed_ts_ms = obj.get("last_speed_ts_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        if let Some(arr) = obj.get("samples").and_then(|v| v.as_arr()) {
            for item in arr {
                if let Some(pair) = item.as_arr() {
                    if pair.len() == 2 {
                        if let (Some(t), Some(tok)) = (pair[0].as_u64(), pair[1].as_u64()) {
                            m.samples.push((t, tok));
                        }
                    }
                }
            }
        }
        store.insert(sid, m);
    }
    store
}

fn save_metrics_store(path: &Path, store: &BTreeMap<String, SessionMetrics>, now: u64) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // 清理 24 小时前的过期会话，且最多保留 16 个会话
    let cutoff = now.saturating_sub(24 * 3600 * 1000);
    let mut entries: Vec<(&String, &SessionMetrics)> = store
        .iter()
        .filter(|(_, m)| m.last_ts_ms >= cutoff)
        .collect();
    entries.sort_by(|a, b| b.1.last_ts_ms.cmp(&a.1.last_ts_ms));
    entries.truncate(16);

    let mut out = String::from("{");
    for (idx, (sid, m)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&json_escape(sid));
        out.push_str(":{");
        out.push_str(&format!(
            "\"last_ts_ms\":{},\"last_state\":{},\"last_total_out\":{},\"active_start_ms\":{},\"turn_base_out\":{},\"last_speed_tps\":{:.2},\"last_speed_ts_ms\":{},\"samples\":[",
            m.last_ts_ms,
            json_escape(&m.last_state),
            m.last_total_out,
            m.active_start_ms,
            m.turn_base_out,
            m.last_speed_tps,
            m.last_speed_ts_ms
        ));
        for (si, (t, tok)) in m.samples.iter().enumerate() {
            if si > 0 {
                out.push(',');
            }
            out.push_str(&format!("[{},{}]", t, tok));
        }
        out.push_str("]}");
    }
    out.push('}');

    // 原子写入避免并发损坏
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if fs::write(&tmp, out.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp, path).or_else(|_| {
            let res = fs::copy(&tmp, path).map(|_| ());
            let _ = fs::remove_file(&tmp);
            res
        });
    }
}

fn is_generating_state(state: &str) -> bool {
    matches!(
        state,
        "working" | "thinking" | "running" | "streaming" | "generating" | "responding"
    )
}

fn update_speed(session_id: &str, agent_state: &str, total_out: u64) -> SpeedDisplay {
    let now = now_ms();
    let cache_path = metrics_cache_path();
    let mut store = load_metrics_store(&cache_path);
    let mut m = store.remove(session_id).unwrap_or_default();

    let state = agent_state.to_ascii_lowercase();
    let generating = is_generating_state(&state);

    // 若会话被重置或切换（输出 token 回退），重置历史状态
    if total_out < m.last_total_out {
        m = SessionMetrics::default();
    }

    // 超过 10 分钟无刷新，视为新轮次，清除残余活跃计时
    if m.last_ts_ms > 0 && now.saturating_sub(m.last_ts_ms) > 600_000 {
        m.active_start_ms = 0;
        m.samples.clear();
    }

    // 若刚切入模型生成态，记录起点
    if generating && m.active_start_ms == 0 {
        m.active_start_ms = now;
        m.turn_base_out = total_out;
        m.samples.clear();
        m.samples.push((now, total_out));
    }

    let mut live_now = false;

    if total_out > m.last_total_out {
        // 收到新的输出 token
        if m.samples.is_empty() {
            let start_t = if m.active_start_ms > 0 {
                m.active_start_ms
            } else if m.last_ts_ms > 0 && now.saturating_sub(m.last_ts_ms) <= 120_000 {
                m.last_ts_ms
            } else {
                now.saturating_sub(1000)
            };
            m.samples.push((start_t, m.last_total_out));
        }
        m.samples.push((now, total_out));

        // 裁剪保留最近 6 秒内的样本（但至少保留 2 个点）
        let window_cutoff = now.saturating_sub(6_000);
        while m.samples.len() > 2 && m.samples[0].0 < window_cutoff {
            m.samples.remove(0);
        }
        if m.samples.len() > 24 {
            let drain_n = m.samples.len() - 24;
            m.samples.drain(0..drain_n);
        }

        // 计算速度：
        // - 若有 >= 3 个点且第 2 个点已超过首字等待，用滑动流式窗口算纯吐字速度
        // - 否则用起点到当前的有效速率
        let (base_t, base_tok) = if m.samples.len() >= 3 {
            let p1 = m.samples[1];
            if now.saturating_sub(p1.0) >= 350 && total_out > p1.1 {
                p1
            } else {
                m.samples[0]
            }
        } else {
            m.samples[0]
        };

        let dt_ms = now.saturating_sub(base_t);
        let d_tok = total_out.saturating_sub(base_tok);
        if dt_ms >= 200 && d_tok > 0 {
            let raw_tps = (d_tok as f64) / (dt_ms as f64 / 1000.0);
            if (0.1..=2500.0).contains(&raw_tps) {
                let is_continuous = m.last_speed_tps > 0.0
                    && now.saturating_sub(m.last_speed_ts_ms) <= 4_000
                    && m.samples.len() >= 3;
                m.last_speed_tps = if is_continuous {
                    0.65 * raw_tps + 0.35 * m.last_speed_tps
                } else {
                    raw_tps
                };
                m.last_speed_ts_ms = now;
                live_now = generating;
            }
        }
    } else if generating && m.last_speed_tps > 0.0 && now.saturating_sub(m.last_speed_ts_ms) <= 3_000 {
        // 流式间隔期内（300ms~3s），保持高亮显示最新速度，不抖动
        live_now = true;
    }

    // 离开模型生成态（进入 idle / tool / error），结束本轮活跃计时并定格速度
    if !generating {
        m.active_start_ms = 0;
        m.samples.clear();
    }

    m.last_ts_ms = now;
    m.last_state = state;
    m.last_total_out = total_out;

    let display = if live_now && m.last_speed_tps > 0.0 {
        SpeedDisplay::Live(m.last_speed_tps)
    } else if generating && m.active_start_ms > 0 {
        let elapsed_s = now.saturating_sub(m.active_start_ms) as f64 / 1000.0;
        if elapsed_s >= 1.5 {
            SpeedDisplay::Thinking(elapsed_s)
        } else if m.last_speed_tps > 0.0 {
            SpeedDisplay::Cached(m.last_speed_tps)
        } else {
            SpeedDisplay::Thinking(elapsed_s)
        }
    } else if m.last_speed_tps > 0.0 {
        SpeedDisplay::Cached(m.last_speed_tps)
    } else {
        SpeedDisplay::None
    };

    store.insert(session_id.to_string(), m);
    save_metrics_store(&cache_path, &store, now);
    display
}

// ============================ 6. 精致双行仪表盘渲染 ============================

fn render_state_badge(agent_state: &str) -> String {
    match agent_state.to_ascii_lowercase().as_str() {
        "authenticating" => format!("{}✦ 认证{}", c_cyan(), RESET),
        "thinking" => format!("{}✦ 思考{}", c_purple(), RESET),
        "working" | "running" | "streaming" | "generating" | "responding" => {
            format!("{}✦ 生成{}", c_cyan(), RESET)
        }
        "tool" => format!("{}⚙ 工具{}", c_orange(), RESET),
        "error" => format!("{}✕ 异常{}", c_red(), RESET),
        _ => format!("{}▸ 空闲{}", c_dim(), RESET),
    }
}

fn format_speed(speed: &SpeedDisplay, compact: bool) -> String {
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

fn render_route_badge(route: &RouteMode, compact: bool) -> String {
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

fn format_effort_tag(model_name: &str, effort: &str) -> String {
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

fn main() {
    // 1. 读取 stdin JSON payload
    let mut input = String::new();
    let _ = io::stdin().read_to_string(&mut input);
    let payload = parse_json(input.trim());
    let p = payload.as_ref();

    // 2. 读取本地配置（用于识别网关配置与兜底模型名）
    let home = home_dir();
    let cli_settings = read_json_file(&home.join(".gemini").join("antigravity-cli").join("settings.json"));
    let user_settings = read_json_file(&home.join(".antigravity").join("settings.json"));

    // 3. 识别链路模式（登录直连 / 网关 / API Key）
    let route = detect_route(p, cli_settings.as_ref(), user_settings.as_ref());

    // 4. 提取基础字段
    let term_width = p
        .and_then(|j| j.get("terminal_width"))
        .and_then(|v| v.as_u64())
        .unwrap_or(110) as usize;
    let term_width = term_width.clamp(48, 240);

    let agent_state = p
        .and_then(|j| j.get("agent_state"))
        .and_then(|v| v.as_str())
        .unwrap_or("idle");

    let session_id = p
        .and_then(|j| j.get("conversation_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            p.and_then(|j| j.get("session_id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("default");

    let transcript_path = p
        .and_then(|j| j.get("transcript_path"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // 模型名提取 + 兜底
    let mut model_name = p
        .and_then(|j| j.get("model"))
        .and_then(|m| {
            m.get("display_name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| m.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
        })
        .unwrap_or("")
        .to_string();

    let effort = p
        .and_then(|j| j.get("model"))
        .and_then(|m| m.get("effort"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // 上下文与 Token 字段提取
    let cw = p.and_then(|j| j.get("context_window"));
    let mut window_size = cw
        .and_then(|c| c.get("context_window_size"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut used_pct_opt = cw.and_then(|c| c.get("used_percentage")).and_then(|v| v.as_f64());
    let mut total_in = cw
        .and_then(|c| c.get("total_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut total_out = cw
        .and_then(|c| c.get("total_output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let cur = cw.and_then(|c| c.get("current_usage"));
    let mut cur_in = cur
        .and_then(|u| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut cur_out = cur
        .and_then(|u| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut cur_cache_read = cur
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cur_cache_create = cur
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    // 仅在缺失关键信息（如部分网关场景）时，极速读取 transcript 尾部做兜底
    let need_transcript = !transcript_path.is_empty()
        && (model_name.is_empty()
            || (total_in == 0 && total_out == 0)
            || (window_size == 0 && cur_in == 0 && cur_cache_read == 0));
    if need_transcript {
        if let Some(fb) = read_transcript_tail(transcript_path) {
            if model_name.is_empty() && !fb.model.is_empty() {
                model_name = fb.model;
            }
            if total_in == 0 && fb.sum_in > 0 {
                total_in = fb.sum_in;
            }
            if total_out == 0 && fb.sum_out > 0 {
                total_out = fb.sum_out;
            }
            if cur_in == 0 && cur_cache_read == 0 {
                cur_in = fb.last_in;
                cur_cache_read = fb.last_cache_read;
                cur_out = fb.last_out;
            }
        }
    }

    if model_name.is_empty() {
        model_name = cli_settings
            .as_ref()
            .and_then(|c| c.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("未知模型")
            .to_string();
    }

    // 网关模式下上下文窗口大小兜底推断
    if window_size == 0 {
        window_size = infer_context_window(&model_name);
    }

    // 计算当前已用上下文 token 与占用率
    let cur_ctx_tokens = cur_in
        .saturating_add(cur_cache_read)
        .saturating_add(cur_cache_create)
        .saturating_add(cur_out);

    let (used_tokens, used_pct) = if window_size > 0 {
        if let Some(pct) = used_pct_opt.filter(|v| *v > 0.0) {
            let approx_used = ((window_size as f64) * (pct / 100.0)).round() as u64;
            (approx_used, Some(pct.clamp(0.0, 100.0)))
        } else if cur_ctx_tokens > 0 {
            let pct = ((cur_ctx_tokens as f64) / (window_size as f64) * 100.0).clamp(0.0, 100.0);
            (cur_ctx_tokens, Some(pct))
        } else {
            let pct = used_pct_opt.take().unwrap_or(0.0).clamp(0.0, 100.0);
            (0, Some(pct))
        }
    } else {
        (cur_ctx_tokens, used_pct_opt.filter(|v| *v > 0.0))
    };

    // 缓存命中率（分母包含新增输入 + 缓存读取 + 缓存写入）
    let cache_denom = cur_in.saturating_add(cur_cache_read).saturating_add(cur_cache_create);
    let cache_hit_pct = if cur_cache_read > 0 && cache_denom > 0 {
        Some((cur_cache_read as f64) * 100.0 / (cache_denom as f64))
    } else {
        None
    };

    // 费用（若存在）
    let cost_usd = p
        .and_then(|j| j.get("cost"))
        .and_then(|c| c.get("total_usd"))
        .and_then(|v| v.as_f64())
        .filter(|v| *v >= 0.001);

    // 5. 更新并计算实时 Token 速度
    let speed = update_speed(session_id, agent_state, total_out);

    // 6. 响应式分级渲染（宽屏 >= 96 / 标准 74..95 / 窄屏 < 74）
    let ultra_compact = term_width < 74;
    let compact = term_width < 96;
    let sep = if ultra_compact {
        format!(" {}│{} ", c_frame(), RESET)
    } else {
        format!("  {}│{}  ", c_frame(), RESET)
    };

    // ---------- 第一行：链路徽标 │ 模型名 │ 实时速度 │ 运行状态 ----------
    let route_seg = render_route_badge(&route, ultra_compact);
    let speed_seg = format_speed(&speed, compact);
    let state_seg = render_state_badge(agent_state);

    let effort_tag = if ultra_compact {
        String::new()
    } else {
        format_effort_tag(&model_name, effort)
    };

    // 动态计算模型名最大可用列宽，防止第一行溢出折行
    let prefix1 = format!("{}╭─{} ", c_frame(), RESET);
    let fixed_w1 = visible_width(&prefix1)
        + visible_width(&route_seg)
        + visible_width(&sep) * (if ultra_compact { 2 } else { 3 })
        + 2 // "◈ "
        + visible_width(&effort_tag)
        + visible_width(&speed_seg)
        + if ultra_compact { 0 } else { visible_width(&state_seg) }
        + 2; // 右侧安全留白
    let max_model_cols = term_width.saturating_sub(fixed_w1).max(12);
    let model_shown = truncate_str(&model_name, max_model_cols);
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

    // ---------- 第二行：上下文进度条与占用 │ Token 消耗（输入/输出/缓存）│ 可选费用 ----------
    let prefix2 = format!("{}╰─{} ", c_frame(), RESET);
    let bar_len = if ultra_compact {
        8
    } else if compact {
        12
    } else {
        16
    };

    let ctx_seg = match (used_pct, window_size > 0) {
        (Some(pct), true) => {
            let (bar, color) = render_progress_bar(pct, bar_len);
            if ultra_compact {
                format!("{} {}{:.0}%{}", bar, color, pct, RESET)
            } else {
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
                    format_tokens(used_tokens),
                    format_tokens(window_size),
                    RESET
                )
            }
        }
        _ => {
            format!(
                "{}上下文{} {}{}{}",
                c_muted(),
                RESET,
                c_text(),
                format_tokens(used_tokens),
                RESET
            )
        }
    };

    let mut tok_seg = format!(
        "{}↑{} {}{}{}  {}↓{} {}{}{}",
        c_blue(),
        RESET,
        c_text(),
        format_tokens(total_in),
        RESET,
        c_purple(),
        RESET,
        c_text(),
        format_tokens(total_out),
        RESET
    );

    if let Some(hit) = cache_hit_pct {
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

    // 若有费用且宽度充裕，柔和追加在第二行尾部
    if let Some(usd) = cost_usd {
        if !compact {
            let cost_seg = format!("{}${:.2}{}", c_muted(), usd, RESET);
            let candidate = format!("{}{}{}", line2, sep, cost_seg);
            if visible_width(&candidate) + 1 <= term_width {
                line2 = candidate;
            }
        }
    }

    // 直接写原始 UTF-8 字节到 stdout
    let output = format!("{}\n{}", line1, line2);
    let _ = io::stdout().write_all(output.as_bytes());
}
