// agy-statusline: 零依赖 Rust 原生 Antigravity CLI (agy) 实时双行仪表盘状态栏
// 支持：登录直连 / 各类网关精准识别、模型与思考强度、去工具耗时污染的 Token 速度、Token 消耗与缓存率、自适应双行进度条

#[path = "src/json.rs"]
mod json;
#[path = "src/ansi.rs"]
mod ansi;
#[path = "src/route.rs"]
mod route;
#[path = "src/speed.rs"]
mod speed;
#[path = "src/quota.rs"]
mod quota;
#[path = "src/render.rs"]
mod render;

use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use json::{parse_json, read_json_file, Json};
use quota::extract_quota;
use render::{render_dashboard, DashboardInput};
use route::{detect_route, RouteMode};
use speed::{now_ms, read_transcript_tail, update_speed};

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

fn infer_context_window(model_name: &str, cli_settings: Option<&Json>) -> u64 {
    // 优先从 settings.json 的 customModelsConfig 精确查找自定义模型的 maxTokens
    if let Some(custom_models) = cli_settings
        .and_then(|c| c.get("customModelsConfig"))
        .and_then(|cm| cm.get("customModels"))
        .and_then(|m| m.as_obj())
    {
        let stripped = model_name.strip_prefix("[Gateway] ").unwrap_or(model_name);
        if let Some(entry) = custom_models.get(stripped).or_else(|| {
            custom_models.values().find(|v| {
                v.get("label").and_then(|l| l.as_str()) == Some(model_name)
            })
        }) {
            if let Some(max_tok) = entry.get("maxTokens").and_then(|v| v.as_u64()) {
                if max_tok > 0 {
                    return max_tok;
                }
            }
        }
    }

    let m = model_name.to_ascii_lowercase();
    if m.is_empty() {
        return 0;
    }
    if m.contains("gemini") || m.contains("gpt-4.1") {
        return 1_048_576;
    }
    if m.contains("claude") {
        return if m.contains("1m") { 1_000_000 } else { 200_000 };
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

fn main() {
    let mut input = String::new();
    let _ = io::stdin().read_to_string(&mut input);
    let payload = parse_json(input.trim());
    let p = payload.as_ref();

    let home = home_dir();
    let cli_settings = read_json_file(&home.join(".gemini").join("antigravity-cli").join("settings.json"));
    let user_settings = read_json_file(&home.join(".antigravity").join("settings.json"));

    let route = detect_route(p, cli_settings.as_ref(), user_settings.as_ref());

    let term_width = p
        .and_then(|j| j.get("terminal_width"))
        .and_then(|v| v.as_u64())
        .unwrap_or(110) as usize;

    let agent_state = p
        .and_then(|j| j.get("agent_state"))
        .and_then(|v| v.as_str())
        .unwrap_or("idle");

    let tool_confirm_pending = p
        .and_then(|j| j.get("tool_confirmation_pending"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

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

    let cw = p.and_then(|j| j.get("context_window"));
    let mut window_size = cw.and_then(|c| c.get("context_window_size")).and_then(|v| v.as_u64()).unwrap_or(0);
    let mut used_pct_opt = cw.and_then(|c| c.get("used_percentage")).and_then(|v| v.as_f64());
    let mut total_in = cw.and_then(|c| c.get("total_input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);
    let mut total_out = cw.and_then(|c| c.get("total_output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);

    let cur = cw.and_then(|c| c.get("current_usage"));
    let mut cur_in = cur.and_then(|u| u.get("input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);
    let mut cur_out = cur.and_then(|u| u.get("output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);
    let mut cur_cache_read = cur.and_then(|u| u.get("cache_read_input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);
    let cur_cache_create = cur.and_then(|u| u.get("cache_creation_input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0);

    // 读取 transcript 尾部：既用于缺失字段兜底，也用于获取最新一步起点以剥离工具执行耗时
    let transcript_fb = read_transcript_tail(transcript_path);
    if let Some(ref fb) = transcript_fb {
        if model_name.is_empty() && !fb.model.is_empty() {
            model_name = fb.model.clone();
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

    if model_name.is_empty() {
        model_name = cli_settings
            .as_ref()
            .and_then(|c| c.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("未知模型")
            .to_string();
    }

    if window_size == 0 {
        window_size = infer_context_window(&model_name, cli_settings.as_ref());
    }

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

    let cache_denom = cur_in.saturating_add(cur_cache_read).saturating_add(cur_cache_create);
    let cache_hit_pct = if cur_cache_read > 0 && cache_denom > 0 {
        Some((cur_cache_read as f64) * 100.0 / (cache_denom as f64))
    } else {
        None
    };

    let cost_usd = p
        .and_then(|j| j.get("cost"))
        .and_then(|c| c.get("total_usd"))
        .and_then(|v| v.as_f64())
        .filter(|v| *v >= 0.001);

    let speed = update_speed(
        session_id,
        agent_state,
        total_out,
        transcript_fb.as_ref().and_then(|fb| fb.latest_planner_start_ms),
        transcript_fb.as_ref().and_then(|fb| fb.last_completed_tps),
    );

    // 仅在登录直连模式（且非认证过渡态）提取 5 小时与周限剩余额度，网关与 API Key 模式不显示
    let is_auth_transition = matches!(
        agent_state.to_ascii_lowercase().as_str(),
        "authenticating" | "initializing"
    );
    let quota_summary = if matches!(route, RouteMode::Direct(_)) && !is_auth_transition {
        extract_quota(p, &model_name, now_ms())
    } else {
        None
    };

    let output = render_dashboard(&DashboardInput {
        route: &route,
        model_name: &model_name,
        effort,
        agent_state,
        tool_confirm_pending,
        speed: &speed,
        used_tokens,
        window_size,
        used_pct,
        total_in,
        total_out,
        cache_hit_pct,
        quota: quota_summary.as_ref(),
        cost_usd,
        term_width,
    });
    let _ = io::stdout().write_all(output.as_bytes());
}

#[cfg(test)]
#[path = "src/tests.rs"]
mod tests;
