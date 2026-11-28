//! Headless UI tests: the real `LimeApp` is driven frame by frame with injected
//! pointer/keyboard events (no window), against a local mock of the Modrinth API.
//! Widgets register their rectangles in `ui::REGISTRY`, so tests click by label.

use super::*;
use eframe::egui::{Color32, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::sync::atomic::AtomicUsize;

use crate::testsupport::{Mock, route, route_seq};

// ------------------------------------------------------------------ fixtures

fn hit(id: &str, title: &str) -> String {
    format!(
        r#"{{"project_id":"{id}","project_type":"mod","slug":"{id}","author":"someone","title":"{title}","description":"{title} description","downloads":1234,"follows":5,"icon_url":null,"versions":["1.21.1","26.3"]}}"#
    )
}

fn search_json(hits: &[(&str, &str)]) -> String {
    let items: Vec<String> = hits.iter().map(|(i, t)| hit(i, t)).collect();
    format!(r#"{{"hits":[{}],"total_hits":{}}}"#, items.join(","), hits.len())
}

fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    hex::encode(Sha1::digest(bytes))
}

fn version_json(id: &str, project: &str, file_url: &str, filename: &str, bytes: &[u8], deps: &str) -> String {
    format!(
        r#"{{"id":"{id}","project_id":"{project}","name":"{filename}","version_number":"1.0.0","version_type":"release","game_versions":["26.3"],"loaders":["fabric"],"files":[{{"url":"{file_url}","filename":"{filename}","primary":true,"hashes":{{"sha1":"{}"}}}}],"dependencies":[{deps}]}}"#,
        sha1_hex(bytes)
    )
}

fn fabric_instance(name: &str) -> Instance {
    Instance {
        name: name.to_string(),
        game_version: "26.3".into(),
        loader: "fabric".into(),
        loader_version: "0.20.1".into(),
        version_name: Some("fabric-loader-0.20.1.json".into()),
        created: "1".into(),
        ..Default::default()
    }
}

// ------------------------------------------------------------------ harness

/// All UI tests share the global widget registry and process env: run them one at a time.
static SERIAL: Mutex<()> = Mutex::new(());
static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct H {
    ctx: egui::Context,
    app: LimeApp,
    root: PathBuf,
    mock: Mock,
    t: f64,
    size: egui::Vec2,
    /// Textures uploaded so far (for snapshots).
    canvas: super::snapshot::Canvas,
}

impl H {
    fn new(instances: Vec<Instance>) -> H {
        let root = std::env::temp_dir().join(format!(
            "lc-ui-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut st = LauncherState::default();
        st.instances = instances;
        st.ram_mb = 4096;
        instance::save_state(&root, &st).unwrap();

        let mock = Mock::start();
        // SAFETY: tests that touch the environment hold SERIAL.
        unsafe {
            std::env::set_var("LIMECRAFT_MODRINTH_API", mock.url());
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
        }
        let ctx = egui::Context::default();
        theme::apply(&ctx, true, crate::core::prefs::DEFAULT_ACCENT, 1.0, false, true);
        let app = LimeApp::with_root(&ctx, root.clone(), None);
        let mut h = H { ctx, app, root, mock, t: 0.0, size: egui::vec2(1280.0, 800.0), canvas: Default::default() };
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }

    fn frame(&mut self, events: Vec<Event>) {
        let _ = self.frame_out(events);
    }

    /// Paint the next frame into `<LIMECRAFT_SNAPSHOT_DIR>/<name>.png` (no-op without the variable).
    fn snapshot(&mut self, name: &str) {
        let out = self.frame_out(vec![]);
        if let Ok(dir) = std::env::var("LIMECRAFT_SNAPSHOT_DIR") {
            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
            self.canvas.save(&self.ctx, out, self.size, &path);
        }
    }

    fn frame_out(&mut self, events: Vec<Event>) -> egui::FullOutput {
        ui::REGISTRY.lock().unwrap().clear();
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        self.t += 0.05;
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| app.frame_ui(ui));
        self.canvas.apply(&mut out.textures_delta);
        out
    }

    fn rects(&self, label: &str) -> Vec<Rect> {
        ui::REGISTRY.lock().unwrap().iter().filter(|(l, _)| l == label).map(|(_, r)| *r).collect()
    }

    fn has(&self, label: &str) -> bool {
        !self.rects(label).is_empty()
    }

    fn labels(&self) -> Vec<String> {
        ui::REGISTRY.lock().unwrap().iter().map(|(l, _)| l.clone()).collect()
    }

    fn click_at(&mut self, pos: Pos2) {
        let m = Modifiers::NONE;
        // hover for two frames first, like a real mouse arriving at the widget
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: m }]);
        self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: m }]);
        self.frame(vec![]);
    }

    /// Click the `nth` widget registered under `label`.
    fn click_nth(&mut self, label: &str, nth: usize) {
        let rects = self.rects(label);
        let r = *rects
            .get(nth)
            .unwrap_or_else(|| panic!("no widget #{nth} labelled {label:?}; on screen: {:?}", self.labels()));
        self.click_at(r.center());
    }

    fn click(&mut self, label: &str) {
        self.click_nth(label, 0);
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.to_string())]);
    }

    fn press(&mut self, key: Key) {
        let ev = |pressed| Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE };
        self.frame(vec![ev(true)]);
        self.frame(vec![ev(false)]);
    }

    /// Run frames until `cond` holds (background jobs finish) or fail after `secs`.
    fn wait(&mut self, what: &str, secs: u64, cond: impl Fn(&LimeApp) -> bool) {
        let start = std::time::Instant::now();
        while !cond(&self.app) {
            if start.elapsed().as_secs() >= secs {
                panic!("timed out waiting for: {what}; screen: {:?}; toast: {:?}", self.labels(), self.app.toast);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            self.frame(vec![]);
        }
        self.frame(vec![]);
    }

    fn searches(&self) -> Vec<String> {
        self.mock.requests().into_iter().filter(|r| r.starts_with("GET /search")).collect()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Percent-decoded request line (the launcher encodes `_` and `.` too).
fn decoded(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().to_string()
}

/// Finish a headless pass: there is no GPU, so texture uploads are dropped on purpose.
fn done(mut out: egui::FullOutput) {
    out.textures_delta.clear();
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------------ tests

#[test]
fn catalog_opens_with_popular_results_and_install_buttons() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium"), ("BBB", "Lithium")]))]);

    h.click("Каталог");
    h.wait("auto search finished", 10, |a| a.mods.searched);
    assert_eq!(h.app.mods.results.len(), 2, "results should appear without pressing anything");
    assert_eq!(h.rects("Установить").len(), 2, "one install button per card; screen: {:?}", h.labels());

    // the request must carry the instance's compatibility filters
    let s: Vec<String> = h.searches().iter().map(|r| decoded(r)).collect();
    assert_eq!(s.len(), 1, "exactly one automatic search, got {s:?}");
    assert!(s[0].contains("versions:26.3"), "game version facet missing: {}", s[0]);
    assert!(s[0].contains("categories:fabric"), "loader facet missing: {}", s[0]);
    assert!(s[0].contains("project_type:mod"), "type facet missing: {}", s[0]);
}

#[test]
fn typing_a_query_and_pressing_enter_searches() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium")]))]);
    h.click("Каталог");
    h.wait("first search", 10, |a| a.mods.searched);

    h.click("field:mods-search");
    h.type_text("sodium");
    assert_eq!(h.app.mods.query, "sodium", "text must reach the search field");
    h.press(Key::Enter);
    h.wait("second search", 10, |a| a.mods.job.is_none());
    let s = h.searches();
    assert_eq!(s.len(), 2, "Enter must start a search: {s:?}");
    assert!(s[1].contains("query=sodium"), "{}", s[1]);
}

#[test]
fn search_button_works_too() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium")]))]);
    h.click("Каталог");
    h.wait("first search", 10, |a| a.mods.searched);
    h.click("field:mods-search");
    h.type_text("iris");
    h.click("Найти");
    h.wait("button search", 10, |a| a.mods.job.is_none());
    assert!(h.searches().iter().any(|s| s.contains("query=iris")), "{:?}", h.searches());
}

#[test]
fn network_error_is_shown_inline_with_retry() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.mock.set(vec![route("/search", 500, "{}")]);
    h.click("Каталог");
    h.wait("error", 20, |a| a.mods.error.is_some());
    assert!(h.has("Повторить"), "error banner with retry expected; screen: {:?}", h.labels());

    // server recovers -> Retry works
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium")]))]);
    h.click("Повторить");
    h.wait("recovered", 10, |a| a.mods.searched && a.mods.error.is_none());
    assert_eq!(h.app.mods.results.len(), 1);
    assert!(!h.has("Повторить"));
}

#[test]
fn empty_result_says_nothing_found() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.mock.set(vec![route("/search", 200, search_json(&[]))]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    assert!(h.app.mods.results.is_empty());
    assert!(h.app.mods.error.is_none());
}

#[test]
fn modpack_tab_searches_and_offers_install() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.mock.set(vec![route("/search", 200, search_json(&[("PPP", "Fabulously Optimized"), ("QQQ", "Cobblemon")]))]);
    h.click("Каталог");
    h.wait("catalog search", 10, |a| a.mods.searched);
    h.click("Модпаки");
    h.wait("modpack search", 10, |a| a.packs.searched);
    assert_eq!(h.app.packs.results.len(), 2);
    assert!(h.searches().iter().any(|s| decoded(s).contains("project_type:modpack")), "{:?}", h.searches());

    h.click_nth("Установить", 0);
    assert_eq!(h.app.selected_pack, Some(0));
    assert!(h.has("Скачать и установить"), "install panel expected; screen: {:?}", h.labels());
}

