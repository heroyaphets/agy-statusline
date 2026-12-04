// 直连模式配额解析与跨窗口实时同步：
// 1. 按当前活跃模型组自动匹配 5 小时与周限剩余额度及重置倒计时
// 2. 通过按账号隔离的轻量共享缓存，解决多开 agy 窗口空闲时各自持有旧快照不同步的问题

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::json::{json_escape, read_json_file, Json};
use crate::speed::parse_rfc3339_ms;

const RESET_JITTER_MS: u64 = 120_000;
const CACHE_TTL_MS: u64 = 24 * 3600 * 1000;
const UNSET_FULL_OVERRIDE_WINDOW_MS: u64 = 120_000; // 未初始化 100%（1970-01-01）仅在 2 分钟内借用同账号刚刷新的缓存，避免长久锁死
const CROSS_ACCT_RESET_TOL_MS: u64 = 2_000;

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredQuota {
    pub remaining_fraction: f64,
    pub reset_time_ms: u64,
    pub updated_at_ms: u64,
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
                1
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

fn resolve_reset_time_ms(obj: &Json, now_ms: u64) -> u64 {
    if let Some(ts_str) = obj.get("reset_time").and_then(|v| v.as_str()) {
        if let Some(reset_ms) = parse_rfc3339_ms(ts_str) {
            // reset_time 存在且非 Unix 零点时以绝对时间为准；已过期直接返回 0，绝不回退到可能陈旧的 reset_in_seconds
            if reset_ms > 0 {
                return if reset_ms > now_ms { reset_ms } else { 0 };
            }
            return 0;
        }
    }
    if let Some(secs) = obj.get("reset_in_seconds").and_then(|v| v.as_u64()) {
        if secs > 0 {
            return now_ms.saturating_add(secs.saturating_mul(1000));
        }
    }
    0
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

fn quota_cache_path() -> PathBuf {
    env::temp_dir().join("agy_statusline_quota.json")
}

fn load_quota_store(path: &Path) -> BTreeMap<String, StoredQuota> {
    let mut store = BTreeMap::new();
    let Some(Json::Obj(root)) = read_json_file(path) else {
        return store;
    };
    for (key, val) in root {
        let Some(obj) = val.as_obj() else { continue };
        let Some(frac) = obj.get("remaining_fraction").and_then(|v| v.as_f64()) else {
            continue;
        };
        if !frac.is_finite() {
            continue;
        }
        store.insert(
            key,
            StoredQuota {
                remaining_fraction: frac.clamp(0.0, 1.0),
                reset_time_ms: obj.get("reset_time_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                updated_at_ms: obj.get("updated_at_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            },
        );
    }
    store
}

fn save_quota_store(path: &Path, store: &BTreeMap<String, StoredQuota>, now_ms: u64) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let cutoff = now_ms.saturating_sub(CACHE_TTL_MS);
    let mut entries: Vec<(&String, &StoredQuota)> = store
        .iter()
        .filter(|(k, q)| !k.starts_with("default|") && q.updated_at_ms >= cutoff)
        .collect();
    entries.sort_by(|a, b| b.1.updated_at_ms.cmp(&a.1.updated_at_ms));
    entries.truncate(32);

    let mut out = String::from("{");
    for (idx, (k, q)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&json_escape(k));
        out.push_str(&format!(
            ":{{\"remaining_fraction\":{:.6},\"reset_time_ms\":{},\"updated_at_ms\":{}}}",
            q.remaining_fraction, q.reset_time_ms, q.updated_at_ms
        ));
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

/// 合并当前窗口收到的配额与跨窗口共享缓存，返回真实最新值及缓存是否需要更新。
/// 核心不变量：
/// 1. 瞬态 100% + 未来重置时间占位（如启动期 now+7d 默认桶）绝不覆盖未到期的真实消耗周期；
/// 2. 未初始化 100%（reset=0 / 1970-01-01）仅在缓存于 2 分钟内刚更新过时暂借缓存，绝不长久锁死新号或重置号；
/// 3. 同一未到期重置周期内取更低剩余额度，实现多开窗口同账号实时同步；
/// 4. 其他情况（新周期、自愈覆盖、过期缓存）一律信任实时上报。
pub fn merge_quota_snapshot(
    incoming: StoredQuota,
    cached: Option<StoredQuota>,
    now_ms: u64,
) -> (StoredQuota, bool) {
    let Some(c) = cached else {
        return (incoming, true);
    };

    let cache_expired = now_ms.saturating_sub(c.updated_at_ms) > CACHE_TTL_MS
        || (c.reset_time_ms > 0 && now_ms >= c.reset_time_ms);
    if cache_expired {
        return (incoming, true);
    }

    let cache_has_consumption = c.remaining_fraction < 0.999;
    let cache_is_unexpired = c.reset_time_ms > now_ms;
    let cache_recently_active = now_ms.saturating_sub(c.updated_at_ms) <= UNSET_FULL_OVERRIDE_WINDOW_MS;

    // 1. 缓存正处于未到期真实消耗周期：
    if cache_has_consumption && cache_is_unexpired {
        // 1a. 瞬态占位：100% 且带未来重置时间（如 now+7d），不可能在当前周期到期前提前重置 -> 拒绝
        if incoming.remaining_fraction >= 0.9999 && incoming.reset_time_ms > now_ms {
            return (c, false);
        }
        // 1b. 旧窗口已过期快照，或同账号刚启动瞬间的未初始化 100%（reset=0，仅限缓存 2 分钟内活跃） -> 借用缓存
        let incoming_expired_with_data = incoming.reset_time_ms == 0 && incoming.remaining_fraction < 0.999;
        let incoming_unset_full = incoming.remaining_fraction >= 0.9999 && incoming.reset_time_ms == 0;
        if incoming_expired_with_data || (incoming_unset_full && cache_recently_active) {
            return (c, false);
        }
    }

    // 2. 同一未到期重置周期内额度单调递减：数值更低的一方一定更新
    let same_active_cycle = cache_is_unexpired
        && incoming.reset_time_ms > now_ms
        && c.reset_time_ms.abs_diff(incoming.reset_time_ms) <= RESET_JITTER_MS;
    if same_active_cycle && c.remaining_fraction + 1e-6 < incoming.remaining_fraction {
        let merged = StoredQuota {
            remaining_fraction: c.remaining_fraction,
            reset_time_ms: c.reset_time_ms.max(incoming.reset_time_ms),
            updated_at_ms: c.updated_at_ms,
        };
        return (merged, false);
    }

    // 3. 其他情况（新周期、服务端真实下调、超过保护窗的 100% 或自愈覆盖旧占位）一律信任实时上报
    let changed = (incoming.remaining_fraction - c.remaining_fraction).abs() > 1e-6
        || incoming.reset_time_ms != c.reset_time_ms;
    (incoming, changed)
}

/// 检测 AGY 原地 /logout -> 切新号瞬间，新 email 夹带旧账号内存配额的串号残留：
/// 若另一个不同账号在缓存中已拥有完全相同的 (reset_time_ms, remaining_fraction) 真实消耗记录，则判定为串号残留。
fn is_cross_account_carryover(
    store: &BTreeMap<String, StoredQuota>,
    account_norm: &str,
    bucket_id_lower: &str,
    incoming: StoredQuota,
    now_ms: u64,
) -> bool {
    if account_norm.is_empty() || incoming.reset_time_ms == 0 || incoming.remaining_fraction >= 0.999 {
        return false;
    }
    let suffix = format!("|{}", bucket_id_lower);
    for (k, other) in store {
        if !k.ends_with(&suffix) {
            continue;
        }
        let other_acct = &k[..k.len() - suffix.len()];
        if other_acct.is_empty() || other_acct == "default" || other_acct == account_norm {
            continue;
        }
        if other.reset_time_ms == 0 || other.remaining_fraction >= 0.999 {
            continue;
        }
        if now_ms.saturating_sub(other.updated_at_ms) > CACHE_TTL_MS {
            continue;
        }
        let same_reset = other.reset_time_ms.abs_diff(incoming.reset_time_ms) <= CROSS_ACCT_RESET_TOL_MS;
        let same_frac = (other.remaining_fraction - incoming.remaining_fraction).abs() < 1e-4;
        if same_reset && same_frac {
            return true;
        }
    }
    false
}

fn cache_key(account_norm: &str, bucket_id_lower: &str) -> String {
    format!("{}|{}", account_norm, bucket_id_lower)
}

pub fn extract_quota_with_store(
    payload: Option<&Json>,
    model_name: &str,
    account_key: &str,
    now_ms: u64,
    store: &mut BTreeMap<String, StoredQuota>,
) -> (Option<QuotaSummary>, bool) {
    let Some(quota_map) = payload.and_then(|p| p.get("quota")).and_then(|q| q.as_obj()) else {
        return (None, false);
    };
    if quota_map.is_empty() {
        return (None, false);
    }

    let account_norm = account_key.trim().to_ascii_lowercase();
    let can_sync_cache = !account_norm.is_empty();
    let group = classify_model_group(model_name);
    let mut best_5h: Option<(u8, QuotaBucket)> = None;
    let mut best_weekly: Option<(u8, QuotaBucket)> = None;
    let mut store_dirty = false;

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

        let bucket_lower = bucket_id.to_ascii_lowercase();
        let incoming = StoredQuota {
            remaining_fraction: frac.clamp(0.0, 1.0),
            reset_time_ms: resolve_reset_time_ms(val, now_ms),
            updated_at_ms: now_ms,
        };

        let effective = if can_sync_cache {
            let key = cache_key(&account_norm, &bucket_lower);
            let existing = store.get(&key).copied();
            // 仅当新号尚无同周期缓存且收到了与另一账号完全一致的真实消耗指纹时，拦截串号残留
            let own_cycle_matches = existing
                .map(|e| e.reset_time_ms > 0 && e.reset_time_ms.abs_diff(incoming.reset_time_ms) <= RESET_JITTER_MS)
                .unwrap_or(false);
            if !own_cycle_matches
                && is_cross_account_carryover(store, &account_norm, &bucket_lower, incoming, now_ms)
            {
                match existing.filter(|e| e.reset_time_ms == 0 || e.reset_time_ms > now_ms) {
                    Some(prev) => prev,
                    None => continue, // 等待 AGY 刷新出新号自己的真实配额
                }
            } else {
                let (merged, changed) = merge_quota_snapshot(incoming, existing, now_ms);
                if changed {
                    store.insert(key, merged);
                    store_dirty = true;
                }
                merged
            }
        } else {
            // 未带 email（如 /logout 过渡态）绝不读写共享缓存
            incoming
        };

        let score = group_match_score(bucket_id, group);
        if score == 0 {
            continue;
        }

        let reset_in_secs = (effective.reset_time_ms > now_ms)
            .then(|| (effective.reset_time_ms - now_ms) / 1000);
        let bucket = QuotaBucket {
            remaining_pct: (effective.remaining_fraction * 100.0).clamp(0.0, 100.0),
            reset_in_secs,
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
    ((!summary.is_empty()).then_some(summary), store_dirty)
}

pub fn extract_quota(
    payload: Option<&Json>,
    model_name: &str,
    now_ms: u64,
) -> Option<QuotaSummary> {
    let account_key = payload
        .and_then(|p| p.get("email"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let cache_path = quota_cache_path();
    let mut store = load_quota_store(&cache_path);
    let (summary, dirty) = extract_quota_with_store(payload, model_name, account_key, now_ms, &mut store);
    if dirty {
        save_quota_store(&cache_path, &store, now_ms);
    }
    summary
}
