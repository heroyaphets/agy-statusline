// 核心回归测试：覆盖路由全场景切换、工具耗时剥离、状态徽标与列宽自适应

use crate::ansi::{format_context_pair, visible_width};
use crate::json::parse_json;
use crate::render::{render_dashboard, render_state_badge, DashboardInput};
use crate::route::{detect_route_with_env, RouteEnv, RouteMode};
use crate::speed::{parse_rfc3339_ms, update_speed_in_memory, SessionMetrics, SpeedDisplay};

#[test]
fn oauth_direct_ignores_residual_gemini_gateway_env() {
    // 复现本机场景：settings.json 无 modelProvider，但系统环境变量残留 GOOGLE_GEMINI_BASE_URL + GEMINI_API_KEY
    let payload = parse_json(r#"{"plan_tier":"Pro","email":"user@gmail.com","model":{"display_name":"Gemini 4 Carbon (High)"}}"#);
    let cli_cfg = parse_json(r#"{"model":"Gemini 4 Carbon (High)","customModelsConfig":{"customModels":{}}}"#);
    let env_vars = RouteEnv {
        google_gemini_base_url: Some("https://sub2.phets.online".into()),
        ..RouteEnv::default()
    };
    assert_eq!(
        detect_route_with_env(payload.as_ref(), cli_cfg.as_ref(), None, &env_vars),
        RouteMode::Direct("Pro".into())
    );

    // 启动早期尚未拿到 plan_tier / email 时，也必须保持直连而非误判为 API Key 或网关
    let early_payload = parse_json(r#"{"agent_state":"authenticating"}"#);
    assert_eq!(
        detect_route_with_env(early_payload.as_ref(), cli_cfg.as_ref(), None, &env_vars),
        RouteMode::Direct(String::new())
    );
}

#[test]
fn gemini_provider_activates_gateway_and_unwraps_local_thinking_proxy() {
    let payload = parse_json(r#"{"model":{"display_name":"[Gateway] gemini-4-neon-xhigh"}}"#);
    let cli_cfg = parse_json(r#"{"modelProvider":"gemini","model":"[Gateway] gemini-4-neon-xhigh"}"#);

    // 1. 经 launch.mjs 改写为本地回环 UUID 代理时，自动还原真实上游域名
    let proxied_env = RouteEnv {
        google_gemini_base_url: Some("http://127.0.0.1:54321/12345678-abcd-ef01-2345-6789abcdef01".into()),
        user_gemini_base_url: Some("https://sub2.phets.online/v1".into()),
        ..RouteEnv::default()
    };
    assert_eq!(
        detect_route_with_env(payload.as_ref(), cli_cfg.as_ref(), None, &proxied_env),
        RouteMode::Gateway("sub2.phets.online".into())
    );

    // 2. modelProvider == "gemini" 且无自定义 URL 时识别为官方 Gemini API
    let official_key_env = RouteEnv::default();
    let non_gw_payload = parse_json(r#"{"model":{"display_name":"gemini-2.5-pro"}}"#);
    assert_eq!(
        detect_route_with_env(non_gw_payload.as_ref(), cli_cfg.as_ref(), None, &official_key_env),
        RouteMode::ApiKey("Gemini API".into())
    );
}

#[test]
fn enterprise_gateway_and_disabled_gateway_object_behave_accurately() {
    let payload = parse_json(r#"{"plan_tier":"Pro"}"#);
    // gateway.enabled == false 时必须忽略
    let disabled_gw_cfg = parse_json(r#"{"gateway":{"enabled":false,"url":"https://old.example.com"}}"#);
    assert_eq!(
        detect_route_with_env(payload.as_ref(), disabled_gw_cfg.as_ref(), None, &RouteEnv::default()),
        RouteMode::Direct("Pro".into())
    );

    // AGY_LLM_GATEWAY_URL 环境变量优先级最高
    let ent_env = RouteEnv {
        agy_llm_gateway_url: Some("https://gateway.example.com/v1".into()),
        ..RouteEnv::default()
    };
    assert_eq!(
        detect_route_with_env(payload.as_ref(), disabled_gw_cfg.as_ref(), None, &ent_env),
        RouteMode::Gateway("gateway.example.com".into())
    );
}

#[test]
fn state_badges_cover_tool_use_reviewing_and_confirm() {
    assert!(render_state_badge("tool_use", false).contains("工具"));
    assert!(render_state_badge("reviewing", false).contains("待审阅"));
    assert!(render_state_badge("initializing", false).contains("初始化"));
    assert!(render_state_badge("idle", true).contains("待确认"));
}

#[test]
fn rfc3339_and_tool_gap_stripping_preserve_accurate_speed() {
    assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    let t0 = parse_rfc3339_ms("2026-11-26T09:00:00Z").unwrap();
    let t1 = t0 + 5_000; // 第 1 步 5s 输出 500 tok -> 100 tok/s
    let mut m = SessionMetrics::default();

    let _ = update_speed_in_memory(&mut m, t0, "working", 1000, Some(t0), None);
    let d1 = update_speed_in_memory(&mut m, t1, "working", 1500, Some(t0), None);
    match d1 {
        SpeedDisplay::Live(v) => assert!((v - 100.0).abs() < 0.5, "got {}", v),
        other => panic!("expected Live, got {:?}", other),
    }

    // 模拟工具执行 25s 期间 AGY 仍保持 working，随后在 t0+30s 启动第 2 步并在 t0+34s 输出 400 tok (100 tok/s)
    let p2_start = t0 + 30_000;
    let t2_end = t0 + 34_000;
    let d2 = update_speed_in_memory(&mut m, t2_end, "working", 1900, Some(p2_start), None);
    match d2 {
        SpeedDisplay::Live(v) => assert!((v - 100.0).abs() < 1.0, "tool time leaked into speed: {}", v),
        other => panic!("expected Live, got {:?}", other),
    }
}

#[test]
fn context_pair_and_line_widths_never_overflow() {
    let (used_s, lim_s) = format_context_pair(1_027_604, 1_048_576);
    assert_eq!(used_s, "1.0M");
    assert_eq!(lim_s, "1.0M");

    for width in [48usize, 62, 74, 85, 96, 120] {
        let out = render_dashboard(&DashboardInput {
            route: &RouteMode::Gateway("sub2.phets.online".into()),
            model_name: "[Gateway] gemini-4-hydrogen-tiered-xhigh",
            effort: "xhigh",
            agent_state: "tool_use",
            tool_confirm_pending: false,
            speed: &SpeedDisplay::Live(128.4),
            used_tokens: 1_027_604,
            window_size: 1_048_576,
            used_pct: Some(98.0),
            total_in: 1_250_000,
            total_out: 185_000,
            cache_hit_pct: Some(98.14),
            cost_usd: Some(12.34),
            term_width: width,
        });
        for line in out.lines() {
            assert!(
                visible_width(line) <= width,
                "width={} overflowed ({}): {}",
                width,
                visible_width(line),
                line
            );
        }
    }
}
