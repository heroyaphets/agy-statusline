// 通道模式识别：严格对齐 AGY 官方认证与网关激活条件

use std::env;
use crate::ansi::truncate_str;
use crate::json::Json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteMode {
    Gateway(String), // 网关 + host（可为空）
    ApiKey(String),  // 官方 API Key 直连模式（如 Gemini API）
    Direct(String),  // OAuth / ADC / GCP 直连 + 等级标签（可为空）
}

#[derive(Debug, Clone, Default)]
pub struct RouteEnv {
    pub agy_llm_gateway_url: Option<String>,
    pub google_gemini_base_url: Option<String>,
    pub google_vertex_base_url: Option<String>,
    pub user_gemini_base_url: Option<String>, // Windows 用户级持久环境变量（透传本地 thinking-proxy）
    pub agy_adc_auth: bool,
    pub use_vertex_ai: bool,
}

impl RouteEnv {
    pub fn from_process() -> Self {
        let google_gemini_base_url = non_empty_env("GOOGLE_GEMINI_BASE_URL");
        let user_gemini_base_url = if google_gemini_base_url
            .as_deref()
            .map(is_local_proxy_url)
            .unwrap_or(false)
        {
            read_windows_user_env("GOOGLE_GEMINI_BASE_URL")
        } else {
            None
        };

        Self {
            agy_llm_gateway_url: non_empty_env("AGY_LLM_GATEWAY_URL"),
            google_gemini_base_url,
            google_vertex_base_url: non_empty_env("GOOGLE_VERTEX_BASE_URL"),
            user_gemini_base_url,
            agy_adc_auth: is_truthy_env("AGY_ADC_AUTH"),
            use_vertex_ai: is_truthy_env("GOOGLE_GENAI_USE_VERTEXAI"),
        }
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn is_truthy_env(name: &str) -> bool {
    non_empty_env(name)
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

pub fn extract_host(url: &str) -> String {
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

/// 判断是否为本地启动器（如 thinking-proxy.mjs）生成的回环转发地址 http://127.0.0.1:<port>/<uuid>
fn is_local_proxy_url(url: &str) -> bool {
    let s = url.trim();
    let Some(rest) = s.strip_prefix("http://127.0.0.1:").or_else(|| s.strip_prefix("http://localhost:")) else {
        return false;
    };
    let Some((_, path)) = rest.split_once('/') else {
        return false;
    };
    let seg = path.split('/').next().unwrap_or("");
    seg.len() == 36 && seg.chars().filter(|&c| c == '-').count() == 4
}

#[cfg(windows)]
fn read_windows_user_env(name: &str) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const HKEY_CURRENT_USER: isize = -2147483647i32 as isize; // 0x80000001
    const RRF_RT_REG_SZ_OR_EXPAND: u32 = 0x0000_0006;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut u8,
            pcb_data: *mut u32,
        ) -> i32;
    }

    let subkey: Vec<u16> = std::ffi::OsStr::new("Environment")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val_name.as_ptr(),
            RRF_RT_REG_SZ_OR_EXPAND,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != 0 || byte_len < 2 || byte_len > 8192 {
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let status2 = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val_name.as_ptr(),
            RRF_RT_REG_SZ_OR_EXPAND,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut actual_bytes,
        )
    };
    if status2 != 0 {
        return None;
    }
    let u16_len = (actual_bytes as usize / 2).min(buf.len());
    let trimmed_len = buf[..u16_len].iter().position(|&c| c == 0).unwrap_or(u16_len);
    let s = OsString::from_wide(&buf[..trimmed_len]).to_string_lossy().trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(not(windows))]
fn read_windows_user_env(_name: &str) -> Option<String> {
    None
}

