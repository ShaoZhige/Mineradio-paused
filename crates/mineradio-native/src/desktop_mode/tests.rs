//! desktop_mode 单测：只测纯逻辑，不碰真实桌面（真机探针另用 #[ignore]）。

use serde_json::json;

use super::*;
// lParam 编码复用 `desktop.rs` 里的打包函数；解码在 `pure` 里（parse_item_lparam）。
use crate::desktop::make_item_lparam;

#[test]
fn item_lparam_roundtrip_positive_and_negative() {
    // 与 desktop.rs 的 make_item_lparam 同语义：x 低 16 位、y 高 16 位。
    assert_eq!(make_item_lparam(320, 480), (480 << 16) | 320);
    // isize 是 64 位：(-1,-1) 打包后是 0x0000_0000_FFFF_FFFF，不是 -1；
    // 解码侧只看低 32 位，所以符号扩展交给 parse_item_lparam 做。
    assert_eq!(make_item_lparam(-1, -1), 0xFFFF_FFFFisize);
    let packed = make_item_lparam(123, 456);
    assert_eq!(parse_item_lparam(packed), (123, 456));
    let packed = make_item_lparam(-40, 900);
    assert_eq!(parse_item_lparam(packed), (-40, 900));
}

#[test]
fn parse_item_lparam_sign_extends() {
    // 0xFFFF 作为 x 必须还原成 -1，而不是 65535。
    assert_eq!(parse_item_lparam(0x0000_FFFF), (-1, 0));
    // y 的最高位是符号位：0x8000 << 16 要还原成 -32768。
    assert_eq!(parse_item_lparam(0x8000isize << 16), (0, -32768));
}

#[test]
fn sanitize_reason_follows_electron_regex() {
    assert_eq!(
        sanitize_reason("renderer-pointerdown"),
        "renderer-pointerdown"
    );
    assert_eq!(sanitize_reason("a b  c!"), "a-b-c-");
    assert_eq!(sanitize_reason("中文reason"), "-reason");
    let long = "x".repeat(100);
    assert_eq!(sanitize_reason(&long).len(), 64);
}

#[test]
fn normalize_controller_zone_treats_missing_as_zero() {
    assert_eq!(normalize_controller_zone(None), Rect::default());
    let zone = json!({ "x": 10.6, "y": 20.2, "width": 300.4, "height": 40.5 });
    assert_eq!(
        normalize_controller_zone(Some(&zone)),
        Rect::new(10, 20, 300, 40)
    );
    let partial = json!({ "x": "bad", "width": 5 });
    assert_eq!(
        normalize_controller_zone(Some(&partial)),
        Rect::new(0, 0, 5, 0)
    );
}

#[test]
fn sanitize_shields_drops_invalid_and_clamps_to_viewport() {
    let viewport = Rect::new(0, 0, 100, 100);
    let rects = [
        Rect::new(-10, -10, 30, 30), // 裁到 20x20
        Rect::new(200, 200, 10, 10), // 完全在视口外
        Rect::new(10, 10, 0, 10),    // 空矩形
        Rect::new(90, 90, 30, 30),   // 裁到 10x10
    ];
    let shields = sanitize_shields(&rects, &viewport);
    assert_eq!(shields.len(), 2);
    assert_eq!(shields[0], Rect::new(0, 0, 20, 20));
    assert_eq!(shields[1], Rect::new(90, 90, 10, 10));
}

#[test]
fn sanitize_shields_caps_at_64() {
    let viewport = Rect::new(0, 0, 100, 100);
    let rects: Vec<Rect> = (0..100).map(|i| Rect::new(i % 10, i / 10, 5, 5)).collect();
    assert_eq!(sanitize_shields(&rects, &viewport).len(), MAX_ICON_SHIELDS);
}

#[test]
fn dip_to_physical_rounds_outward() {
    let dip = Rect::new(0, 0, 100, 100);
    let physical = Rect::new(0, 0, 200, 200);
    let rect = Rect::new(10, 10, 31, 31);
    let mapped = dip_rect_to_physical(&rect, &dip, &physical);
    assert_eq!(mapped, Rect::new(20, 20, 62, 62));
    // 偏移的显示器：物理原点不是 0。
    let physical = Rect::new(1920, 0, 200, 200);
    let mapped = dip_rect_to_physical(&rect, &dip, &physical);
    assert_eq!(mapped, Rect::new(1920 + 20, 20, 62, 62));
}

#[test]
fn physical_to_dip_rounds_inward() {
    let dip = Rect::new(0, 0, 100, 100);
    let physical = Rect::new(0, 0, 200, 200); // scale = 2
                                              // 物理 21..81 → DIP 10.5..40.5；向内取整后是 11..40（宽 29），
                                              // 保证图标揭示区不会盖到左右邻居。
    let rect = Rect::new(21, 21, 60, 60);
    let mapped = physical_rect_to_dip(&rect, &dip, &physical);
    assert_eq!(mapped, Rect::new(11, 11, 29, 29));
}

#[test]
fn icon_hit_test_prefers_topmost() {
    let icons = [
        Rect::new(0, 0, 50, 50),
        Rect::new(10, 10, 50, 50),
        Rect::new(200, 200, 10, 10),
    ];
    assert_eq!(icon_hit_test(&icons, 20, 20), Some(1));
    assert_eq!(icon_hit_test(&icons, 5, 5), Some(0));
    assert_eq!(icon_hit_test(&icons, 100, 100), None);
}