#[test]
fn modpack_search_by_enter() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.mock.set(vec![route("/search", 200, search_json(&[("PPP", "Fabulously Optimized")]))]);
    h.click("Каталог");
    h.wait("catalog search", 10, |a| a.mods.searched);
    h.click("Модпаки");
    h.wait("modpack search", 10, |a| a.packs.searched);
    h.click("field:packs-search");
    h.type_text("skyblock");
    h.press(Key::Enter);
    h.wait("enter search", 10, |a| a.packs.job.is_none());
    assert!(h.searches().iter().any(|s| s.contains("query=skyblock")), "{:?}", h.searches());
}

#[test]
fn one_click_install_downloads_the_mod_into_the_instance() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let jar = b"PK-fake-jar-bytes".to_vec();
    let file_url = format!("{}/files/sodium.jar", h.mock.url());
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium")])),
        route("/project/AAA/version", 200, format!("[{}]", version_json("v1", "AAA", &file_url, "sodium.jar", &jar, ""))),
        route("/version_files", 200, "{}"),
        route("/files/sodium.jar", 200, jar.clone()),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("Установить");
    h.wait("install finished", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());

    let installed = instance::instance_mines(&h.root, "26.3 fabric").join("mods/sodium.jar");
    assert_eq!(std::fs::read(&installed).expect("jar must be downloaded"), jar);
    let reqs = h.mock.requests();
    let ver = reqs.iter().find(|r| r.contains("/project/AAA/version")).map(|r| decoded(r)).expect("versions requested");
    assert!(ver.contains("game_versions") && ver.contains("26.3"), "{ver}");
    assert!(ver.contains("fabric"), "{ver}");
}

#[test]
fn install_pulls_required_dependency() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let (jar_a, jar_b) = (b"main-mod".to_vec(), b"dependency-mod".to_vec());
    let (url_a, url_b) = (format!("{}/files/a.jar", h.mock.url()), format!("{}/files/dep.jar", h.mock.url()));
    let dep = r#"{"project_id":"DEP","version_id":null,"dependency_type":"required"}"#;
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Main Mod")])),
        route("/project/AAA/version", 200, format!("[{}]", version_json("v1", "AAA", &url_a, "a.jar", &jar_a, dep))),
        route("/project/DEP/version", 200, format!("[{}]", version_json("v2", "DEP", &url_b, "dep.jar", &jar_b, ""))),
        route("/version_files", 200, "{}"),
        route("/files/a.jar", 200, jar_a.clone()),
        route("/files/dep.jar", 200, jar_b.clone()),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("Установить");
    h.wait("install finished", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    assert!(mods.join("a.jar").exists() && mods.join("dep.jar").exists(), "both files expected in {}", mods.display());
}

#[test]
fn install_without_loader_is_refused_with_explanation() {
    let _g = lock();
    let vanilla = Instance { name: "plain".into(), game_version: "26.3".into(), created: "1".into(), ..Default::default() };
    let mut h = H::new(vec![vanilla]);
    let jar = b"x".to_vec();
    let url = format!("{}/files/x.jar", h.mock.url());
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Some Mod")])),
        route("/project/AAA/version", 200, format!("[{}]", version_json("v1", "AAA", &url, "x.jar", &jar, ""))),
        route("/version_files", 200, "{}"),
        route("/files/x.jar", 200, jar),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("Установить");
    h.wait("install result", 20, |a| a.mod_install_job.is_none());
    let toast = h.app.toast.clone().unwrap_or_default();
    assert!(toast.contains("нет загрузчика"), "expected a clear message, got {toast:?}");
}

#[test]
fn every_page_renders_at_several_window_sizes() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric"), fabric_instance("Second")]);
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium")]))]);
    for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0), egui::vec2(2560.0, 1440.0), egui::vec2(480.0, 700.0)] {
        h.size = size;
        h.frame(vec![]);
        h.frame(vec![]); // the centered tabs move with the window
        h.click("Библиотека");
        assert!(h.has("card:26.3 fabric"), "library cards at {size:?}: {:?}", h.labels());
        h.click("card:26.3 fabric");
        assert_eq!(h.app.page, Page::Instance);
        for tab in ["Журнал", "Настройки", "Содержимое"] {
            let last = h.rects(tab).len() - 1; // the top-bar tab is registered first
            h.click_nth(tab, last);
        }
        h.click("Каталог");
        h.wait("catalog", 10, |a| a.mods.searched || a.mods.error.is_some());
        for tab in ["Установленные", "Модпаки", "Каталог"] {
            let last = h.rects(tab).len() - 1; // "Каталог" is also a top-bar tab
            h.click_nth(tab, last);
            h.frame(vec![]);
        }
        h.click("Настройки");
        assert_eq!(h.app.page, Page::Other);
    }
}

#[test]
fn block_library_cards_keep_actions_inside_cover() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("A very long Minecraft adventure name")]);
    h.size = egui::vec2(760.0, 1100.0);
    for _ in 0..12 { h.frame(vec![]); }
    let name = "A very long Minecraft adventure name";
    let card = h.rects(&format!("card:{name}"))[0];
    let play = h.rects(&format!("card-play:{name}"))[0];
    assert!(card.contains_rect(play));
    h.snapshot("redesign-library");
    h.click(&format!("card:{name}"));
    assert_eq!(h.app.page, Page::Instance);
    for _ in 0..12 { h.frame(vec![]); }
    h.snapshot("redesign-instance");
    open_settings(&mut h);
    for _ in 0..12 { h.frame(vec![]); }
    h.snapshot("redesign-settings");
}

#[test]
fn library_search_field_filters_cards() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("Alpha"), fabric_instance("Beta")]);
    assert!(h.has("card:Alpha") && h.has("card:Beta"));
    h.click("field:library-search");
    h.type_text("bet");
    h.frame(vec![]);
    assert!(!h.has("card:Alpha"), "Alpha must be filtered out: {:?}", h.labels());
    assert!(h.has("card:Beta"));
}


// ------------------------------------------------------------------ Settings / account

fn open_settings(h: &mut H) {
    h.click("Настройки"); // the rail gear is registered first
    assert_eq!(h.app.page, Page::Other);
}

#[test]
fn optional_pixel_font_can_be_selected_and_saved() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 4000.0);
    open_settings(&mut h);
    h.frame(vec![]);
    h.click_nth("Пиксельный", h.rects("Пиксельный").len() - 1);
    assert_eq!(h.app.state.ui.font, prefs::FontChoice::Pixel);
    assert_eq!(instance::load_state(&h.root).ui.font, prefs::FontChoice::Pixel);
    h.snapshot("redesign-pixel-font");
}

#[test]
fn offline_nickname_is_validated_saved_and_used_for_launch() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 3000.0); // the whole settings page on one screen
    h.frame(vec![]);
    open_settings(&mut h);
    h.frame(vec![]);
    h.frame(vec![]); // let the layout settle after the size change
    assert!(h.has("field:nickname"), "{:?}", h.labels());

    h.app.username_input = "ab".into();
    h.frame(vec![]); // the "invalid nickname" hint appears and moves the button down
    h.click("Сохранить");
    assert!(h.app.toast.clone().unwrap_or_default().contains("Ник"), "{:?}", h.app.toast);
    assert_eq!(h.app.state.account.as_ref().unwrap().username, "Player");

    h.app.username_input.clear();
    h.click("field:nickname");
    h.type_text("Steve_01");
    h.click("Сохранить");
    let acc = h.app.state.account.clone().unwrap();
    assert_eq!(acc.username, "Steve_01");
    let auth = account::launch_auth(&acc).unwrap();
    assert_eq!((auth.token.as_str(), auth.uuid.clone()), ("0", account::offline_uuid("Steve_01")));
    // saved to disk
    assert_eq!(instance::load_state(&h.root).account.unwrap().username, "Steve_01");
}

#[test]
fn there_is_no_microsoft_login_but_there_is_an_offline_skins_tab() {
    let _g = lock();
    let mut h = H::new(vec![]);
    assert!(h.has("Скины"), "{:?}", h.labels());
    open_settings(&mut h);
    let labels = h.labels();
    assert!(!labels.iter().any(|l| l.contains("Microsoft") || l.contains("Client ID")), "{labels:?}");
}

#[test]
fn network_check_lists_hosts() {
    let _g = lock();
    let mut h = H::new(vec![]);
    open_settings(&mut h);
    assert!(h.has("Проверить сеть"), "{:?}", h.labels());
    // results can be shown without touching the real network
    h.app.net_results = vec![
        netcheck::CheckResult { name: "Modrinth API".into(), url: "u".into(), purpose: "поиск".into(), reachable: true, status: Some(200), millis: 120, detail: String::new() },
        netcheck::CheckResult { name: "Fabric Maven".into(), url: "u".into(), purpose: "Fabric".into(), reachable: false, status: None, millis: 8000, detail: "operation timed out".into() },
    ];
    h.frame(vec![]);
}

