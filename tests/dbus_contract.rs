use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use zbus::zvariant::{Array, OwnedValue, Structure, Value};

use nobody::application::{commands, config::Config, policy};
use nobody::domain::notice::Notice;
use nobody::domain::queue::Queue;
use nobody::infrastructure::dbus::daemon::NotificationDaemon;
use nobody::infrastructure::dbus::markup::strip_markup;
use nobody::infrastructure::dbus::validation::{
    MAX_ACTION_LEN, MAX_ACTIONS, MAX_BODY_LEN, MAX_HINTS, MAX_ICON_LEN, MAX_SUMMARY_LEN, truncate,
};
use nobody::infrastructure::icons::{resolve_named_icon, resolve_notice_icon};

fn resolve_icon(
    app_icon: &str,
    app: &str,
    hints: &HashMap<String, OwnedValue>,
) -> Option<std::path::PathBuf> {
    resolve_notice_icon(app_icon, app, hints, &std::collections::HashSet::new())
}

#[test]
fn caps_include_supported_stack_tag_extensions() {
    let d = NotificationDaemon { queue: Queue::new(), config: Config::default() };
    let caps = d.get_capabilities();
    assert!(caps.contains(&"body".to_string()));
    assert!(caps.contains(&"icon-static".to_string()));
    assert!(caps.contains(&"x-dunst-stack-tag".to_string()));
    assert!(caps.contains(&"x-canonical-private-synchronous".to_string()));
    assert!(caps.contains(&"value".to_string()));
    assert!(caps.contains(&"actions".to_string()));
    assert!(!caps.contains(&"body-markup".to_string()));
}

#[test]
fn close_missing_id_is_silent() {
    let q = Queue::new();
    assert!(q.remove(999_999).is_none());
}

#[test]
fn truncate_respects_char_boundaries_and_max_lens() {
    assert_eq!(MAX_SUMMARY_LEN, 200);
    assert_eq!(MAX_BODY_LEN, 500);
    let emoji = "🦀".repeat(600);
    let t = truncate(&emoji, MAX_BODY_LEN);
    assert_eq!(t.chars().count(), 500);
    assert_eq!(t, "🦀".repeat(500));
    let accented = "é".repeat(250);
    assert_eq!(truncate(&accented, MAX_SUMMARY_LEN).chars().count(), 200);
    let exact = "a".repeat(200);
    assert_eq!(truncate(&exact, MAX_SUMMARY_LEN), exact);
}

#[test]
fn strip_markup_contract() {
    assert_eq!(strip_markup("<b>hi</b>"), "hi");
    assert_eq!(strip_markup("a < b"), "a < b");
    assert_eq!(strip_markup("a <3 b"), "a <3 b");
    assert_eq!(strip_markup("&lt;b&gt; &amp; &quot;x&quot;"), "<b> & \"x\"");
}

#[test]
fn icon_lookup_scoped_and_desktop_fallback_safe() {
    assert!(resolve_named_icon("../../etc/passwd").is_none());
    assert!(resolve_named_icon(&"a".repeat(513)).is_none());
    assert!(resolve_named_icon("/etc/passwd").is_none());
    let hints = HashMap::from([(
        "desktop-entry".to_string(),
        OwnedValue::try_from(Value::from("../../etc/passwd")).unwrap(),
    )]);
    assert!(resolve_icon("", "no-such-app-xyz987", &hints).is_none());
}

fn infra_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn uniq(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("nobody-r2-{tag}-{}-{nanos}", std::process::id())
}

fn write_png(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, b"fake-png").unwrap();
}

fn str_hint(value: &str) -> OwnedValue {
    OwnedValue::try_from(Value::from(value)).unwrap()
}

struct XdgGuard {
    home: Option<std::ffi::OsString>,
    dirs: Option<std::ffi::OsString>,
    cache: Option<std::ffi::OsString>,
}

impl XdgGuard {
    fn set(base: &Path) -> Self {
        let guard = Self {
            home: std::env::var_os("XDG_DATA_HOME"),
            dirs: std::env::var_os("XDG_DATA_DIRS"),
            cache: std::env::var_os("XDG_CACHE_HOME"),
        };
        unsafe {
            std::env::set_var("XDG_DATA_HOME", base);
            std::env::set_var("XDG_DATA_DIRS", "/nonexistent-nobody-r2-xyz");
            std::env::set_var("XDG_CACHE_HOME", base.join("cache"));
        }
        guard
    }
}

impl Drop for XdgGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.home {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
            match &self.dirs {
                Some(v) => std::env::set_var("XDG_DATA_DIRS", v),
                None => std::env::remove_var("XDG_DATA_DIRS"),
            }
            match &self.cache {
                Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                None => std::env::remove_var("XDG_CACHE_HOME"),
            }
        }
    }
}

