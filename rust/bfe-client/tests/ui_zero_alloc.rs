//! The browser's per-frame checks allocate nothing, for a 2004 row and for
//! rows that name another game: the real `ServerBrowser::matches_filters`, the
//! compatibility badge, the row's game reading, and the map filter's index in
//! the shell's map list. Nor does the 2005 HUD's chat beside a full kill list.

use bfe_battle_ui::{battle2::*, OwnedUiSurface};
use bfe_family::GameFamily;
use bfe_online::browser::{
    compatible, row_tag, FilterUpdate, ServerBrowser, ServerBrowserService, ServerContract, ServerEntry,
};
use bfe_render::hud_model2::{catalog::Catalog, language, Layout};
use bfe_shell::data::ShellMap;
use bfe_test_alloc::Counting;
use std::hint::black_box;

#[global_allocator]
static GLOBAL: Counting = Counting::new();

fn counted(mut frame: impl FnMut()) -> u32 {
    bfe_test_alloc::measure_thread(|| {
        for _ in 0..1000 {
            frame();
        }
    })
    .1
}

// The tooltip setting is read every frame, and hidden or shown the hints step without the heap.
#[test]
fn the_tooltip_setting_costs_no_allocation_per_frame() {
    use bfe_battle_ui::battle2::{tips::slot, Hints, Tips};
    let mut settings = bfe_interface::Settings::new();
    let mut hints = Hints::default();
    hints.want(slot::TAKE_OFF);
    let mut tips = Tips::default();
    for on in [true, false, true] {
        settings.set("gameplayTips", on);
        let allocations = counted(|| {
            tips.advance(black_box(&settings).get_bool("gameplayTips"), black_box(hints), 1);
            black_box(tips.strip());
        });
        assert_eq!(allocations, 0, "tooltips {on}");
    }
}

#[test]
fn dropping_other_kills_in_the_2004_hud_costs_no_allocation() {
    use bfe_render::hud_model::{layout::HudCommand as C, layout::HudFrame as H, HudModel};
    let mut hud = HudModel::new();
    hud.input[H::KILL_TEMPLATES + 3] = hud.add_text("%s KILLED %s", true) as f64;
    let a = hud.add_text("A", true) as f64;
    let b = hud.add_text("B", true) as f64;
    let allocations = counted(|| {
        hud.event(C::KILL, 3., a, b, 2.);
        hud.mark_other_kill();
        hud.drop_other_kills();
        black_box(&hud);
    });
    assert_eq!(allocations, 0);
}

#[test]
fn browser_rows_cost_no_allocation_per_frame() {
    let rows: Vec<ServerEntry> = [
        r#"{"id":"a","battle":{"map":"kam1","era":"cw"},"rotation":["swbf1/kam1:rep:conquest"]}"#,
        r#"{"id":"b","battle":{"family":"swbf9","map":"kam1"},"rotation":[{"family":"swbf9","map":"kam1"}]}"#,
        r#"{"id":"c","battle":{"family":"swbf2","map":"swbf2/kam1"},"rotation":["swbf2/kam1:gcw:hunt"],"query":"?map=swbf2/kam1"}"#,
        r#"{"id":"d","battle":{"family":"swbf1","map":"kam1"},"rotation":["swbf2/kam1:gcw:hunt"]}"#,
    ]
    .iter()
    .map(|row| serde_json::from_str(row).unwrap())
    .collect();
    let contract = ServerContract::current();
    let maps: Vec<ShellMap> = [(GameFamily::Swbf1, "bes2"), (GameFamily::Swbf2, "kam1"), (GameFamily::Swbf1, "kam1")]
        .into_iter()
        .map(|(family, id)| ShellMap { family, id: id.into(), name: id.into(), title_resolved: true, name_key: None, extracted: Some(true), eras: Default::default(), fly: None, load: None, mod_id: None, mod_name: None, mod_authors: Vec::new() })
        .collect();
    for filter in ["all", "kam1", "swbf2/kam1", "swbf9/kam1"] {
        let mut browser = ServerBrowser::default();
        browser.set_filter(FilterUpdate::Map(filter.to_string()));
        for row in &rows {
            let allocations = counted(|| {
                black_box(browser.matches_filters(black_box(row)));
                black_box(compatible(black_box(row), &contract));
                black_box(row_tag(black_box(row), &contract));
                black_box(row.family_reading());
                black_box(maps.iter().position(|m| m.has_browser_id(black_box(filter))));
            });
            assert_eq!(allocations, 0, "filter {filter}, row {}", row.id);
        }
    }
}