#[test]
fn account_chip_opens_settings() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("A")]);
    h.click("Библиотека");
    assert!(h.has("Аккаунт"), "{:?}", h.labels());
    h.click("Аккаунт");
    assert_eq!(h.app.page, Page::Other);
}


#[test]
fn disabled_buttons_ignore_clicks() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    // install buttons are disabled while an install is running
    h.mock.set(vec![route("/search", 200, search_json(&[("AAA", "Sodium")]))]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    let running: Job<mods::InstallReport> = Arc::new(Mutex::new(None));
    h.app.mod_install_job = Some(running.clone());
    h.frame(vec![]);
    h.click("Установить");
    assert!(Arc::ptr_eq(h.app.mod_install_job.as_ref().unwrap(), &running), "a second install must not start");
    assert!(h.app.mod_install_prog.is_none());
}


#[test]
fn catalog_shows_project_icons() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(64, 64, image::Rgba([200, 50, 50, 255])))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let icon = format!("{}/icons/sodium.png", h.mock.url());
    let hits = format!(
        r#"{{"hits":[{{"project_id":"AAA","project_type":"mod","slug":"sodium","author":"a","title":"Sodium","description":"d","downloads":1,"follows":1,"icon_url":"{icon}","versions":["26.3"]}}],"total_hits":1}}"#
    );
    h.mock.set(vec![route("/search", 200, hits), route("/icons/sodium.png", 200, png)]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.wait("icon loaded", 10, |a| matches!(a.pics.get(&format!("u:{icon}")), Some(Some(_))));
    assert!(h.mock.requests().iter().any(|r| r.contains("/icons/sodium.png")));
    // cached on disk for the next start
    assert!(images::icon_cache_path(&h.root.join("cache").join("icons"), &icon, 96).exists());
}

// ------------------------------------------------------------------ icons, rainbow, picture colours, import

#[test]
fn every_icon_has_a_glyph_in_the_bundled_font() {
    let _g = lock();
    let ctx = egui::Context::default();
    setup_fonts(&ctx, prefs::FontChoice::Builtin);
    let raw = || RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(300.0, 300.0))), ..Default::default() };
    done(ctx.run_ui(raw(), |_| {})); // fonts take effect on the next pass
    let mut missing = Vec::new();
    done(ctx.run_ui(raw(), |ui| {
        for &icon in ui::ALL_ICONS {
            let (ch, fill) = icon.glyph();
            let family = egui::FontFamily::Name(if fill { ui::ICON_FONT_FILL } else { ui::ICON_FONT }.into());
            let galley = ui.painter().layout_no_wrap(ch.to_string(), egui::FontId::new(24.0, family), Color32::WHITE);
            let ok = galley.rows.first().and_then(|r| r.glyphs.first()).map(|g| !g.uv_rect.is_nothing() && g.uv_rect.size.x > 1.0).unwrap_or(false);
            if !ok {
                missing.push(format!("{icon:?}"));
            }
        }
    }));
    assert!(missing.is_empty(), "icons without a glyph: {missing:?}");
}

#[test]
fn rainbow_accent_can_be_switched_on_and_off() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 3000.0);
    h.frame(vec![]);
    open_settings(&mut h);
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.has("accent:Радуга"), "{:?}", h.labels());
    h.click("accent:Радуга");
    assert!(h.app.state.ui.rainbow);
    let before = theme::green();
    for _ in 0..80 {
        h.frame(vec![]); // 4 simulated seconds
    }
    assert_ne!(theme::green(), before, "the accent must move while the rainbow is on");
    assert!(instance::load_state(&h.root).ui.rainbow, "saved");

    h.click("accent:Небо");
    assert!(!h.app.state.ui.rainbow);
    assert_eq!(theme::green(), Color32::from_rgb(0x4a, 0x9b, 0xf0));
    for _ in 0..40 {
        h.frame(vec![]);
    }
    assert_eq!(theme::green(), Color32::from_rgb(0x4a, 0x9b, 0xf0), "no more movement");
}

#[test]
fn text_colour_follows_the_background_picture() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 3000.0);
    h.frame(vec![]);
    open_settings(&mut h);
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(theme::palette().dark, "dark theme by default");

    let dir = h.root.clone();
    let shade = move |v: u8| {
        let f = dir.join(format!("bg-{v}.png"));
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 64, image::Rgb([v, v, v]))).save(&f).unwrap();
        f
    };
    let (white, black) = (shade(250), shade(10));
    h.click("Своя картинка");
    h.frame(vec![]);
    h.app.pick_override = Some(white);
    h.click("Выбрать картинку…");
    h.frame(vec![]);
    assert!(h.app.state.ui.bg_luma.unwrap_or(0.0) > 0.9, "{:?}", h.app.state.ui.bg_luma);
    assert!(!theme::palette().dark, "a bright picture gets dark text");
    assert!(theme::text().r() < 0x60);

    h.app.pick_override = Some(black);
    h.click("Выбрать картинку…");
    h.frame(vec![]);
    assert!(theme::palette().dark, "a dark picture gets light text");
    assert!(theme::text().r() > 0xa0);

    // switch it off: back to the theme setting, whatever the picture
    h.app.pick_override = Some(shade(250));
    h.click("Выбрать картинку…");
    h.frame(vec![]);
    assert!(!theme::palette().dark);
    // (the checkbox is an egui widget without a test label)
    h.app.state.ui.auto_text = false;
    LimeApp::apply_prefs(&h.ctx, &h.app.state.ui.clone());
    h.frame(vec![]);
    assert!(!h.app.state.ui.auto_text && theme::palette().dark);
}

#[test]
fn import_dialog_has_tabs_and_reads_archives_and_folders() {
    let _g = lock();
    let existing = Instance { name: "Taken".into(), game_version: "1.21.1".into(), created: "1".into(), ..Default::default() };
    let mut h = H::new(vec![existing]);
    h.size = egui::vec2(1280.0, 1400.0);
    h.frame(vec![]);

    h.click("Импорт");
    assert!(h.app.show_new_instance && h.app.new_tab == 3, "opens on the launchers tab");
    h.frame(vec![]);
    for tab in ["Новая", "Из папки", "Из файла", "Из лаунчеров", "Найти снова"] {
        assert!(h.has(tab), "{tab} missing; screen {:?}", h.labels());
    }

    // ---- from a file: a Prism export
    h.click("Из файла");
    assert_eq!(h.app.new_tab, 2);
    assert!(h.rects("Импортировать").len() == 1, "{:?}", h.labels());
    let zip_path = h.root.join("pack.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let o: zip::write::SimpleFileOptions = Default::default();
        z.start_file("mmc-pack.json", o).unwrap();
        std::io::Write::write_all(&mut z, br#"{"components":[{"uid":"net.minecraft","version":"1.20.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.15.0"}]}"#).unwrap();
        z.start_file("instance.cfg", o).unwrap();
        std::io::Write::write_all(&mut z, b"name=Taken\n").unwrap();
        z.finish().unwrap();
    }
    h.app.pick_override = Some(zip_path);
    h.click("Выбрать файл…");
    h.frame(vec![]);
    let info = h.app.import_info.clone().expect("archive recognized");
    assert_eq!((info.game_version.as_str(), info.loader.as_str()), ("1.20.1", "fabric"));
    assert_eq!(h.app.new_instance_name, "Taken (2)", "a clashing name is made unique");
    assert!(h.has("field:import-name"));

    // a name that is taken is refused without starting anything
    h.app.new_instance_name = "Taken".into();
    h.click("Импортировать");
    assert!(h.app.new_instance_job.is_none());
    assert!(h.app.toast.clone().unwrap_or_default().contains("уже существует"), "{:?}", h.app.toast);

    // a file that is not a build explains why
    let junk = h.root.join("junk.zip");
    std::fs::write(&junk, b"nope").unwrap();
    h.app.pick_override = Some(junk);
    h.click("Выбрать файл…");
    h.frame(vec![]);
    assert!(h.app.import_info.is_none() && h.app.import_error.is_some());

    // ---- from a folder
    h.click("Из папки");
    assert!(h.app.import_src.is_none());
    h.frame(vec![]);
    let folder = h.root.join("My Old World").join(".minecraft");
    std::fs::create_dir_all(folder.join("mods")).unwrap();
    h.app.pick_override = Some(folder);
    h.click("Выбрать папку…");
    h.frame(vec![]);
    assert!(h.app.import_src.is_some());
    assert_eq!(h.app.new_instance_name, "My Old World", "named after the folder above `.minecraft`");
    assert!(h.has("field:import-name") && h.has("Импортировать"));
}

#[test]
fn rainbow_and_picture_settings_survive_old_files() {
    let p: prefs::UiPrefs = serde_json::from_str(r#"{"accent":[1,2,3],"background":"image"}"#).unwrap();
    assert!(!p.rainbow && p.auto_text && p.bg_luma.is_none());
}

// ------------------------------------------------------------------ skins, style, navigation

fn write_skin(dir: &std::path::Path, name: &str, w: u32, h: u32, shade: u8) -> PathBuf {
    let f = dir.join(name);
    image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([shade, (x * 4) as u8, (y * 4) as u8, 255])).save(&f).unwrap();
    f
}

#[test]
fn skins_tab_adds_equips_removes_and_puts_the_skin_into_the_game() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.size = egui::vec2(1280.0, 1000.0);
    h.mock.set(vec![route("/search", 200, search_json(&[("CSL", "CustomSkinLoader")]))]);
    h.click("Скины");
    assert_eq!(h.app.page, Page::Skins);
    h.frame(vec![]);
    assert!(h.has("skin:none") && h.has("Загрузить скин") && h.has("По нику"), "{:?}", h.labels());
    assert!(h.app.state.skins.is_empty());

    // a real skin is added and worn by the active profile
    let file = write_skin(&h.root, "My Skin.png", 64, 64, 90);
    h.app.pick_override = Some(file);
    h.click("Загрузить скин");
    h.frame(vec![]);
    assert_eq!(h.app.state.skins.len(), 1);
    assert!(h.app.sparks.len() > 20, "a new skin comes with sparks: {}", h.app.sparks.len());
    let skin = h.app.state.skins[0].clone();
    assert_eq!(skin.name, "My Skin");
    assert_eq!(h.app.state.active_account().skin.as_deref(), Some(skin.id.as_str()));
    assert!(h.has(&format!("skin:{}", skin.id)));
    assert!(skins::skin_path(&h.root, &skin.id).is_file());
    assert_eq!(instance::load_state(&h.root).profiles[0].skin.as_deref(), Some(skin.id.as_str()), "saved");

    // wrong size: refused, nothing changes
    h.app.pick_override = Some(write_skin(&h.root, "big.png", 128, 128, 1));
    h.click("Загрузить скин");
    assert!(h.app.toast.clone().unwrap_or_default().contains("128×128"), "{:?}", h.app.toast);
    assert_eq!(h.app.state.skins.len(), 1);

    // back view
    h.click("Сзади");
    assert_eq!(h.app.skin_view, skins::View::Back);
    h.click("Спереди");
    assert_eq!(h.app.skin_view, skins::View::Front);

    // the skin goes where the skin mod reads it, under the profile's nickname
    let inst = h.app.state.instances[0].clone();
    let acc = h.app.state.account_for(&inst);
    h.app.apply_skin(&inst, &acc);
    let placed = instance::instance_mines(&h.root, &inst.name).join("CustomSkinLoader/LocalSkin/skins").join(format!("{}.png", acc.username));
    assert!(placed.is_file(), "{}", placed.display());

    // "no skin" takes it off the profile but keeps it in the library
    h.click("skin:none");
    assert!(h.app.state.active_account().skin.is_none() && h.app.state.skins.len() == 1);
    h.app.sparks.clear(); // (the sparks of the first skin are still falling)
    h.click(&format!("skin:{}", skin.id));
    assert!(h.app.state.active_account().skin.is_some());
    assert!(h.app.sparks.len() > 20, "putting a skin on throws sparks: {}", h.app.sparks.len());

    // the mod hint opens the catalog with the search filled in
    h.click("Найти мод");
    assert_eq!(h.app.page, Page::Mods);
    assert_eq!(h.app.mods.query, "CustomSkinLoader");
    h.wait("catalog search", 10, |a| a.mods.searched);

    // deleting from the library also frees the profile
    h.click("Скины");
    h.frame(vec![]);
    h.app.skin_preview = Some(skin.id.clone());
    h.frame(vec![]);
    h.click("Удалить из библиотеки");
    assert!(h.app.state.skins.is_empty() && h.app.state.active_account().skin.is_none());
    assert!(!skins::skin_path(&h.root, &skin.id).exists());
}