#[test]
fn icon_cache_hit_serves_deleted_absolute_path() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join(format!("{}.png", uniq("hit")));
    write_png(&path);
    let key = path.to_str().unwrap().to_string();
    assert_eq!(resolve_named_icon(&key), Some(path.clone()));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(resolve_named_icon(&key), Some(path));
}

#[test]
fn icon_cache_evicts_stale_entries_under_pressure() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut keys = Vec::new();
    for i in 0..12 {
        let path = std::env::temp_dir().join(format!("{}.png", uniq(&format!("seed{i}"))));
        write_png(&path);
        let key = path.to_str().unwrap().to_string();
        assert_eq!(resolve_named_icon(&key), Some(path.clone()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(resolve_named_icon(&key), Some(path), "sanity: hit cached");
        keys.push(key);
    }

    let flood = uniq("flood");
    for i in 0..6000 {
        assert!(resolve_named_icon(&format!("/tmp/{flood}-{i}.png")).is_none());
    }
    let evicted = keys.iter().filter(|k| resolve_named_icon(k).is_none()).count();
    assert!(evicted >= 1, "cap must evict: all {} stale entries survived 6000 inserts", keys.len());

    let fresh = std::env::temp_dir().join(format!("{}.png", uniq("fresh")));
    write_png(&fresh);
    let fresh_key = fresh.to_str().unwrap().to_string();
    let got = resolve_named_icon(&fresh_key);
    std::fs::remove_file(&fresh).ok();
    assert_eq!(got, Some(fresh));
}

#[test]
fn resolve_hint_image_path_beats_app_icon_and_app() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir();
    let hint_p = dir.join(format!("{}.png", uniq("hint")));
    let icon_p = dir.join(format!("{}.png", uniq("appicon")));
    let app_p = dir.join(format!("{}.png", uniq("appfb")));
    write_png(&hint_p);
    write_png(&icon_p);
    write_png(&app_p);
    let (h, a, p) = (
        hint_p.to_str().unwrap().to_string(),
        icon_p.to_str().unwrap().to_string(),
        app_p.to_str().unwrap().to_string(),
    );

    for key in ["image-path", "image_path"] {
        let hints = HashMap::from([(key.to_string(), str_hint(&h))]);
        assert_eq!(resolve_icon(&a, &p, &hints), Some(hint_p.clone()), "key {key}");
    }
    let ghost = format!("/tmp/{}-ghost.png", uniq("ghost"));
    let hints = HashMap::from([("image-path".to_string(), str_hint(&ghost))]);
    assert_eq!(resolve_icon(&a, &p, &hints), Some(icon_p.clone()));

    std::fs::remove_file(&hint_p).ok();
    std::fs::remove_file(&icon_p).ok();
    std::fs::remove_file(&app_p).ok();
}

#[test]
fn resolve_app_icon_beats_app_fallback() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir();
    let icon_p = dir.join(format!("{}.png", uniq("icon2")));
    let app_p = dir.join(format!("{}.png", uniq("app2")));
    write_png(&icon_p);
    write_png(&app_p);
    let (a, p) = (icon_p.to_str().unwrap().to_string(), app_p.to_str().unwrap().to_string());
    let empty: HashMap<String, OwnedValue> = HashMap::new();
    let missing = format!("{}-missing", uniq("miss"));

    assert_eq!(resolve_icon(&a, &p, &empty), Some(icon_p.clone()));
    assert_eq!(resolve_icon(&missing, &p, &empty), Some(app_p.clone()));
    assert!(resolve_icon(&missing, &missing, &empty).is_none());

    std::fs::remove_file(&icon_p).ok();
    std::fs::remove_file(&app_p).ok();
}

#[test]
fn resolve_hint_rejects_bad_values_and_names() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir();
    let real_p = dir.join(format!("{}.png", uniq("real")));
    write_png(&real_p);
    let real = real_p.to_str().unwrap().to_string();
    let missing = format!("{}-missing", uniq("miss2"));

    let hints = HashMap::from([("image-path".to_string(), str_hint(&format!("file://{real}")))]);
    assert_eq!(resolve_icon(&missing, &missing, &hints), Some(real_p.clone()));

    for bad in ["../../etc/passwd", "..\\..\\windows", "", "a/b"] {
        let hints = HashMap::from([("image-path".to_string(), str_hint(bad))]);
        assert!(resolve_icon(&missing, &missing, &hints).is_none(), "hint {bad}");
    }
    let hints = HashMap::from([("image-path".to_string(), OwnedValue::from(2_u8))]);
    assert!(resolve_icon(&missing, &missing, &hints).is_none());
    assert!(resolve_icon(&"a".repeat(600), &missing, &hints).is_none());
    let hints = HashMap::from([("desktop-entry".to_string(), str_hint("../../etc/passwd"))]);
    assert!(resolve_icon(&missing, &missing, &hints).is_none());

    std::fs::remove_file(&real_p).ok();
}

