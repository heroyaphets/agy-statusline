// 核心回归测试：覆盖路由全场景切换、工具耗时剥离、状态徽标与列宽自适应

use std::collections::BTreeMap;

use crate::ansi::{format_context_pair, visible_width};
use crate::json::parse_json;
use crate::quota::{extract_quota_with_store, merge_quota_snapshot, StoredQuota};
use crate::render::{render_dashboard, render_state_badge, DashboardInput};
use crate::route::{detect_route_with_env, RouteEnv, RouteMode};
use crate::speed::{parse_rfc3339_ms, update_speed_in_memory, SessionMetrics, SpeedDisplay};

#[test]
fn oauth_direct_ignores_residual_gemini_gateway_env() {
    // 复现本机场景：settings.json 无 modelProvider，但系统环境变量残留 GOOGLE_GEMINI_BASE_URL + GEMINI_API_KEY
    let payload = parse_json(r#"{"plan_tier":"Pro","email":"user@gmail.com","model":{"display_name":"Gemini 4 Carbon (High)"}}"#);
    let cli_cfg = parse_json(r#"{"model":"Gemini 4 Carbon (High)","customModelsConfig":{"customModels":{}}}"#);
    let env_vars = RouteEnv {
        google_gemini_base_url: Some("https://proxy.example.com".into()),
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
        user_gemini_base_url: Some("https://proxy.example.com/v1".into()),
        ..RouteEnv::default()
    };
    assert_eq!(
        detect_route_with_env(payload.as_ref(), cli_cfg.as_ref(), None, &proxied_env),
        RouteMode::Gateway("proxy.example.com".into())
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
            route: &RouteMode::Gateway("proxy.example.com".into()),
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
            quota: None,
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

#[test]
fn quota_matches_active_model_group_shows_both_resets_and_hides_in_gateway_mode() {
    let payload = parse_json(
        r#"{
            "email": "test@gmail.com",
            "quota": {
                "gemini-5h": { "remaining_fraction": 0.841134, "reset_time": "2026-12-02T05:21:26Z" },
                "gemini-weekly": { "remaining_fraction": 0.933634, "reset_time": "2026-12-08T08:43:09Z" },
                "3p-5h": { "remaining_fraction": 0.15, "reset_in_seconds": 8100 },
                "3p-weekly": { "remaining_fraction": 0.42, "reset_time": "2026-12-08T08:43:09Z" }
            }
        }"#,
    );
    let now = parse_rfc3339_ms("2026-12-02T02:21:26Z").unwrap();
    let mut store = BTreeMap::new();

    // 1. Gemini 模型精确命中 gemini-5h (84.11%, 3h) 与 gemini-weekly (93.36%, 6d6h)
    let (q_gem_opt, dirty1) =
        extract_quota_with_store(payload.as_ref(), "Gemini 4 Neon (XHigh)", "test@gmail.com", now, &mut store);
    assert!(dirty1);
    let q_gem = q_gem_opt.unwrap();
    assert!((q_gem.five_hour.as_ref().unwrap().remaining_pct - 84.1134).abs() < 0.01);
    assert_eq!(q_gem.five_hour.as_ref().unwrap().reset_in_secs, Some(10800));
    assert!((q_gem.weekly.as_ref().unwrap().remaining_pct - 93.3634).abs() < 0.01);

    // 2. Claude/GPT 模型精确切换到 3p-5h (15%) 与 3p-weekly (42%)
    let (q_3p_opt, _) =
        extract_quota_with_store(payload.as_ref(), "Claude Opus 5.5", "test@gmail.com", now, &mut store);
    let q_3p = q_3p_opt.unwrap();
    assert_eq!(q_3p.five_hour.as_ref().unwrap().remaining_pct.round() as u32, 15);
    assert_eq!(q_3p.weekly.as_ref().unwrap().remaining_pct.round() as u32, 42);

    // 3. 直连模式输出 3 行（╭─ / ├─ / ╰─），第 3 行独立展示 5h 与周额度及重置倒计时，各宽度均不溢出
    for width in [48usize, 62, 74, 96, 120] {
        let out_direct = render_dashboard(&DashboardInput {
            route: &RouteMode::Direct("Ultra".into()),
            model_name: "Gemini 4 Neon (XHigh)",
            effort: "xhigh",
            agent_state: "idle",
            tool_confirm_pending: false,
            speed: &SpeedDisplay::Cached(72.5),
            used_tokens: 401_000,
            window_size: 1_048_576,
            used_pct: Some(38.2),
            total_in: 401_000,
            total_out: 386_000,
            cache_hit_pct: Some(99.43),
            quota: Some(&q_gem),
            cost_usd: None,
            term_width: width,
        });
        let lines: Vec<&str> = out_direct.lines().collect();
        assert_eq!(lines.len(), 3, "direct mode with quota must render 3 lines at width={}", width);
        assert!(lines[1].contains("├─"), "line 2 should use ├─ when line 3 exists");
        assert!(lines[2].contains("╰─"), "line 3 should use ╰─");
        for line in &lines {
            assert!(visible_width(line) <= width, "direct width={} overflowed: {}", width, line);
        }
        if width >= 62 {
            assert!(lines[2].contains("5h额度") && lines[2].contains("84.11%") && lines[2].contains("(3h后重置)"));
            assert!(lines[2].contains("周额度") && lines[2].contains("93.36%") && lines[2].contains("(6d6h后重置)"));
        } else {
            assert!(lines[2].contains("5h") && lines[2].contains("(3h)"));
            assert!(lines[2].contains("周") && lines[2].contains("(6d6h)"));
        }
    }

    // 4. 网关模式与 API Key 模式严格保持 2 行（╭─ / ╰─），即使传入 quota 也绝不显示第 3 行
    for route in [RouteMode::Gateway("proxy.example.com".into()), RouteMode::ApiKey("Gemini API".into())] {
        let out_gw = render_dashboard(&DashboardInput {
            route: &route,
            model_name: "gemini-4-neon-xhigh",
            effort: "xhigh",
            agent_state: "idle",
            tool_confirm_pending: false,
            speed: &SpeedDisplay::Cached(85.0),
            used_tokens: 386_000,
            window_size: 1_048_576,
            used_pct: Some(36.8),
            total_in: 142_000,
            total_out: 18_400,
            cache_hit_pct: Some(89.09),
            quota: Some(&q_gem),
            cost_usd: Some(0.42),
            term_width: 130,
        });
        let gw_lines: Vec<&str> = out_gw.lines().collect();
        assert_eq!(gw_lines.len(), 2, "gateway/api mode must render exactly 2 lines: {}", out_gw);
        assert!(gw_lines[1].contains("╰─"), "line 2 should close with ╰─ in gateway mode");
        assert!(!out_gw.contains("5h") && !out_gw.contains("周"), "gateway/api must not show quota: {}", out_gw);
    }
}

#[test]
fn cross_window_quota_sync_resolves_stale_windows_and_resets() {
    let now = parse_rfc3339_ms("2026-12-02T02:21:00Z").unwrap();
    let reset_cycle1 = parse_rfc3339_ms("2026-12-02T05:21:26Z").unwrap();
    let reset_cycle2 = parse_rfc3339_ms("2026-12-02T10:21:26Z").unwrap();

    // 窗口 1 最新消耗到 84.42%
    let active_win = StoredQuota { remaining_fraction: 0.8442, reset_time_ms: reset_cycle1, updated_at_ms: now };
    // 窗口 2 空闲仍持有旧快照 87.30% -> 合并后必须同步采用 84.42%
    let stale_win = StoredQuota { remaining_fraction: 0.8730, reset_time_ms: reset_cycle1, updated_at_ms: now + 5000 };
    let (merged, changed) = merge_quota_snapshot(stale_win, Some(active_win), now + 5000);
    assert!(!changed);
    assert!((merged.remaining_fraction - 0.8442).abs() < 1e-6);

    // 下一周期额度重置回 99.50%（reset_time 推进 5 小时） -> 必须采用新周期数值
    let new_cycle = StoredQuota { remaining_fraction: 0.9950, reset_time_ms: reset_cycle2, updated_at_ms: reset_cycle1 + 10_000 };
    let (merged2, changed2) = merge_quota_snapshot(new_cycle, Some(active_win), reset_cycle1 + 10_000);
    assert!(changed2);
    assert!((merged2.remaining_fraction - 0.9950).abs() < 1e-6);

    // 两个窗口同账号共享同步，不同账号严格隔离
    let mut store = BTreeMap::new();
    let p_win1 = parse_json(r#"{"email":"a@gmail.com","quota":{"gemini-5h":{"remaining_fraction":0.8442,"reset_time":"2026-12-02T05:21:26Z"}}}"#);
    let p_win2_stale = parse_json(r#"{"email":"a@gmail.com","quota":{"gemini-5h":{"remaining_fraction":0.8730,"reset_time":"2026-12-02T05:21:26Z"}}}"#);
    let p_other_acct = parse_json(r#"{"email":"b@gmail.com","quota":{"gemini-5h":{"remaining_fraction":0.9900,"reset_time":"2026-12-02T05:21:26Z"}}}"#);

    let _ = extract_quota_with_store(p_win1.as_ref(), "Gemini 4 Neon", "a@gmail.com", now, &mut store);
    let (q_win2, _) = extract_quota_with_store(p_win2_stale.as_ref(), "Gemini 4 Carbon", "a@gmail.com", now + 60_000, &mut store);
    assert!((q_win2.unwrap().five_hour.unwrap().remaining_pct - 84.42).abs() < 0.01);

    let (q_other, _) = extract_quota_with_store(p_other_acct.as_ref(), "Gemini 4 Neon", "b@gmail.com", now + 60_000, &mut store);
    assert!((q_other.unwrap().five_hour.unwrap().remaining_pct - 99.00).abs() < 0.01);
}

#[test]
fn quota_sync_rejects_100pct_placeholder_and_self_heals_poisoned_cache() {
    let now = parse_rfc3339_ms("2026-12-03T08:58:00Z").unwrap();
    let real_weekly_reset = parse_rfc3339_ms("2026-12-08T08:43:09Z").unwrap();
    let bogus_7d_reset = now + 7 * 86_400 * 1000; // 启动期瞬态占位：100% + now+7d

    let real_weekly = StoredQuota {
        remaining_fraction: 0.6160,
        reset_time_ms: real_weekly_reset,
        updated_at_ms: now,
    };
    let placeholder_100 = StoredQuota {
        remaining_fraction: 1.0,
        reset_time_ms: bogus_7d_reset,
        updated_at_ms: now + 1000,
    };

    // 场景 1：已有未到期的真实消耗 61.60%，收到瞬态 100% + now+7d 占位 -> 必须拒绝，保持 61.60%
    let (m1, changed1) = merge_quota_snapshot(placeholder_100, Some(real_weekly), now + 1000);
    assert!(!changed1);
    assert!((m1.remaining_fraction - 0.6160).abs() < 1e-6);
    assert_eq!(m1.reset_time_ms, real_weekly_reset);

    // 场景 2：缓存已被旧版本污染为 100% + Dec 10，收到真实 61.60% + Dec 8 -> 必须立即自愈覆盖为 61.60%
    let (m2, changed2) = merge_quota_snapshot(real_weekly, Some(placeholder_100), now + 2000);
    assert!(changed2);
    assert!((m2.remaining_fraction - 0.6160).abs() < 1e-6);
    assert_eq!(m2.reset_time_ms, real_weekly_reset);

    // 场景 3：真正到期后（now >= Dec 8 08:43:09Z）重置回 100% -> 正常接受新周期
    let after_expiry = real_weekly_reset + 5_000;
    let legit_reset = StoredQuota {
        remaining_fraction: 1.0,
        reset_time_ms: after_expiry + 7 * 86_400 * 1000,
        updated_at_ms: after_expiry,
    };
    let (m3, changed3) = merge_quota_snapshot(legit_reset, Some(real_weekly), after_expiry);
    assert!(changed3);
    assert!((m3.remaining_fraction - 1.0).abs() < 1e-6);
}

#[test]
fn quota_sync_blocks_cross_account_carryover_on_account_switch_and_never_caches_empty_email() {
    let now = parse_rfc3339_ms("2026-12-04T03:16:12Z").unwrap();
    let mut store = BTreeMap::new();

    // 1. 账号 A 正常消耗到 48.18% (Dec 8 08:43:09Z)
    let p_acct_a = parse_json(
        r#"{"email":"acct_a@example.com","quota":{"gemini-weekly":{"remaining_fraction":0.481766,"reset_time":"2026-12-08T08:43:09Z"}}}"#,
    );
    let (qa, dirty_a) = extract_quota_with_store(p_acct_a.as_ref(), "Gemini 4 Neon", "acct_a@example.com", now, &mut store);
    assert!(dirty_a);
    assert!((qa.unwrap().weekly.unwrap().remaining_pct - 48.1766).abs() < 0.01);

    // 2. /logout 过渡态 email 为空 -> 绝不污染共享缓存
    let p_logout = parse_json(
        r#"{"email":"","quota":{"gemini-weekly":{"remaining_fraction":0.481766,"reset_time":"2026-12-08T08:43:09Z"}}}"#,
    );
    let (_, dirty_empty) = extract_quota_with_store(p_logout.as_ref(), "Gemini 4 Neon", "", now + 1000, &mut store);
    assert!(!dirty_empty);
    assert!(!store.contains_key("default|gemini-weekly"));

    // 3. 原地切到新号 B 瞬间，AGY 夹带账号 A 的旧配额 (0.481766, Dec 8 08:43:09Z) -> 必须拦截串号残留，不写入 B 的缓存
    let p_bleed = parse_json(
        r#"{"email":"acct_b@example.com","quota":{"gemini-weekly":{"remaining_fraction":0.481766,"reset_time":"2026-12-08T08:43:09Z"}}}"#,
    );
    let (qb_bleed, dirty_b_bleed) = extract_quota_with_store(p_bleed.as_ref(), "Gemini 4 Neon", "acct_b@example.com", now + 2000, &mut store);
    assert!(!dirty_b_bleed);
    assert!(qb_bleed.is_none(), "cross-account carryover should be suppressed until real quota loads");
    assert!(!store.contains_key("acct_b@example.com|gemini-weekly"));

    // 4. 随后 AGY 刷出新号 B 的真实配额 (99.65%, Dec 8 06:11:03Z) -> 立刻准确记录并展示
    let p_b_real = parse_json(
        r#"{"email":"acct_b@example.com","quota":{"gemini-weekly":{"remaining_fraction":0.996548,"reset_time":"2026-12-08T06:11:03Z"}}}"#,
    );
    let (qb_real, dirty_b_real) = extract_quota_with_store(p_b_real.as_ref(), "Gemini 4 Neon", "acct_b@example.com", now + 4000, &mut store);
    assert!(dirty_b_real);
    assert!((qb_real.unwrap().weekly.unwrap().remaining_pct - 99.6548).abs() < 0.01);

    // 5. 若某账号缓存超 2 分钟未刷新且实时持续上报未消耗 100% (1970-01-01)，不再永久锁死旧值
    let stale_cached = StoredQuota {
        remaining_fraction: 0.481766,
        reset_time_ms: parse_rfc3339_ms("2026-12-08T08:43:09Z").unwrap(),
        updated_at_ms: now,
    };
    let incoming_unset_100 = StoredQuota {
        remaining_fraction: 1.0,
        reset_time_ms: 0,
        updated_at_ms: now + 180_000,
    };
    let (m_after_3m, changed_after_3m) = merge_quota_snapshot(incoming_unset_100, Some(stale_cached), now + 180_000);
    assert!(changed_after_3m);
    assert!((m_after_3m.remaining_fraction - 1.0).abs() < 1e-6);
}