#[test]
fn skin_mod_status_follows_the_mods_folder() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.click("Скины");
    h.frame(vec![]);
    assert!(h.has("Найти мод"));
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("CustomSkinLoader_Fabric-14.28.jar"), b"x").unwrap();
    assert!(skins::has_skin_loader(&instance::instance_mines(&h.root, "26.3 fabric")));
    h.frame(vec![]);
}

#[test]
fn style_can_be_switched_between_pixel_and_soft() {
    let _g = lock();
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 3000.0);
    h.frame(vec![]);
    open_settings(&mut h);
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(theme::pixel(), "pixel is the default");
    h.click("Мягкий");
    assert!(!theme::pixel() && h.app.state.ui.style == prefs::UiStyle::Soft);
    h.frame(vec![]);
    h.click("Пиксельный");
    assert!(theme::pixel());
    assert!(instance::load_state(&h.root).ui.style == prefs::UiStyle::Pixel);
    // fonts: the bundled one is the default; others switch without panics
    for font in [prefs::FontChoice::System, prefs::FontChoice::Builtin, prefs::FontChoice::Manrope] {
        h.app.state.ui.font = font;
        LimeApp::apply_prefs(&h.ctx, &h.app.state.ui.clone());
        h.frame(vec![]);
        h.frame(vec![]);
    }
}

#[test]
fn navigation_never_overlaps_at_any_window_width() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("A")]);
    for width in [480.0, 640.0, 800.0, 960.0, 1100.0, 1280.0, 2000.0] {
        h.size = egui::vec2(width, 800.0);
        h.frame(vec![]);
        h.frame(vec![]);
        let tabs: Vec<Rect> = ["Библиотека", "Каталог", "Скины", "Настройки"].iter().map(|l| h.rects(l)[0]).collect();
        let mut all = tabs.clone();
        all.push(h.rects("Аккаунт")[0]);
        all.extend(h.rects("Новая сборка").into_iter().take(1));
        all.extend(h.rects("Импорт").into_iter().take(1));
        for (i, a) in all.iter().enumerate() {
            assert!(a.left() >= -1.0 && a.right() <= width + 1.0, "width {width}: item {i} {a:?} is outside the window");
            for b in all.iter().skip(i + 1) {
                assert!(!a.intersects(*b), "width {width}: {a:?} overlaps {b:?}");
            }
        }
    }
}

// ------------------------------------------------------------------ motion: sand, transitions, fades

fn wheel(dy: f32) -> Event {
    Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, dy),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }
}

/// Settings page in a short window (so it scrolls), motion switched as asked.
fn scrolling_settings(animations: bool, sand: bool) -> H {
    let mut h = H::new(vec![]);
    h.size = egui::vec2(1280.0, 520.0);
    h.app.state.ui.animations = animations;
    h.app.state.ui.sand = sand;
    LimeApp::apply_prefs(&h.ctx, &h.app.state.ui.clone());
    h.frame(vec![]);
    open_settings(&mut h);
    for _ in 0..14 {
        h.frame(vec![]); // the page has finished fading in
    }
    h.frame(vec![Event::PointerMoved(Pos2::new(640.0, 340.0))]);
    h
}

/// Run `frames` frames, sending a wheel turn in each of the first `turns`; the most sand seen.
fn scroll_by(h: &mut H, dy: f32, turns: usize, frames: usize) -> usize {
    let mut peak = 0;
    for i in 0..frames {
        h.frame(if i < turns { vec![wheel(dy)] } else { vec![] });
        peak = peak.max(h.app.sand.len());
    }
    peak
}

#[test]
fn settings_crumble_into_sand_while_scrolling() {
    let _g = lock();
    let mut h = scrolling_settings(true, true);
    assert_eq!(h.app.sand.len(), 0, "nothing falls while the page is still");
    let mut crumbled = 0.0f32;
    let mut peak = 0;
    for i in 0..16 {
        h.frame(if i < 4 { vec![wheel(-220.0)] } else { vec![] });
        peak = peak.max(h.app.sand.len());
        crumbled = crumbled.max(h.app.sand_fade);
    }
    assert!(crumbled > 0.2, "the page edge breaks up while it moves: {crumbled}");
    assert_eq!(h.app.sand_dir, 1.0, "scrolling down: the content leaves through the top");
    assert!(h.app.sand_last_offset.unwrap_or(0.0) > 40.0, "the page really scrolled: {:?}", h.app.sand_last_offset);
    assert!(peak > 10, "scrolling down must throw sand, saw {peak}");
    assert!(h.app.sand.positions().all(|p| p.x.is_finite() && p.y.is_finite()));
    // and the sand settles by itself
    for _ in 0..90 {
        h.frame(vec![]);
    }
    assert_eq!(h.app.sand.len(), 0, "all grains are gone after a few seconds");
    assert!(h.app.sand_fade < 0.05, "and the edge is whole again: {}", h.app.sand_fade);
}

#[test]
fn pushing_against_an_end_of_the_page_does_nothing() {
    let _g = lock();
    let mut h = scrolling_settings(true, true);
    // at the very top, scrolling further up: no sand, the edge stays whole
    let mut fade = 0.0f32;
    for i in 0..30 {
        h.frame(if i % 3 == 0 { vec![wheel(300.0)] } else { vec![] });
        assert_eq!(h.app.sand.len(), 0, "no sand at the top end (frame {i})");
        fade = fade.max(h.app.sand_fade);
    }
    assert!(fade < 0.02, "the edge does not crumble at the top end: {fade}");

    // go all the way down: moving is what makes sand
    let mut moved = 0;
    for _ in 0..10 {
        moved = moved.max(scroll_by(&mut h, -600.0, 3, 6));
    }
    assert!(moved > 0, "scrolling down still crumbles the page");
    for _ in 0..120 {
        h.frame(vec![]);
    }
    assert_eq!(h.app.sand.len(), 0);
    let at_bottom = h.app.sand_last_offset.unwrap_or(0.0);
    assert!(at_bottom > 100.0, "it is at the bottom now: {at_bottom}");

    // at the bottom end, scrolling further down: nothing
    for i in 0..30 {
        h.frame(if i % 3 == 0 { vec![wheel(-300.0)] } else { vec![] });
        assert_eq!(h.app.sand.len(), 0, "no sand at the bottom end (frame {i})");
    }
    assert!(h.app.sand_fade < 0.02, "{}", h.app.sand_fade);
    assert_eq!(h.app.sand_last_offset.unwrap_or(0.0), at_bottom, "the page did not move");
}