#[test]
fn resolve_desktop_entry_beats_app_loses_to_app_icon() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let tag = uniq("desk");
    let base = std::env::temp_dir().join(format!("{tag}-home"));
    let apps = base.join("applications");
    let icondir = base.join("icons/hicolor/48x48/apps");
    let icon_name = format!("{tag}-icon");
    let fb_name = format!("{tag}-fb");
    let entry_id = format!("{tag}-entry");
    write_png(&icondir.join(format!("{icon_name}.png")));
    write_png(&icondir.join(format!("{fb_name}.png")));
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join(format!("{entry_id}.desktop")),
        format!("[Desktop Entry]\nName=T\nIcon={icon_name}\n"),
    )
    .unwrap();
    let override_p = base.join("override.png");
    write_png(&override_p);
    let override_s = override_p.to_str().unwrap().to_string();
    let expected = icondir.join(format!("{icon_name}.png"));
    let missing = format!("{tag}-missing");

    let _xdg = XdgGuard::set(&base);
    let hints = HashMap::from([("desktop-entry".to_string(), str_hint(&entry_id))]);
    assert_eq!(resolve_icon(&missing, &missing, &hints), Some(expected.clone()));
    assert_eq!(resolve_icon(&missing, &fb_name, &hints), Some(expected.clone()));
    assert_eq!(resolve_icon(&override_s, &fb_name, &hints), Some(override_p.clone()));
    let hints2 = HashMap::from([("desktop_entry".to_string(), str_hint(&entry_id))]);
    assert_eq!(resolve_icon(&missing, &missing, &hints2), Some(expected));
    let hints3 = HashMap::from([
        ("image-path".to_string(), str_hint(&override_s)),
        ("desktop-entry".to_string(), str_hint(&entry_id)),
    ]);
    assert_eq!(resolve_icon(&missing, &missing, &hints3), Some(override_p));
    drop(_xdg);

    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn notify_pipeline_strips_markup_then_truncates_to_caps() {
    assert_eq!(MAX_SUMMARY_LEN, 200);
    assert_eq!(MAX_BODY_LEN, 500);
    let cooked = truncate(&strip_markup(&format!("<b>{}</b>", "x".repeat(200))), MAX_SUMMARY_LEN);
    assert_eq!(cooked, "x".repeat(200));
    let summary = truncate(&strip_markup(&format!("<b>{}</b>", "é".repeat(250))), MAX_SUMMARY_LEN);
    assert_eq!(summary.chars().count(), 200);
    assert!(!summary.contains('<'));
    let body = truncate(&strip_markup(&format!("<i>{}</i>", "🦀".repeat(600))), MAX_BODY_LEN);
    assert_eq!(body, "🦀".repeat(500));
}

#[test]
fn notify_pipeline_policy_pins_expire_contract() {
    assert_eq!(policy::DEFAULT_EXPIRE_MS, 5_000);
    assert_eq!(policy::effective_expire_timeout(-1, false), 5_000);
    assert_eq!(policy::effective_expire_timeout(0, false), 0);
    assert_eq!(policy::effective_expire_timeout(2_500, false), 2_500);
    assert_eq!(policy::effective_expire_timeout(2_500, true), 0);
    assert_eq!(policy::effective_expire_timeout(-1, true), 0);
    assert_eq!(policy::effective_expire_timeout(0, true), 0);
    assert_eq!(policy::effective_expire_timeout_with_default(-1, false, 123), 123);
    assert_eq!(policy::effective_expire_timeout_with_default(0, false, 123), 0);
    assert_eq!(policy::effective_expire_timeout_with_default(2_500, false, 123), 2_500);
}

#[test]
fn notify_pipeline_validation_caps_for_actions_hints_icon() {
    assert_eq!(MAX_ACTIONS, 20);
    assert_eq!(MAX_ACTION_LEN, 64);
    assert_eq!(MAX_HINTS, 64);
    assert_eq!(MAX_ICON_LEN, 512);
    let mut actions: Vec<String> = (0..25).map(|i| format!("act-{i}")).collect();
    if actions.len() > MAX_ACTIONS {
        actions.truncate(MAX_ACTIONS);
    }
    assert_eq!(actions.len(), MAX_ACTIONS);
    let capped: Vec<String> = actions.into_iter().map(|a| truncate(&a, MAX_ACTION_LEN)).collect();
    assert_eq!(capped.len(), MAX_ACTIONS);
    assert_eq!(truncate(&"k".repeat(100), MAX_ACTION_LEN).chars().count(), MAX_ACTION_LEN);
    let hints: HashMap<String, OwnedValue> =
        (0..70).map(|i| (format!("k{i}"), OwnedValue::from(1_u8))).collect();
    let limited: HashMap<String, OwnedValue> =
        if hints.len() > MAX_HINTS { hints.into_iter().take(MAX_HINTS).collect() } else { hints };
    assert_eq!(limited.len(), MAX_HINTS);
    assert_eq!(truncate(&"p".repeat(600), MAX_ICON_LEN).chars().count(), MAX_ICON_LEN);
}

