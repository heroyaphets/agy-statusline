// 实时 Token 速度（tok/s）引擎与 Transcript 尾部解析（自动剥离工具执行耗时）

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{json_escape, parse_json, read_json_file, Json};

#[derive(Default, Debug, Clone)]
pub struct TranscriptFallback {
    pub model: String,
    pub last_in: u64,
    pub last_cache_read: u64,
    pub last_out: u64,
    pub sum_in: u64,
    pub sum_out: u64,
    pub latest_planner_start_ms: Option<u64>,
    pub last_completed_tps: Option<f64>,
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_adj = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * m_adj + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}

/// 零依赖解析 ISO-8601 / RFC3339 时间戳为 Unix 毫秒
pub fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let b = s.trim().as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = std::str::from_utf8(&b[0..4]).ok()?.parse().ok()?;
    let month: u32 = std::str::from_utf8(&b[5..7]).ok()?.parse().ok()?;
    let day: u32 = std::str::from_utf8(&b[8..10]).ok()?.parse().ok()?;
    let hour: i64 = std::str::from_utf8(&b[11..13]).ok()?.parse().ok()?;
    let min: i64 = std::str::from_utf8(&b[14..16]).ok()?.parse().ok()?;
    let sec: i64 = std::str::from_utf8(&b[17..19]).ok()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    let mut idx = 19;
    let mut frac_ms: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let digits = &b[start..idx];
        let mut scale = 100i64;
        for &d in digits.iter().take(3) {
            frac_ms += ((d - b'0') as i64) * scale;
            scale /= 10;
        }
    }

    let tz_offset_ms: i64 = if idx < b.len() && (b[idx] == b'Z' || b[idx] == b'z') {
        0
    } else if idx + 6 <= b.len() && (b[idx] == b'+' || b[idx] == b'-') && b[idx + 3] == b':' {
        let sign = if b[idx] == b'+' { 1i64 } else { -1i64 };
        let tz_h: i64 = std::str::from_utf8(&b[idx + 1..idx + 3]).ok()?.parse().ok()?;
        let tz_m: i64 = std::str::from_utf8(&b[idx + 4..idx + 6]).ok()?.parse().ok()?;
        sign * (tz_h * 3_600_000 + tz_m * 60_000)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let utc_ms = days * 86_400_000 + hour * 3_600_000 + min * 60_000 + sec * 1_000 + frac_ms - tz_offset_ms;
    (utc_ms >= 0).then_some(utc_ms as u64)
}

pub fn read_transcript_tail(path_str: &str) -> Option<TranscriptFallback> {
    if path_str.is_empty() {
        return None;
    }
    let path = Path::new(path_str);
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let max_read: u64 = 196_608; // 读取尾部最多 192KB，兼顾大工具输出与亚毫秒级速度
    let sliced = len > max_read;
    if sliced {
        f.seek(SeekFrom::End(-(max_read as i64))).ok()?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);

    let mut fb = TranscriptFallback::default();
    let mut found = false;
    let mut pending_planner: Option<(u64, u64)> = None; // (start_ms, out_tokens)

    for (line_idx, line) in text.lines().enumerate() {
        if sliced && line_idx == 0 {
            continue; // 跳过截断的首行残片
        }
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Some(obj) = parse_json(trimmed) else { continue };
        let step_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let created_ms = obj.get("created_at").and_then(|v| v.as_str()).and_then(parse_rfc3339_ms);

        if step_type == "PLANNER_RESPONSE" {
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
            if let Some(t) = created_ms {
                fb.latest_planner_start_ms = Some(t);
                pending_planner = (out > 0).then_some((t, out));
            } else {
                pending_planner = None;
            }
        } else if let (Some((p_start, p_out)), Some(next_ms)) = (pending_planner, created_ms) {
            if next_ms > p_start {
                let dt_s = (next_ms - p_start) as f64 / 1000.0;
                let tps = p_out as f64 / dt_s;
                if (0.1..=2500.0).contains(&tps) {
                    fb.last_completed_tps = Some(tps);
                }
            }
            pending_planner = None;
        }
    }
    found.then_some(fb)
}

#[derive(Debug, Clone, Default)]
pub struct SessionMetrics {
    pub last_ts_ms: u64,
    pub last_state: String,
    pub last_total_out: u64,
    pub active_start_ms: u64,
    pub turn_base_out: u64,
    pub samples: Vec<(u64, u64)>, // (ts_ms, total_out)
    pub last_speed_tps: f64,
    pub last_speed_ts_ms: u64,
}