#[test]
fn sand_and_motion_can_be_switched_off() {
    let _g = lock();
    let mut quiet = scrolling_settings(true, false);
    assert_eq!(scroll_by(&mut quiet, -220.0, 4, 16), 0, "sand switched off");
    assert_eq!(scroll_by(&mut quiet, 300.0, 1, 3), 0, "and nothing at an end");

    let mut still = scrolling_settings(false, true);
    assert!(!fx::enabled());
    assert_eq!(scroll_by(&mut still, -220.0, 4, 16), 0, "animations off turn the sand off too");
    // fades jump straight to their end, pages need no time to appear
    assert_eq!(ui::anim(&still.ctx, egui::Id::new("t"), true, 5.0), 1.0);
    assert_eq!(fx::progress(1.0, 1.0, 0.0, 1.0), 1.0);
    LimeApp::apply_prefs(&still.ctx, &prefs::UiPrefs::default());
    assert!(fx::enabled());
}

#[test]
fn pages_fade_in_and_cards_fly_in_one_by_one() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("A"), fabric_instance("B"), fabric_instance("C")]);
    h.app.state.ui.animations = true;
    LimeApp::apply_prefs(&h.ctx, &h.app.state.ui.clone());
    for _ in 0..12 {
        h.frame(vec![]);
    }
    let before = h.app.page_t0;
    h.click("Скины");
    assert_eq!(h.app.page, Page::Skins);
    assert!(h.app.page_t0 > before, "a new page restarts the transition");
    h.click("Библиотека");
    assert_eq!(h.app.page_seen, Page::Home);
    // right after the switch the cards are still flying in: lower than their final place
    let t0 = h.app.page_t0;
    let rects: Vec<Rect> = ["card:A", "card:B", "card:C"].iter().map(|l| h.rects(l)[0]).collect();
    for _ in 0..16 {
        h.frame(vec![]);
    }
    assert!(h.t as f64 - t0 > 0.5);
    let settled: Vec<Rect> = ["card:A", "card:B", "card:C"].iter().map(|l| h.rects(l)[0]).collect();
    for (a, b) in rects.iter().zip(&settled) {
        assert_eq!((a.min.x, a.size()), (b.min.x, b.size()), "cards only move vertically while flying in");
    }
}

#[test]
fn the_skin_figure_turns_around_smoothly() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("A")]);
    h.size = egui::vec2(1280.0, 1000.0);
    h.click("Скины");
    h.app.pick_override = Some(write_skin(&h.root, "s.png", 64, 64, 50));
    h.click("Загрузить скин");
    h.frame(vec![]);
    assert!(h.app.skin_flip.is_none());
    h.click("Сзади");
    assert_eq!(h.app.skin_view, skins::View::Back);
    assert!(matches!(h.app.skin_flip, Some((_, skins::View::Front))), "turning from the front");
    for _ in 0..12 {
        h.frame(vec![]);
    }
    assert!(h.app.skin_flip.is_none(), "the turn is over after a third of a second");
}

#[test]
fn hover_and_selection_fade_instead_of_jumping() {
    let _g = lock();
    let h = H::new(vec![]);
    let id = egui::Id::new("fade-test");
    let mut seen = Vec::new();
    for k in 0..8 {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0))), time: Some(50.0 + k as f64 * 0.05), ..Default::default() };
        done(h.ctx.run_ui(raw, |_| {
            // (the first look at a state has nothing to fade from: start from "off")
            seen.push(ui::anim(&h.ctx, id, k > 0, 0.2));
        }));
    }
    assert!(seen[0] < 0.1, "starts at the beginning: {seen:?}");
    assert!(seen.windows(2).all(|w| w[1] >= w[0]), "only grows: {seen:?}");
    assert!(seen.iter().any(|v| *v > 0.1 && *v < 0.95), "has in-between values: {seen:?}");
    assert!(*seen.last().unwrap() > 0.95, "ends at the target: {seen:?}");
}

#[test]
fn a_gliding_number_eases_out_and_can_change_course() {
    let _g = lock();
    let h = H::new(vec![]);
    let id = egui::Id::new("glide");
    let mut at = |time: f64, target: f32| {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0))), time: Some(time), ..Default::default() };
        let mut v = 0.0;
        done(h.ctx.run_ui(raw, |_| v = ui::tween(&h.ctx, id, target, 0.4)));
        v
    };
    assert_eq!(at(100.0, 10.0), 10.0, "the first value is taken as it is");
    let mut seen = vec![at(100.05, 110.0)];
    for k in 2..=10 {
        seen.push(at(100.0 + k as f64 * 0.05, 110.0));
    }
    assert_eq!(seen[0], 10.0, "the glide starts at the moment the target changes");
    assert!(seen[1] > 30.0 && seen[1] < 60.0, "then moves at once: {seen:?}");
    assert!(seen.windows(2).all(|w| w[1] >= w[0]), "only forward: {seen:?}");
    let first_step = seen[1] - seen[0];
    let last_step = seen[8] - seen[7];
    assert!(first_step > last_step * 3.0, "fast at first, slow at the end: {seen:?}");
    assert!((seen[9] - 110.0).abs() < 0.5, "arrives: {seen:?}");
    // a new target in the middle of the way starts from where it is now
    let mid = at(101.0, 0.0);
    assert!(mid > 100.0, "{mid}");
    let next = at(101.05, 0.0);
    assert!(next < mid && next > 50.0, "turns around smoothly: {mid} -> {next}");
}

// ------------------------------------------------------------------ project card

fn png_bytes(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w, h, image::Rgba([rgb[0], rgb[1], rgb[2], 255])))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

fn project_json(id: &str, kind: &str, base: &str) -> String {
    format!(
        r#"{{"id":"{id}","slug":"{id}","title":"Card {id}","description":"Short text","project_type":"{kind}",
        "body":"Hello **world** and [a link](https://example.com).\n\n- point one\n- point two","icon_url":null,"downloads":12345,"followers":67,
        "categories":["optimization"],"additional_categories":[],"updated":"2026-09-15T06:35:41Z",
        "gallery":[{{"url":"{base}/img/a_350.png","raw_url":"{base}/img/a.png","featured":true,"title":"First","description":"One","ordering":0}},
                   {{"url":"{base}/img/b_350.png","raw_url":"{base}/img/b.png","featured":false,"title":null,"description":null,"ordering":1}}]}}"#
    )
}

fn card_version(id: &str, number: &str, games: &str, loaders: &str, file_url: &str, filename: &str, bytes: &[u8]) -> String {
    format!(
        r#"{{"id":"{id}","project_id":"AAA","name":"{number}","version_number":"{number}","version_type":"release","game_versions":[{games}],"loaders":[{loaders}],"date_published":"2026-01-02T00:00:00Z","downloads":10,"files":[{{"url":"{file_url}","filename":"{filename}","primary":true,"size":2048,"hashes":{{"sha1":"{}"}}}}],"dependencies":[]}}"#,
        sha1_hex(bytes)
    )
}

#[test]
fn a_catalog_card_opens_the_project_with_description_versions_and_gallery() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let jar = b"fitting-jar".to_vec();
    let fit = card_version("v1", "2.0", r#""26.3""#, r#""fabric""#, &format!("{base}/files/fit.jar"), "fit.jar", &jar);
    let old = card_version("v2", "1.0", r#""1.20.1""#, r#""forge""#, &format!("{base}/files/old.jar"), "old.jar", b"old");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium")])),
        route("/project/AAA/version", 200, format!("[{fit},{old}]")),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
        route("/img/a_350.png", 200, png_bytes(320, 180, [200, 40, 40])),
        route("/img/b_350.png", 200, png_bytes(320, 180, [40, 200, 40])),
        route("/img/a.png", 200, png_bytes(1280, 720, [200, 40, 40])),
        route("/img/b.png", 200, png_bytes(1280, 720, [40, 200, 40])),
        route("/version_files", 200, "{}"),
        route("/files/fit.jar", 200, jar.clone()),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);

    // a click on the card itself (not on its buttons) opens the project
    h.click("card:AAA");
    assert_eq!(h.app.page, Page::Project, "screen: {:?}", h.labels());
    h.wait("project and versions loaded", 10, |a| {
        a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none())
    });
    let view = h.app.project_view.as_ref().unwrap();
    assert_eq!(view.versions.len(), 2);
    assert!(view.body.iter().any(|b| matches!(b, crate::markdown::Block::Item(..))), "the description is read as markdown");
    assert!(h.has("Установить") && h.has("Modrinth"), "header buttons; screen: {:?}", h.labels());

    // versions: both are listed, the filter keeps only the one that fits the instance
    h.click("Версии");
    assert_eq!(h.rects("Установить эту версию").len(), 2, "screen: {:?}", h.labels());
    h.click("versions:only-fitting");
    assert_eq!(h.rects("Установить эту версию").len(), 1);
    // installing that exact version puts its file into the instance
    h.click("Установить эту версию");
    h.wait("installed", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let installed = instance::instance_mines(&h.root, "26.3 fabric").join("mods/fit.jar");
    assert_eq!(std::fs::read(&installed).expect("the chosen version is installed"), jar);

    // gallery: previews load in the background, a click opens the large view with arrows
    h.click("Галерея");
    h.wait("previews loaded", 10, |a| {
        a.pics.keys().filter(|k| k.contains("/img/") && k.contains("_350")).count() == 2 && a.pics.values().all(|t| t.is_some())
    });
    h.click("gallery:0");
    assert_eq!(h.app.project_view.as_ref().unwrap().lightbox, Some(0));
    assert!(h.has("lightbox") && h.has("Следующее"), "screen: {:?}", h.labels());
    h.wait("the large picture", 10, |a| a.pics.keys().any(|k| k.ends_with("/img/a.png")));
    h.press(Key::ArrowRight);
    assert_eq!(h.app.project_view.as_ref().unwrap().lightbox, Some(1));
    h.click("Следующее");
    assert_eq!(h.app.project_view.as_ref().unwrap().lightbox, Some(0), "the arrows go round");
    h.click("Закрыть просмотр");
    assert_eq!(h.app.project_view.as_ref().unwrap().lightbox, None);

    h.click("Назад в каталог");
    assert_eq!(h.app.page, Page::Mods);
    assert_eq!(h.app.mods.results.len(), 1, "the catalog keeps its results");
}