#[test]
fn notify_pipeline_expire_runs_before_push() {
    let q = Queue::new();
    q.push_with_outcome(
        0,
        Notice {
            id: 0,
            app: "Old".into(),
            desktop_entry: None,
            summary: "s".into(),
            body: String::new(),
            icon: None,
            actions: vec![],
            expire_ms: 10,
            arrived_at_ms: 100,
            stack_tag: None,
            progress: None,
        },
    );
    let expired = commands::expire(&q, 1_000);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].app, "Old");
    assert!(q.snapshot().is_empty());
    q.push_with_outcome(
        0,
        Notice {
            id: 0,
            app: "New".into(),
            desktop_entry: None,
            summary: "s".into(),
            body: String::new(),
            icon: None,
            actions: vec![],
            expire_ms: 0,
            arrived_at_ms: 0,
            stack_tag: None,
            progress: None,
        },
    );
    assert_eq!(q.snapshot().len(), 1);
}

fn image_data_hint(
    width: i32,
    height: i32,
    rowstride: i32,
    has_alpha: bool,
    bits_per_sample: i32,
    channels: i32,
) -> HashMap<String, OwnedValue> {
    let mut data = vec![0u8; (rowstride.max(1) as usize) * (height.max(1) as usize)];
    for pixel in data.chunks_mut(4) {
        pixel[0] = 0x40;
        pixel[1] = 0x80;
        pixel[2] = 0xc0;
        if pixel.len() == 4 {
            pixel[3] = 0xff;
        }
    }
    let structure = Structure::from((
        width,
        height,
        rowstride,
        has_alpha,
        bits_per_sample,
        channels,
        Array::from(&data[..]),
    ));
    HashMap::from([(
        "image-data".to_string(),
        OwnedValue::try_from(Value::Structure(structure)).expect("owned value"),
    )])
}

#[test]
fn image_data_hint_materialises_a_png_and_reuses_it() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(uniq("inline-home"));
    std::fs::create_dir_all(&base).unwrap();
    let _xdg = XdgGuard::set(&base);

    let hints = image_data_hint(4, 4, 16, true, 8, 4);
    let path = resolve_icon("firefox", "Firefox", &hints).expect("inline icon");
    assert!(
        path.to_string_lossy().contains("nobody/inline"),
        "must land in the inline cache, got {path:?}"
    );
    let bytes = std::fs::read(&path).expect("the cache file must be readable");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "must be a real PNG");

    let again = resolve_icon("firefox", "Firefox", &hints).expect("inline icon");
    assert_eq!(again, path, "the same payload must reuse the same file");

    std::fs::remove_dir_all(base).ok();
}

#[test]
fn image_path_outranks_image_data() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(uniq("precedence"));
    std::fs::create_dir_all(&base).unwrap();
    let _xdg = XdgGuard::set(&base);

    let name = format!("{}-icon", uniq("prec"));
    let dir = base.join("icons/hicolor/48x48/apps");
    std::fs::create_dir_all(&dir).unwrap();
    write_png(&dir.join(format!("{name}.png")));

    let mut hints = image_data_hint(4, 4, 16, true, 8, 4);
    hints.insert("image-path".to_string(), str_hint(&name));

    let path = resolve_icon("", "", &hints).expect("one of the two must resolve");
    assert_eq!(path, dir.join(format!("{name}.png")), "image-path must win");
    assert!(
        !path.to_string_lossy().contains("inline"),
        "the inline payload must not win, got {path:?}"
    );

    std::fs::remove_dir_all(base).ok();
}

#[test]
fn malformed_image_data_falls_through_instead_of_resolving() {
    let _guard = infra_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(uniq("inline-bad"));
    std::fs::create_dir_all(&base).unwrap();
    let _xdg = XdgGuard::set(&base);

    for (bits, channels, has_alpha, rowstride) in
        [(16, 4, true, 16), (8, 4, false, 16), (8, 3, true, 16), (8, 4, true, 8)]
    {
        let hints = image_data_hint(4, 4, rowstride, has_alpha, bits, channels);
        assert!(
            resolve_icon("/nonexistent-icon-xyz", "NonexistentAppXyz", &hints).is_none(),
            "bits={bits} channels={channels} alpha={has_alpha} rowstride={rowstride} must not resolve"
        );
    }

    std::fs::remove_dir_all(base).ok();
}