#[test]
fn sort_icons_is_row_major() {
    let mut icons = [
        Rect::new(50, 20, 10, 10),
        Rect::new(10, 20, 10, 10),
        Rect::new(10, 5, 10, 10),
    ];
    sort_icons_row_major(&mut icons);
    assert_eq!(icons[0].y, 5);
    assert_eq!((icons[1].x, icons[1].y), (10, 20));
    assert_eq!((icons[2].x, icons[2].y), (50, 20));
}

#[test]
fn pointer_route_decides_mouse_passthrough() {
    let mut route = PointerRoute::default();
    assert!(!route.ignore_mouse_events(false));
    assert!(route.ignore_mouse_events(true));
    route.over_desktop_controls = true;
    assert!(!route.ignore_mouse_events(true));
    route.over_software_ui = true;
    assert!(!route.ignore_mouse_events(true));
}

#[test]
fn lock_state_updates_both_locks() {
    let mut lock = LockState::default();
    assert!(lock.update(Some(true), Some(true)));
    assert_eq!(
        lock,
        LockState {
            software_locked: true,
            icon_locked: true
        }
    );
    assert!(!lock.update(Some(true), None));
    assert!(lock.update(Some(false), Some(false)));
    assert_eq!(lock, LockState::default());
}

#[test]
fn rect_intersection_and_contains() {
    let rect = Rect::new(0, 0, 10, 10);
    assert!(rect.contains(0, 0));
    assert!(!rect.contains(10, 10)); // 右/下开区间
    assert_eq!(
        rect.intersect(&Rect::new(5, 5, 10, 10)),
        Some(Rect::new(5, 5, 5, 5))
    );
    assert_eq!(rect.intersect(&Rect::new(20, 20, 1, 1)), None);
}

#[test]
fn parse_control_line_all_variants() {
    assert_eq!(
        parse_control_line("L|7|1"),
        Some(ControlCommand::Lock {
            seq: 7,
            locked: true
        })
    );
    assert_eq!(
        parse_control_line(" V|8|0 "),
        Some(ControlCommand::Visible {
            seq: 8,
            visible: false
        })
    );
    assert_eq!(
        parse_control_line("Z|9"),
        Some(ControlCommand::EnsureOrder { seq: 9 })
    );
    assert_eq!(parse_control_line("Q"), Some(ControlCommand::Shutdown));
}

#[test]
fn parse_control_line_rejects_bad_input() {
    for bad in [
        "", "  ", "X|1", "L|1", "L|1|2|3", "L|abc|1", "L|1|yes", "Z|", "Z|1|x", "Q|1",
    ] {
        assert_eq!(parse_control_line(bad), None, "应拒绝 {bad:?}");
    }
}

#[test]
fn native_constants_match_the_csharp_guard() {
    assert_eq!(DESKTOP_LAYER_COLOR_KEY, 0);
    assert_eq!(LVM_SETBKCOLOR, 0x1001);
    assert_eq!(LVM_GETBKCOLOR, 0x1000);
    assert_eq!(ICON_LAYER_TIMEOUT_MS, 500);
    assert_eq!(DESKTOP_QUERY_TIMEOUT_MS, 1000);
    assert_eq!(CLR_NONE, 0xFFFF_FFFF);
    assert_eq!(SMTO, 2);
}

#[test]
fn ack_json_has_native_layout_shape() {
    let guard = IconLayerGuard {
        host: IconHost {
            top_level: 8100,
            shell_view: 8200,
            list_view: 8300,
            process_id: 1234,
            thread_id: 5678,
            top_level_class: [0u16; 32],
        },
        snapshot: ListViewSnapshot::default(),
        physical: Rect::new(0, 0, 1920, 1080),
        control_sequence: 3,
        native_locked: true,
        desktop_icons_visible: true,
        transparency_applied: true,
        background_keyed: true,
        main_window_id: 424242,
    };
    let ack = guard.ack_json(true);
    for key in [
        "ok",
        "watcher",
        "nativeLayerApplied",
        "nativeBackgroundKeyApplied",
        "compositionMode",
        "nativeLayerLocked",
        "desktopIconsVisible",
        "controlSequence",
        "shieldWindowId",
        "iconHostWindowId",
        "listViewWindowId",
        "mainWindowId",
        "topLevelHostWindowId",
        "processId",
        "physicalPixels",
        "icons",
    ] {
        assert!(ack.get(key).is_some(), "ACK 缺少 {key}");
    }
    assert_eq!(ack["compositionMode"], json!("layered-color-key"));
    assert_eq!(ack["iconHostWindowId"], json!("8200"));
    assert_eq!(ack["listViewWindowId"], json!("8300"));
    assert_eq!(ack["topLevelHostWindowId"], json!("8100"));
    assert_eq!(ack["mainWindowId"], json!("424242"));
    assert_eq!(ack["physicalPixels"]["width"], json!(1920));
    assert!(ack["icons"].is_array());
}

#[test]
fn keep_main_at_bottom_rejects_invalid_handles() {
    assert!(!keep_main_at_bottom(0));
    assert!(!keep_main_at_bottom(-1));
    assert!(!show_no_activate(0));
}

#[test]
fn host_is_current_is_false_for_fake_hosts() {
    let host = IconHost {
        top_level: 1,
        shell_view: 2,
        list_view: 3,
        process_id: 0,
        thread_id: 0,
        top_level_class: [0u16; 32],
    };
    assert!(!host_is_current(&host));
}

#[test]
fn find_icon_host_never_panics() {
    // 无桌面会话（CI）返回 None；有桌面返回有效句柄。这里只要求不 panic。
    let _ = find_icon_host();
    let _ = list_view_visible();
    let _ = shell_view();
    let _ = repair_icon_layer_leak(false);
}