#[test]
fn every_kind_of_project_has_a_card() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let pack = card_version("p1", "5.0", r#""26.3""#, r#""fabric""#, &format!("{base}/files/pack-5.mrpack"), "Pack-5.mrpack", b"zip");
    let shader = card_version("s1", "r5", r#""26.3""#, r#""iris","optifine""#, &format!("{base}/files/s.zip"), "s.zip", b"zip");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Thing")])),
        route("/project/AAA/version", 200, format!("[{pack},{shader}]")),
        route("/project/AAA", 200, project_json("AAA", "shader", &base)),
        route("/img/", 200, png_bytes(32, 18, [1, 2, 3])),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    for (tab, kind) in [("Ресурспаки", mods::ContentKind::ResourcePack), ("Шейдеры", mods::ContentKind::Shader), ("Моды", mods::ContentKind::Mod)] {
        h.click(tab);
        h.wait("search", 10, |a| a.mods.searched && a.content_kind == kind);
        h.click("card:AAA");
        h.wait("card loaded", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none()));
        assert_eq!(h.app.project_view.as_ref().unwrap().kind, project::ProjectKind::Content(kind));
        for t in ["Версии", "Галерея", "Описание"] {
            h.click(t);
        }
        h.click("Назад в каталог");
    }

    // modpacks: «Версии» opens the card on its versions; a chosen version installs from its own .mrpack
    h.click("Модпаки");
    h.wait("modpack search", 10, |a| a.packs.searched);
    h.click("Версии");
    assert_eq!(h.app.page, Page::Project);
    let view = h.app.project_view.as_ref().unwrap();
    assert_eq!((view.kind, view.tab), (project::ProjectKind::Modpack, project::TAB_VERSIONS));
    h.wait("versions", 10, |a| a.project_view.as_ref().is_some_and(|v| v.versions_job.is_none()));
    h.click_nth("Установить эту версию", 0);
    h.wait("pack install finished", 20, |a| a.pack_install_job.is_none());
    assert!(h.mock.requests().iter().any(|r| r.contains("/files/pack-5.mrpack")), "{:?}", h.mock.requests());
}

/// Pictures of the project card with real Modrinth data (needs the internet):
/// `LIMECRAFT_SNAPSHOT_DIR=<dir> cargo test snapshots_of_project_cards -- --ignored`
#[test]
#[ignore]
fn snapshots_of_project_cards() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    unsafe { std::env::remove_var("LIMECRAFT_MODRINTH_API") };
    let loaded = |a: &LimeApp| a.project_view.as_ref().is_some_and(|v| v.project_job.is_none() && v.versions_job.is_none());
    let settle = |h: &mut H, secs: u64| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.frame(vec![]);
        }
    };
    for (n, (kind_tab, slug)) in [("Моды", "sodium"), ("Шейдеры", "complementary-reimagined"), ("Ресурспаки", "fresh-animations")].iter().enumerate() {
        h.click("Каталог");
        h.click(kind_tab);
        h.wait("search", 30, |a| a.mods.searched);
        let mut hit = h.app.mods.results.first().cloned().expect("results");
        if let Ok(p) = modrinth::get_project(&install::make_client(), slug) {
            hit.project_id = p.id;
            hit.title = p.title;
            hit.icon_url = p.icon_url;
            hit.slug = p.slug;
            hit.description = p.description;
        }
        if n == 0 {
            settle(&mut h, 3);
            h.snapshot("0-catalog");
        }
        let kind = h.app.content_kind;
        h.app.open_project(&hit, project::ProjectKind::Content(kind), project::TAB_ABOUT);
        h.wait("card", 30, loaded);
        settle(&mut h, 4);
        h.snapshot(&format!("{n}-a-about"));
        h.click("Версии");
        settle(&mut h, 1);
        h.snapshot(&format!("{n}-b-versions"));
        h.click("Галерея");
        settle(&mut h, 6);
        h.snapshot(&format!("{n}-c-gallery"));
        if h.has("gallery:0") {
            h.click("gallery:0");
            settle(&mut h, 6);
            h.snapshot(&format!("{n}-d-lightbox"));
            h.press(Key::Escape);
        }
        h.click("Назад в каталог");
    }
    h.click("Модпаки");
    h.wait("packs", 30, |a| a.packs.searched);
    h.click("Версии");
    h.wait("card", 30, loaded);
    settle(&mut h, 3);
    h.snapshot("3-b-modpack-versions");
    // the soft style
    h.app.state.ui.style = prefs::UiStyle::Soft;
    LimeApp::apply_prefs(&h.ctx, &h.app.state.ui);
    h.click("Описание");
    settle(&mut h, 2);
    h.snapshot("3-a-modpack-about-soft");
}

#[test]
fn the_modrinth_button_opens_the_project_page_in_the_browser() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium")])),
        route("/project/AAA/version", 200, "[]"),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
    ]);
    h.app.opened_links = Some(Vec::new());
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some()));
    h.click("Modrinth");
    assert_eq!(h.app.opened_links.as_deref(), Some(&["https://modrinth.com/mod/AAA".to_string()][..]));
    // links inside the description go the same way
    h.app.open_link("javascript:alert(1)");
    assert_eq!(h.app.opened_links.as_ref().unwrap().len(), 1, "only web links are opened");
}

// ------------------------------------------------------------------ catalog 2.0

