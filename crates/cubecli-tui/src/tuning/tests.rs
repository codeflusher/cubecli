use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use cubecli_core::tuning::{Catalog, Operation, Request, SCHEMA_VERSION};
use cubecli_core::{ProjectHandle, ProjectLayout, ProjectMeta};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;

use super::{Outcome, screen::Screen};

fn fixture() -> (tempfile::TempDir, Catalog) {
    let dir = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(dir.path());
    ProjectMeta::default().save(layout.meta_file()).unwrap();
    std::fs::create_dir(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/example.toml"),
        "[General]\nenabled = true\n",
    )
    .unwrap();
    let catalog = Catalog::load(&ProjectHandle::open(layout).unwrap()).unwrap();
    (dir, catalog)
}

fn press(screen: &mut Screen, key: KeyCode) -> Option<Outcome> {
    screen.on_key(KeyEvent::new(key, KeyModifiers::NONE))
}

#[test]
fn category_navigation_and_search_open_the_same_editor() {
    let (_dir, catalog) = fixture();
    let mut screen = Screen::new(
        catalog,
        Request {
            schema_version: SCHEMA_VERSION,
            operations: vec![],
        },
    );
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    terminal.draw(|frame| screen.render(frame)).unwrap();
    let display = terminal.backend().to_string();
    assert!(display.contains("ModConfig") && display.contains("Recipes"));
    assert!(!display.contains("enabled"));

    for _ in 0..3 {
        press(&mut screen, KeyCode::Enter);
    }
    let from_tree = screen.nav.current(&screen.catalog).unwrap().id.clone();
    press(&mut screen, KeyCode::Char('/'));
    for ch in "mod:example enabled".chars() {
        press(&mut screen, KeyCode::Char(ch));
    }
    press(&mut screen, KeyCode::Enter);
    assert_eq!(screen.nav.current(&screen.catalog).unwrap().id, from_tree);
    press(&mut screen, KeyCode::Char('e'));
    press(&mut screen, KeyCode::Char(' '));
    press(&mut screen, KeyCode::Enter);
    assert!(
        matches!(&screen.request.operations[0], Operation::ConfigSet { value, .. } if value == &json!(false))
    );
    press(&mut screen, KeyCode::Char('p'));
    let Some(Outcome::Apply(plan)) = press(&mut screen, KeyCode::Char('a')) else {
        panic!("the reviewed draft should be returned to the caller");
    };
    assert!(plan.valid());
    assert_eq!(plan.plan_id, screen.catalog.plan(&screen.request).plan_id);
}
