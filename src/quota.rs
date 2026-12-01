// 直连模式配额解析：按当前活跃模型组自动匹配 5 小时剩余额度与周限剩余额度

use crate::json::Json;
use crate::speed::parse_rfc3339_ms;

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaBucket {
    pub remaining_pct: f64,
    pub reset_in_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuotaSummary {
    pub five_hour: Option<QuotaBucket>,
    pub weekly: Option<QuotaBucket>,
}

impl QuotaSummary {
    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.weekly.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelGroup {
    Gemini,
    GeminiFlash,
    ThirdParty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BucketWindow {
    FiveHour,
    Weekly,
}

fn classify_model_group(model_name: &str) -> ModelGroup {
    let m = model_name.to_ascii_lowercase();
    if m.contains("claude")
        || m.contains("opus")
        || m.contains("sonnet")
        || m.contains("haiku")
        || m.contains("gpt")
        || m.contains("openai")
        || m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
    {
        ModelGroup::ThirdParty
    } else if m.contains("gemini") && m.contains("flash") {
        ModelGroup::GeminiFlash
    } else {
        ModelGroup::Gemini
    }
}

fn classify_window(bucket_id: &str, obj: &Json) -> Option<BucketWindow> {
    let win = obj
        .get("window")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let id = bucket_id.to_ascii_lowercase();

    if win == "5h"
        || win.contains("five")
        || id.contains("5h")
        || id.contains("5-h")
        || id.contains("5_h")
        || id.contains("five-hour")
        || id.contains("five_hour")
        || id.contains("fivehour")
    {
        return Some(BucketWindow::FiveHour);
    }
    if win == "weekly" || win == "week" || id.contains("week") || id.contains("7d") {
        return Some(BucketWindow::Weekly);
    }
    None
}

/// 计算 bucket ID 与当前模型组的匹配优先级：0 表示属于其他模型组（禁止混用）
fn group_match_score(bucket_id: &str, group: ModelGroup) -> u8 {
    let id = bucket_id.to_ascii_lowercase();
    let is_3p = id.starts_with("3p")
        || id.contains("claude")
        || id.contains("gpt")
        || id.contains("third-party")
        || id.contains("third_party");
    let is_flash = id.contains("flash");
    let is_gemini = id.contains("gemini") || id.contains("pro") || is_flash;

    match group {
        ModelGroup::ThirdParty => {
            if is_3p {
                3
            } else if !is_gemini {
                1 // 无前缀通用桶兜底
            } else {
                0
            }
        }
        ModelGroup::GeminiFlash => {
            if is_flash {
                4
            } else if id.contains("gemini") && !id.contains("pro") {
                3
            } else if is_gemini {
                2
            } else if !is_3p {
                1
            } else {
                0
            }
        }
        ModelGroup::Gemini => {
            if id.contains("gemini") && !is_flash {
                3
            } else if is_gemini {
                2
            } else if !is_3p {
                1
            } else {
                0
            }
        }
    }
}

fn resolve_reset_secs(obj: &Json, now_ms: u64) -> Option<u64> {
    if let Some(secs) = obj.get("reset_in_seconds").and_then(|v| v.as_u64()) {
        if secs > 0 {
            return Some(secs);
        }
    }
    if let Some(ts_str) = obj.get("reset_time").and_then(|v| v.as_str()) {
        if let Some(reset_ms) = parse_rfc3339_ms(ts_str) {
            if reset_ms > now_ms {
                return Some((reset_ms - now_ms) / 1000);
            }
        }
    }
    None
}

pub fn format_reset_compact(secs: u64) -> String {
    if secs >= 86_400 {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        if hours > 0 {
            format!("{}d{}h", days, hours)
        } else {
            format!("{}d", days)
        }
    } else if secs >= 3_600 {
        let hours = secs / 3_600;
        let mins = (secs % 3_600) / 60;
        if mins > 0 {
            format!("{}h{}m", hours, mins)
        } else {
            format!("{}h", hours)
        }
    } else {
        let mins = (secs / 60).max(1);
        format!("{}m", mins)
    }
}

pub fn extract_quota(
    payload: Option<&Json>,
    model_name: &str,
    now_ms: u64,
) -> Option<QuotaSummary> {
    let quota_map = payload?.get("quota")?.as_obj()?;
    if quota_map.is_empty() {
        return None;
    }

    let group = classify_model_group(model_name);
    let mut best_5h: Option<(u8, QuotaBucket)> = None;
    let mut best_weekly: Option<(u8, QuotaBucket)> = None;

    for (bucket_id, val) in quota_map {
        if val.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let Some(frac) = val.get("remaining_fraction").and_then(|v| v.as_f64()) else {
            continue;
        };
        if !frac.is_finite() {
            continue;
        }
        let Some(window) = classify_window(bucket_id, val) else {
            continue;
        };
        let score = group_match_score(bucket_id, group);
        if score == 0 {
            continue;
        }

        let bucket = QuotaBucket {
            remaining_pct: (frac * 100.0).clamp(0.0, 100.0),
            reset_in_secs: resolve_reset_secs(val, now_ms),
        };

        let slot = match window {
            BucketWindow::FiveHour => &mut best_5h,
            BucketWindow::Weekly => &mut best_weekly,
        };
        let should_replace = match slot {
            None => true,
            Some((prev_score, prev_bucket)) => {
                score > *prev_score
                    || (score == *prev_score && bucket.remaining_pct < prev_bucket.remaining_pct)
            }
        };
        if should_replace {
            *slot = Some((score, bucket));
        }
    }

    let summary = QuotaSummary {
        five_hour: best_5h.map(|(_, b)| b),
        weekly: best_weekly.map(|(_, b)| b),
    };
    (!summary.is_empty()).then_some(summary)
}