/// A search answer with `ids` as hits and `total` matches on the server.
fn page_json(ids: &[String], total: usize) -> String {
    let items: Vec<String> = ids.iter().map(|i| hit(i, &format!("Mod {i}"))).collect();
    format!(r#"{{"hits":[{}],"total_hits":{total}}}"#, items.join(","))
}

fn last_search(h: &H) -> String {
    decoded(h.searches().last().expect("a search was made"))
}

#[test]
fn sorting_and_categories_change_the_search() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium")])),
        route(
            "/tag/category",
            200,
            r#"[{"icon":"<svg/>","name":"magic","project_type":"mod","header":"categories"},
                {"icon":"<svg/>","name":"optimization","project_type":"mod","header":"categories"},
                {"icon":"<svg/>","name":"shadows","project_type":"shader","header":"features"}]"#,
        ),
    ]);
    h.click("Каталог");
    h.wait("first search", 10, |a| a.mods.searched);
    assert!(last_search(&h).contains("index=downloads"), "an empty query lists popular projects");

    // sort order
    h.click("sort");
    h.click("sort:Новые");
    h.wait("sorted search", 10, |a| !a.mods.busy());
    assert!(last_search(&h).contains("index=newest"), "{}", last_search(&h));

    // categories: the panel loads them, a chip filters, a click on a chosen one takes it away
    h.click("Категории");
    h.wait("categories loaded", 10, |a| !a.tags.busy());
    h.frame(vec![]);
    assert!(h.has("category:magic") && h.has("category:optimization"), "screen: {:?}", h.labels());
    assert!(!h.has("category:shadows"), "only categories of mods");
    h.click("category:magic");
    h.wait("filtered search", 10, |a| !a.mods.busy());
    let s = last_search(&h);
    assert!(s.contains(r#"["categories:magic"]"#) && s.contains("index=newest"), "{s}");
    h.click("category:optimization");
    h.wait("second filter", 10, |a| !a.mods.busy());
    let s = last_search(&h);
    assert!(s.contains(r#"["categories:magic"],["categories:optimization"]"#), "every category must match: {s}");
    h.click("selected:magic");
    h.wait("one filter less", 10, |a| !a.mods.busy());
    assert_eq!(h.app.mods.categories, ["optimization"]);
    assert!(!last_search(&h).contains("categories:magic"));

    // another content type starts without the categories of mods
    h.click("Шейдеры");
    h.wait("shader search", 10, |a| a.mods.searched && !a.mods.busy());
    assert!(!last_search(&h).contains("categories:optimization"), "{}", last_search(&h));
}

#[test]
fn the_next_page_loads_while_scrolling_down() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let first: Vec<String> = (0..20).map(|i| format!("P{i:02}")).collect();
    let second: Vec<String> = (20..25).map(|i| format!("P{i:02}")).collect();
    h.mock.set(vec![route_seq(
        "/search",
        vec![(200, page_json(&first, 25).into_bytes()), (200, page_json(&second, 25).into_bytes())],
    )]);
    h.click("Каталог");
    h.wait("first page", 10, |a| a.mods.searched);
    assert_eq!(h.app.mods.results.len(), 20);
    assert!(h.app.mods.has_more());
    assert_eq!(h.searches().len(), 1, "the end of the list is not in view yet");

    for _ in 0..80 {
        if h.app.mods.results.len() == 25 {
            break;
        }
        h.frame(vec![Event::PointerMoved(Pos2::new(640.0, 500.0)), wheel(-600.0)]);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.wait("second page", 10, |a| a.mods.results.len() == 25);
    let s = h.searches();
    assert_eq!(s.len(), 2, "{s:?}");
    assert!(s[1].contains("offset=20"), "{}", s[1]);
    for _ in 0..10 {
        h.frame(vec![wheel(-600.0)]);
    }
    assert!(!h.app.mods.has_more());
    assert_eq!(h.searches().len(), 2, "nothing more is asked once everything is here");
}

/// Put a jar into the instance; returns the `/version_files` answer that makes Modrinth
/// know it as version `number` of `project`.
fn install_known_jar(h: &H, instance: &str, file: &str, bytes: &[u8], project: &str, number: &str) -> String {
    let dir = instance::instance_mines(&h.root, instance).join("mods");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(file), bytes).unwrap();
    let v = version_json("old", project, &format!("{}/files/{file}", h.mock.url()), file, bytes, "")
        .replace(r#""version_number":"1.0.0""#, &format!(r#""version_number":"{number}""#));
    format!(r#"{{"{}":{v}}}"#, sha1_hex(bytes))
}

#[test]
fn installed_projects_are_marked_and_another_version_replaces_the_file() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let known = install_known_jar(&h, "26.3 fabric", "sodium-1.jar", b"old-jar", "AAA", "1.0");
    let new_jar = b"new-jar".to_vec();
    let v2 = card_version("v2", "2.0", r#""26.3""#, r#""fabric""#, &format!("{base}/files/sodium-2.jar"), "sodium-2.jar", &new_jar);
    let v1 = card_version("v1", "1.0", r#""26.3""#, r#""fabric""#, &format!("{base}/files/sodium-1.jar"), "sodium-1.jar", b"old-jar");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium"), ("BBB", "Lithium")])),
        route("/version_files", 200, known),
        route("/projects", 200, "[]"),
        route("/project/AAA/version", 200, format!("[{v2},{v1}]")),
        route("/version/v2", 200, v2),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
        route("/files/sodium-2.jar", 200, new_jar.clone()),
    ]);
    h.click("Каталог");
    h.wait("search and installed list", 10, |a| a.mods.searched && a.installed_job.is_none() && !a.installed_items.is_empty());
    h.frame(vec![]);
    assert_eq!(h.rects("Установлено").len(), 1, "screen: {:?}", h.labels());
    assert_eq!(h.rects("Установить").len(), 1, "only the other project can be installed");

    // the card knows it too: the installed version is marked, another one replaces it
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none()));
    assert!(h.has("Установлено") && !h.has("Установить"), "screen: {:?}", h.labels());
    h.click("Версии");
    assert_eq!(h.rects("Установить эту версию").len(), 1, "the installed version has no install key");
    h.click("Установить эту версию");
    h.wait("replaced", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    assert_eq!(std::fs::read(mods.join("sodium-2.jar")).expect("the new version"), new_jar);
    assert!(!mods.join("sodium-1.jar").exists(), "the old file is gone: never two copies");
}

#[test]
fn favorites_are_kept_and_listed_by_type() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium"), ("BBB", "Lithium")])),
        route("/project/BBB/version", 200, "[]"),
        route("/project/BBB", 200, project_json("BBB", "mod", &base)),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click_nth("В избранное", 1);
    assert_eq!(h.app.state.favorites.len(), 1);
    assert_eq!(h.app.state.favorites[0].project_id, "BBB");
    assert_eq!(instance::load_state(&h.root).favorites.len(), 1, "saved to disk");
    assert_eq!(h.rects("Убрать из избранного").len(), 1);

    h.click("Избранное");
    assert!(h.has("card:BBB") && !h.has("card:AAA"), "screen: {:?}", h.labels());
    h.click("card:BBB");
    assert_eq!(h.app.page, Page::Project);
    assert_eq!(h.app.project_view.as_ref().unwrap().kind, project::ProjectKind::Content(mods::ContentKind::Mod));
    h.click("Убрать из избранного");
    assert!(h.app.state.favorites.is_empty());
    h.click("Назад в каталог");
    assert!(!h.has("card:BBB"), "the list is empty now");
}

#[test]
fn a_category_of_a_card_filters_the_catalog() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Sodium")])),
        route("/project/AAA/version", 200, "[]"),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some()));
    h.click("card-category:optimization");
    assert_eq!(h.app.page, Page::Mods);
    assert_eq!(h.app.mods.categories, ["optimization"]);
    h.wait("filtered search", 10, |a| !a.mods.busy());
    assert!(last_search(&h).contains(r#"["categories:optimization"]"#), "{}", last_search(&h));
    assert!(h.has("selected:optimization"), "the filter is shown and can be taken away");
}

/// Pictures of the catalog with real Modrinth data (needs the internet):
/// `LIMECRAFT_SNAPSHOT_DIR=<dir> cargo test snapshots_of_the_catalog -- --ignored`
#[test]
#[ignore]
fn snapshots_of_the_catalog() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    unsafe { std::env::remove_var("LIMECRAFT_MODRINTH_API") };
    let settle = |h: &mut H, secs: u64| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.frame(vec![]);
        }
    };
    h.click("Каталог");
    h.wait("search", 30, |a| a.mods.searched);
    h.click("categories:toggle");
    h.wait("categories", 30, |a| !a.tags.busy());
    h.click("category:optimization");
    h.wait("filtered", 30, |a| !a.mods.busy());
    settle(&mut h, 3);
    h.snapshot("c1-filters-open");
    h.click("categories:toggle");
    h.click("sort");
    settle(&mut h, 1);
    h.snapshot("c2-sort-open");
    h.click("sort:Обновлённые");
    h.wait("sorted", 30, |a| !a.mods.busy());
    h.click_nth("В избранное", 0);
    h.click_nth("В избранное", 1);
    settle(&mut h, 3);
    h.snapshot("c3-sorted-with-stars");
    // the end of the list: the next page comes in
    for _ in 0..60 {
        h.frame(vec![Event::PointerMoved(Pos2::new(640.0, 500.0)), wheel(-500.0)]);
    }
    settle(&mut h, 3);
    h.snapshot("c4-scrolled");
    for _ in 0..30 {
        h.frame(vec![Event::PointerMoved(Pos2::new(640.0, 500.0)), wheel(5000.0)]);
    }
    settle(&mut h, 1);
    h.click("Шейдеры");
    h.wait("shaders", 30, |a| a.mods.searched && !a.mods.busy());
    h.click("categories:toggle");
    h.wait("categories", 30, |a| !a.tags.busy());
    settle(&mut h, 3);
    h.snapshot("c5-shader-categories");
    h.click("Модпаки");
    h.wait("packs", 30, |a| a.packs.searched);
    h.click_nth("В избранное", 0);
    settle(&mut h, 3);
    h.snapshot("c6-modpacks");
    h.click("Избранное");
    settle(&mut h, 3);
    h.snapshot("c7-favorites");
    // the soft style
    h.app.state.ui.style = prefs::UiStyle::Soft;
    LimeApp::apply_prefs(&h.ctx, &h.app.state.ui);
    h.click_nth("Каталог", 1);
    h.click("category:shadows");
    settle(&mut h, 2);
    h.snapshot("c8-soft-filters");
}

// ------------------------------------------------------------------ project card+ (1.0.3)

#[allow(clippy::too_many_arguments)]
fn version_with(id: &str, project: &str, number: &str, date: &str, deps: &str, changelog: &str, file_url: &str, filename: &str, bytes: &[u8]) -> String {
    format!(
        r#"{{"id":"{id}","project_id":"{project}","name":"{number}","version_number":"{number}","version_type":"release","game_versions":["26.3"],"loaders":["fabric"],"date_published":"{date}","downloads":1,"changelog":{},"files":[{{"url":"{file_url}","filename":"{filename}","primary":true,"size":100,"hashes":{{"sha1":"{}"}}}}],"dependencies":[{deps}]}}"#,
        serde_json::to_string(changelog).unwrap(),
        sha1_hex(bytes)
    )
}