#[derive(Debug, Clone)]
pub enum SpeedDisplay {
    Live(f64),     // 正在实时生成，亮金高亮
    Thinking(f64), // 正在思考/等待首字，显示已等待秒数
    Cached(f64),   // 空闲或工具阶段，暗色定格上次速度
    None,          // 尚无速度数据
}

pub fn now_ms() -> u64 {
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

    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if fs::write(&tmp, out.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp, path).or_else(|_| {
            let res = fs::copy(&tmp, path).map(|_| ());
            let _ = fs::remove_file(&tmp);
            res
        });
    }
}

pub fn is_generating_state(state: &str) -> bool {
    matches!(
        state,
        "working" | "thinking" | "running" | "streaming" | "generating" | "responding"
    )
}

pub fn update_speed_in_memory(
    m: &mut SessionMetrics,
    now: u64,
    agent_state: &str,
    total_out: u64,
    latest_planner_start_ms: Option<u64>,
    fallback_tps: Option<f64>,
) -> SpeedDisplay {
    let state = agent_state.to_ascii_lowercase();
    let generating = is_generating_state(&state);

    if total_out < m.last_total_out {
        *m = SessionMetrics::default();
    }

    if m.last_ts_ms > 0 && now.saturating_sub(m.last_ts_ms) > 600_000 {
        m.active_start_ms = 0;
        m.samples.clear();
    }

    if generating && m.active_start_ms == 0 {
        m.active_start_ms = now;
        m.turn_base_out = total_out;
        m.samples.clear();
        m.samples.push((now, total_out));
    }

    let mut live_now = false;

    if total_out > m.last_total_out {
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

        // 若两步之间跑了耗时工具而 AGY 仍保持 working 状态，利用最新 PLANNER_RESPONSE 起点剥离工具耗时
        let prev_jump_ms = m.samples.last().map(|p| p.0).unwrap_or(0);
        if let Some(p_start) = latest_planner_start_ms {
            if p_start >= prev_jump_ms && p_start < now {
                m.samples.clear();
                m.samples.push((p_start, m.last_total_out));
                m.active_start_ms = p_start;
            }
        }

        m.samples.push((now, total_out));

        let window_cutoff = now.saturating_sub(6_000);
        while m.samples.len() > 2 && m.samples[0].0 < window_cutoff {
            m.samples.remove(0);
        }
        if m.samples.len() > 24 {
            let drain_n = m.samples.len() - 24;
            m.samples.drain(0..drain_n);
        }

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
        live_now = true;
    }

    if !generating {
        m.active_start_ms = 0;
        m.samples.clear();
    }

    if m.last_speed_tps <= 0.0 && total_out > 0 {
        if let Some(fb_tps) = fallback_tps {
            if (0.1..=2500.0).contains(&fb_tps) {
                m.last_speed_tps = fb_tps;
            }
        }
    }

    // 若工作阶段紧跟工具执行（当前距上次出字已超 2s），思考秒数从最新 planner 或上次出字后起算
    let wait_anchor_ms = latest_planner_start_ms
        .filter(|&t| t > m.active_start_ms && t <= now)
        .unwrap_or_else(|| {
            if m.last_speed_ts_ms > m.active_start_ms && m.last_speed_ts_ms <= now {
                m.last_speed_ts_ms
            } else {
                m.active_start_ms
            }
        });

    m.last_ts_ms = now;
    m.last_state = state;
    m.last_total_out = total_out;

    if live_now && m.last_speed_tps > 0.0 {
        SpeedDisplay::Live(m.last_speed_tps)
    } else if generating && wait_anchor_ms > 0 {
        let elapsed_s = now.saturating_sub(wait_anchor_ms) as f64 / 1000.0;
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
    }
}

pub fn update_speed(
    session_id: &str,
    agent_state: &str,
    total_out: u64,
    latest_planner_start_ms: Option<u64>,
    fallback_tps: Option<f64>,
) -> SpeedDisplay {
    let now = now_ms();
    let cache_path = metrics_cache_path();
    let mut store = load_metrics_store(&cache_path);
    let mut m = store.remove(session_id).unwrap_or_default();
    let display = update_speed_in_memory(
        &mut m,
        now,
        agent_state,
        total_out,
        latest_planner_start_ms,
        fallback_tps,
    );
    store.insert(session_id.to_string(), m);
    save_metrics_store(&cache_path, &store, now);
    display
}