#[test]
fn chat_beside_a_burst_of_kills_costs_no_allocation_per_frame() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[10,60]},{"name":"Rect","values":[500,150]},{"name":"NumLines","values":[8]},
            {"name":"EventText","values":["player1.message"]}]},
            {"name":"BorderedBox","values":["strip"],"children":[
                {"name":"Rect","values":[220,36,"Center","Center"]},
                {"name":"text","values":["hint"],"children":[
                    {"name":"TextBox","values":[0.2,0.05]},{"name":"TextBreak","values":["Word"]},
                    {"name":"EventText","values":["player1.tooltips"]}]}]},
            {"name":"group","values":["player1jetpackbar"],"children":[{"name":"position","values":[4,280]},
            {"name":"BarBitmap","values":["fuel"],"children":[{"name":"EventValue","values":["player1.jetFuelFraction"]},
            {"name":"BitmapRect","values":[15,186]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    // The newest message runs past its rows, beside the jetpack bar.
    let (name, long) = ("Cedar".repeat(9), "hold the ford ".repeat(17));
    let events: Vec<_> = (0..40)
        .map(|sequence| Event {
            sequence,
            until_tick: 900 + sequence,
            audience: Audience::All,
            message: if sequence == 7 {
                Message::Chat { sender: Some(&name), text: &long }
            } else if sequence < 7 {
                Message::Chat { sender: Some("Cedar"), text: "hold the ford until the others are back" }
            } else if sequence % 5 == 0 {
                Message::Notice(Caption::Key("TIME BOMB"))
            } else {
                Message::Kill { killer: if sequence % 3 == 0 { "" } else { "Kestrel" }, victim: "Wren", weapon: "", weapon_name: Some("TIME BOMB") }
            },
        })
        .collect();
    let team = |id| Team { id, name: Caption::Literal("Cedar"), icon: "", score: 0, target: None, reinforcements: None, show_score: false, bleed: 0. };
    let view = BattleView {
        events: &events,
        // Force the expanded bordered strip when the language changes.
        body: Some(Body {
            subject: Subject::default(), role: Role::Trooper, health: Gauge::default(), stamina: Gauge::default(),
            exhausted: false, blocking: false, map: [Sample::steady(0.5); 2], yaw: Sample::default(), slots: [None; 2], reticle: "",
        }),
        enter_prompt: Some(Caption::Literal(&long)),
        ..BattleView::for_hero_assault(400, Phase::Playing, (4, 1), Caption::Literal("Marsh"), "", [team(1), team(2)])
    };
    for (enhanced, tracked) in [(false, false), (false, true), (true, false), (true, true)] {
        screens.reticle.enhanced = enhanced;
        surface.batch.track_anchors = tracked;
        let mut frame = || {
            surface.batch.begin();
            screens.draw(&mut surface, black_box(&view), [1280., 720.], 0.5);
        };
        // A language chosen during the battle may cost its first frame only.
        for code in ["en", "fr", "de", "en"] {
            language::preview(language::available().find(|l| l.code() == code).unwrap());
            frame();
            assert_eq!(counted(&mut frame), 0, "{code}, enhanced {enhanced}, headset {tracked}");
        }
        assert!(surface.batch.count > 50);
    }
}