fn project_min(id: &str, title: &str, kind: &str) -> String {
    format!(r#"{{"id":"{id}","slug":"{id}","title":"{title}","description":"{title} does things","project_type":"{kind}","downloads":5,"followers":1,"categories":[]}}"#)
}

#[test]
fn the_dependencies_tab_lists_and_installs_what_is_missing() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let dep_jar = b"api-jar".to_vec();
    let deps = r#"{"project_id":"API","version_id":null,"dependency_type":"required"},
                  {"project_id":"OPT","version_id":null,"dependency_type":"optional"},
                  {"project_id":"BAD","version_id":null,"dependency_type":"incompatible"}"#;
    let main_v = version_with("v1", "AAA", "2.0", "2026-02-01T00:00:00Z", deps, "", &format!("{base}/files/main.jar"), "main.jar", b"main");
    let api_v = version_with("a1", "API", "9.0", "2026-01-01T00:00:00Z", "", "", &format!("{base}/files/api.jar"), "api.jar", &dep_jar);
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Main")])),
        route("/project/AAA/version", 200, format!("[{main_v}]")),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
        route("/project/API/version", 200, format!("[{api_v}]")),
        route("/projects", 200, format!("[{},{},{}]", project_min("API", "Fabric API", "mod"), project_min("OPT", "Nice Extra", "mod"), project_min("BAD", "Clashing Mod", "mod"))),
        route("/version_files", 200, "{}"),
        route("/files/api.jar", 200, dep_jar.clone()),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none()));
    h.click("Зависимости");
    h.wait("dependencies", 10, |a| a.project_view.as_ref().is_some_and(|v| v.deps.is_some()));
    h.frame(vec![]);
    let items = &h.app.project_view.as_ref().unwrap().deps.as_ref().unwrap().items;
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].hit.title, "Fabric API", "required first");
    assert!(h.has("dep-install:API") && h.has("dep-install:OPT") && !h.has("dep-install:BAD"), "screen: {:?}", h.labels());
    assert!(h.has("Установить недостающие обязательные (1)"), "screen: {:?}", h.labels());

    h.click("dep-install:API");
    h.wait("dependency installed", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    assert_eq!(std::fs::read(mods.join("api.jar")).expect("the dependency"), dep_jar);
    assert!(!mods.join("main.jar").exists(), "only the dependency was installed");
}

#[test]
fn an_installed_project_can_be_updated_from_its_card_and_changes_unfold() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let known = install_known_jar(&h, "26.3 fabric", "m-1.jar", b"m1", "AAA", "1.0");
    let v2 = version_with("v2", "AAA", "2.0", "2026-03-01T00:00:00Z", "", "## What is new\n\n- faster chunks", &format!("{base}/files/m-2.jar"), "m-2.jar", b"m2");
    let v1 = version_with("v1", "AAA", "1.0", "2026-01-01T00:00:00Z", "", "", &format!("{base}/files/m-1.jar"), "m-1.jar", b"m1");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Main")])),
        route("/version_files", 200, known),
        route("/projects", 200, "[]"),
        route("/project/AAA/version", 200, format!("[{v1},{v2}]")),
        route("/version/v2", 200, v2),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
        route("/files/m-2.jar", 200, "m2"),
    ]);
    h.click("Каталог");
    h.wait("installed list", 10, |a| a.mods.searched && !a.installed_items.is_empty());
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none()));
    h.frame(vec![]);
    let v = h.app.project_view.as_ref().unwrap();
    assert_eq!(v.versions[0].version_number, "2.0", "newest first");
    assert!(h.has("Обновить до 2.0") && h.has("Удалить из сборки"), "screen: {:?}", h.labels());

    // changes of a version unfold in the list
    h.click("Версии");
    assert!(h.has("changes:v2") && !h.has("changes:v1"), "only versions with notes: {:?}", h.labels());
    h.click("changes:v2");
    assert!(h.app.project_view.as_ref().unwrap().expanded.contains("v2"));
    assert!(h.app.project_view.as_ref().unwrap().changelogs.contains_key("v2"));

    h.click("Обновить до 2.0");
    h.wait("updated", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    assert!(mods.join("m-2.jar").exists() && !mods.join("m-1.jar").exists(), "the file was replaced");
}

#[test]
fn removing_from_the_card_deletes_the_file() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let known = install_known_jar(&h, "26.3 fabric", "gone.jar", b"gone", "AAA", "1.0");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Main")])),
        route("/version_files", 200, known),
        route("/projects", 200, "[]"),
        route("/project/AAA/version", 200, "[]"),
        route("/project/AAA", 200, project_json("AAA", "mod", &base)),
    ]);
    h.click("Каталог");
    h.wait("installed list", 10, |a| a.mods.searched && !a.installed_items.is_empty());
    h.click("card:AAA");
    h.wait("card", 10, |a| a.project_view.as_ref().is_some_and(|v| v.project.is_some() && v.versions_job.is_none()));
    h.frame(vec![]);
    h.click("Удалить из сборки");
    let file = instance::instance_mines(&h.root, "26.3 fabric").join("mods/gone.jar");
    assert!(!file.exists());
    assert!(!h.has("Удалить из сборки"), "the card shows it is not installed any more");
}

#[test]
fn the_cart_checks_compatibility_and_installs_what_fits() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    let base = h.mock.url();
    let a_v = version_with("a1", "AAA", "1.0", "2026-01-01T00:00:00Z", "", "", &format!("{base}/files/a.jar"), "a.jar", b"aaa");
    h.mock.set(vec![
        route("/search", 200, search_json(&[("AAA", "Fits"), ("BBB", "Nothing For You")])),
        route("/project/AAA/version", 200, format!("[{a_v}]")),
        route("/project/BBB/version", 200, "[]"),
        route("/version_files", 200, "{}"),
        route("/projects", 200, "[]"),
        route("/files/a.jar", 200, "aaa"),
    ]);
    h.click("Каталог");
    h.wait("search", 10, |a| a.mods.searched);
    h.click_nth("В корзину", 0);
    h.click_nth("В корзину", 0);
    assert_eq!(h.app.cart.items.len(), 2, "screen: {:?}", h.labels());
    h.click("Корзина · 2");
    h.wait("checked", 10, |a| a.cart.fit.len() == 2 && a.cart.job.is_none());
    h.frame(vec![]);
    assert!(h.has("Установить всё (1)"), "only the fitting project counts; screen: {:?}", h.labels());
    h.click("Установить всё (1)");
    h.wait("installed", 20, |a| a.mod_install_job.is_none() && a.mod_install_report.is_some());
    let mods = instance::instance_mines(&h.root, "26.3 fabric").join("mods");
    assert!(mods.join("a.jar").exists());
    assert_eq!(h.app.cart.items.len(), 1, "what was installed left the cart");
    assert_eq!(h.app.cart.items[0].hit.project_id, "BBB");
    h.click("Очистить");
    assert!(h.app.cart.items.is_empty());
}

#[test]
fn install_progress_is_visible_on_every_page() {
    let _g=lock();let mut h=H::new(vec![fabric_instance("progress")]);
    h.app.mod_install_prog=Some(Arc::new(install::InstallProgress::new()));
    for page in [Page::Home,Page::Mods,Page::Skins,Page::Other,Page::Instance] {
        h.app.page=page;h.frame(vec![]);assert!(h.has("Глобальный прогресс установки"),"{page:?}");
    }
}

#[test]
fn installed_mod_switch_renames_file() {
    let _g=lock();let inst=fabric_instance("switch");let mut h=H::new(vec![inst.clone()]);
    let dir=instance::instance_mines(&h.root,&inst.name).join("mods");std::fs::create_dir_all(&dir).unwrap();std::fs::write(dir.join("switch.jar"),b"jar").unwrap();
    h.app.installed_items=mods::scan(&h.root,&inst.name,mods::ContentKind::Mod).unwrap();h.app.installed_for=Some((inst.name.clone(),mods::ContentKind::Mod));h.app.page=Page::Instance;h.app.inst_tab=0;
    h.frame(vec![]);h.click("Активность: switch.jar");assert!(dir.join("switch.jar.disabled").is_file());assert!(!dir.join("switch.jar").exists());
}

/// Pictures of the 1.0.3 card features with real Modrinth data (needs the internet):
/// `LIMECRAFT_SNAPSHOT_DIR=<dir> cargo test snapshots_of_card_plus -- --ignored`
#[test]
#[ignore]
fn snapshots_of_card_plus() {
    let _g = lock();
    let mut h = H::new(vec![fabric_instance("26.3 fabric")]);
    unsafe { std::env::remove_var("LIMECRAFT_MODRINTH_API") };
    let settle = |h: &mut H, secs: u64| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.frame(vec![]);
        }
    };
    h.click("Каталог");
    h.wait("search", 30, |a| a.mods.searched);
    // the first few popular mods go into the cart
    for _ in 0..3 {
        h.click_nth("В корзину", 0);
    }
    // Iris needs Sodium: look at its dependencies
    let hit = h.app.mods.results.iter().find(|x| x.title.contains("Iris")).cloned().expect("Iris in the popular list");
    h.app.open_project(&hit, project::ProjectKind::Content(mods::ContentKind::Mod), project::TAB_DEPS);
    h.wait("card", 30, |a| a.project_view.as_ref().is_some_and(|v| v.project_job.is_none() && v.versions_job.is_none()));
    h.wait("deps", 30, |a| a.project_view.as_ref().is_some_and(|v| v.deps.is_some()));
    settle(&mut h, 3);
    h.snapshot("d1-deps");
    h.click("Версии");
    settle(&mut h, 1);
    let first = h.app.project_view.as_ref().unwrap().versions[0].id.clone();
    if h.has(&format!("changes:{first}")) {
        h.click(&format!("changes:{first}"));
    }
    settle(&mut h, 1);
    h.snapshot("d2-changes");
    h.click("Назад в каталог");
    h.click("Корзина · 3");
    settle(&mut h, 6);
    h.snapshot("d3-cart");
}