fn resolve_gemini_gateway_host(env_vars: &RouteEnv) -> String {
    if let Some(ref url) = env_vars.google_gemini_base_url {
        if is_local_proxy_url(url) {
            if let Some(ref upstream) = env_vars.user_gemini_base_url {
                if !is_local_proxy_url(upstream) {
                    let h = extract_host(upstream);
                    if !h.is_empty() {
                        return h;
                    }
                }
            }
        }
        return extract_host(url);
    }
    String::new()
}

pub fn simplify_plan_tier(raw: &str) -> String {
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

pub fn detect_route_with_env(
    payload: Option<&Json>,
    cli_settings: Option<&Json>,
    user_settings: Option<&Json>,
    env_vars: &RouteEnv,
) -> RouteMode {
    // 1. Enterprise LLM Gateway 环境变量优先级最高（AGY 全局生效）
    if let Some(ref url) = env_vars.agy_llm_gateway_url {
        return RouteMode::Gateway(extract_host(url));
    }

    // 2. 配置文件中的显式 gateway 对象（必须未被 enabled: false 禁用）
    for cfg in [cli_settings, user_settings].into_iter().flatten() {
        if let Some(gw) = cfg.get("gateway") {
            let enabled = gw.get("enabled").and_then(|v| v.as_bool());
            if enabled == Some(false) {
                continue;
            }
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

    // 3. Gemini Provider / API Key 模式：
    // AGY 官方规则：仅当 settings.json 设置 modelProvider == "gemini"（或命令行 --settings 激活了 [Gateway] 模型）时，
    // 才会读取 GEMINI_API_KEY 和 GOOGLE_GEMINI_BASE_URL；OAuth 登录时残留环境变量完全不生效。
    let model_provider = cli_settings
        .and_then(|c| c.get("modelProvider"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let auth_type = user_settings
        .or(cli_settings)
        .and_then(|c| c.get("auth"))
        .and_then(|a| a.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let active_model_label = payload
        .and_then(|p| p.get("model"))
        .and_then(|m| m.get("display_name").or_else(|| m.get("id")))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if model_provider == "gemini" || auth_type == "gemini-api-key" {
        if env_vars.google_gemini_base_url.is_some() {
            return RouteMode::Gateway(resolve_gemini_gateway_host(env_vars));
        }
        return RouteMode::ApiKey("Gemini API".to_string());
    }

    if active_model_label.starts_with("[Gateway] ") {
        return RouteMode::Gateway(resolve_gemini_gateway_host(env_vars));
    }

    // 4. Google Cloud / Vertex AI / ADC 模式：仅在此模式下才消费 GOOGLE_VERTEX_BASE_URL
    let has_gcp_project = cli_settings
        .or(user_settings)
        .and_then(|c| c.get("gcp"))
        .and_then(|g| g.get("project"))
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if env_vars.agy_adc_auth
        || env_vars.use_vertex_ai
        || has_gcp_project
        || matches!(auth_type.as_str(), "oauth-business" | "agent-platform")
    {
        if let Some(ref v_url) = env_vars.google_vertex_base_url {
            return RouteMode::Gateway(extract_host(v_url));
        }
        let plan_tier = payload
            .and_then(|p| p.get("plan_tier"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !plan_tier.is_empty() {
            return RouteMode::Direct(simplify_plan_tier(plan_tier));
        }
        return RouteMode::Direct(if env_vars.agy_adc_auth { "ADC".into() } else { "GCP".into() });
    }

    // 5. 默认 Google OAuth 登录直连（忽略本机保留的 GOOGLE_GEMINI_BASE_URL / GEMINI_API_KEY）
    let plan_tier = payload
        .and_then(|p| p.get("plan_tier"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    RouteMode::Direct(simplify_plan_tier(plan_tier))
}

pub fn detect_route(
    payload: Option<&Json>,
    cli_settings: Option<&Json>,
    user_settings: Option<&Json>,
) -> RouteMode {
    let env_vars = RouteEnv::from_process();
    detect_route_with_env(payload, cli_settings, user_settings, &env_vars)
}
