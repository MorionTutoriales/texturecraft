//! Each band of the Brush section has a reset that puts back only that band's settings, grouped as the reference groups them

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::paint::{Alignment, BrushAlpha, BrushSettings, StampBlending, Symmetry};
use texturecraft_ui_egui::TextureCraftApp;

/// The default window; Properties shows only the top of the brush there, so lower bands are scrolled to
const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

/// Frames for the first layout and fonts to settle
const STARTUP_FRAMES: usize = 4;

/// Frames for a click to reach the brush settings and the panel
const SETTLE_FRAMES: usize = 3;

/// Puts one section's fields of the first brush back to the second's values
type SectionReset = fn(&mut BrushSettings, &BrushSettings);

/// Each band's title, a label shown only while it is open, whether it starts open, and its reset
const SECTIONS: [(&str, &str, bool, SectionReset); 5] = [
    ("Size", "Minimum Size (%)", true, |brush, defaults| {
        (brush.size, brush.size_pressure, brush.min_size, brush.spacing) = (defaults.size, defaults.size_pressure, defaults.min_size, defaults.spacing)
    }),
    ("Opacity", "Stroke opacity", true, |brush, defaults| (brush.flow, brush.opacity) = (defaults.flow, defaults.opacity)),
    ("Orientation", "Follow Path", true, |brush, defaults| (brush.angle, brush.follow_path) = (defaults.angle, defaults.follow_path)),
    ("Jitter", "Size Jitter", true, |brush, defaults| {
        (brush.jitter_size, brush.jitter_angle, brush.jitter_flow, brush.jitter_position) =
            (defaults.jitter_size, defaults.jitter_angle, defaults.jitter_flow, defaults.jitter_position)
    }),
    ("Projection", "Backface culling", true, |brush, defaults| {
        (brush.alignment, brush.backface_culling, brush.angle_fade, brush.screen_space, brush.depth) =
            (defaults.alignment, defaults.backface_culling, defaults.angle_fade, defaults.screen_space, defaults.depth)
    }),
];

/// A valid brush with every section field changed and a custom alpha that resets must preserve
fn changed_brush() -> BrushSettings {
    BrushSettings {
        size: 0.1,
        min_size: 0.5,
        size_pressure: false,
        screen_space: true,
        flow: 0.5,
        opacity: 0.6,
        spacing: 0.5,
        hardness: 0.9,
        angle: 45.0,
        follow_path: true,
        jitter_size: 0.5,
        jitter_angle: 0.4,
        jitter_flow: 0.3,
        jitter_position: 1.0,
        alignment: Alignment::Camera,
        backface_culling: false,
        angle_fade: (30.0, 60.0),
        depth: 2.0,
        lazy: 50.0,
        symmetry: Symmetry { x: true, y: true, z: true, radial: 4, axis: 2, ..Symmetry::default() },
        alpha: BrushAlpha::Star,
        ..BrushSettings::default()
    }
}

/// The app showing the brush in Properties, set to `brush`
fn app_with_brush(brush: BrushSettings) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().session.tool.brush = brush;
    harness.run_steps(STARTUP_FRAMES);

    harness
}

/// The band titled `title` in Properties: the rightmost, as the top bar has a Size too
fn band<'tree>(harness: &'tree Harness<'_, TextureCraftApp>, title: &str) -> egui_kittest::Node<'tree> {
    harness
        .query_all_by_role(egui::Role::Button)
        .filter(|node| node.accesskit_node().label().as_deref() == Some(title))
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap_or_else(|| panic!("no {title} band"))
}

/// The reset on the band titled `title`
fn reset_icon<'tree>(harness: &'tree Harness<'_, TextureCraftApp>, title: &str) -> egui_kittest::Node<'tree> {
    let band = band(harness, title).rect();
    harness
        .query_all_by_role(egui::Role::Button)
        .find(|node| node.accesskit_node().label().as_deref() == Some("Restore defaults") && node.rect().y_range().intersects(band.y_range()))
        .unwrap_or_else(|| panic!("no reset on the {title} band"))
}

/// Scrolls the band titled `title` into view and clicks its reset
fn click_reset(harness: &mut Harness<'_, TextureCraftApp>, title: &str) {
    band(harness, title).scroll_to_me();
    harness.run_steps(SETTLE_FRAMES);

    reset_icon(harness, title).click();
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn the_lazy_mouse_is_set_only_in_the_top_bar() {
    let harness = app_with_brush(BrushSettings::default());

    assert_eq!(harness.query_all_by_label("Lazy mouse").count(), 1, "the top bar's button, no band in Properties");
}

#[test]
fn each_reset_puts_back_only_its_own_section() {
    let defaults = BrushSettings::default();

    for (title, _, _, reset_section) in SECTIONS {
        let mut harness = app_with_brush(changed_brush());
        assert!(!reset_icon(&harness, title).accesskit_node().is_disabled(), "the {title} reset is enabled once its section changed");
        let history = harness.state().session.history_labels();

        click_reset(&mut harness, title);

        let mut expected = changed_brush();
        reset_section(&mut expected, &defaults);
        assert_eq!(harness.state().session.tool.brush, expected, "resetting {title}");
        assert_eq!(harness.state().session.history_labels(), history, "resetting {title} adds no undo step");
    }
}

/// Scrolls the band titled `title` into view and clicks it, folding or unfolding it
fn click_header(harness: &mut Harness<'_, TextureCraftApp>, title: &str) {
    band(harness, title).scroll_to_me();
    harness.run_steps(SETTLE_FRAMES);

    band(harness, title).click();
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn stamp_overlap_changes_the_brush_coverage_rule() {
    let mut harness = app_with_brush(BrushSettings::default());
    click_header(&mut harness, "Stamp Overlap");
    let modes = [
        ("Build coverage", "Keep strongest", StampBlending::Lighten),
        ("Keep strongest", "Sum coverage", StampBlending::Add),
        ("Sum coverage", "Build coverage", StampBlending::Normal),
    ];

    for (current, next, expected) in modes {
        harness.get_by_role_and_label(egui::Role::ComboBox, current).scroll_to_me();
        harness.run_steps(SETTLE_FRAMES);
        harness.get_by_role_and_label(egui::Role::ComboBox, current).click();
        harness.run_steps(SETTLE_FRAMES);
        harness.get_by_role_and_label(egui::Role::ListBoxOption, next).click();
        harness.run_steps(SETTLE_FRAMES);

        assert_eq!(harness.state().session.tool.brush.stamp_blending, expected);
        assert!(harness.query_by_role_and_label(egui::Role::ComboBox, next).is_some());
    }
}

#[test]
fn clicking_the_reset_icon_does_not_fold_or_unfold_the_section() {
    for flip_first in [false, true] {
        let mut harness = app_with_brush(changed_brush());
        if flip_first {
            for (title, _, _, _) in SECTIONS {
                click_header(&mut harness, title);
            }
        }

        for (title, body_label, starts_open, _) in SECTIONS {
            let open = starts_open != flip_first;

            click_reset(&mut harness, title);

            assert_eq!(harness.query_by_label(body_label).is_some(), open, "{title} stays {}", if open { "open" } else { "closed" });
        }
    }
}

#[test]
fn at_the_defaults_the_reset_icons_are_inert() {
    let mut harness = app_with_brush(BrushSettings::default());

    for (title, body_label, starts_open, _) in SECTIONS {
        assert!(reset_icon(&harness, title).accesskit_node().is_disabled(), "the {title} reset is disabled at the defaults");

        click_reset(&mut harness, title);

        assert_eq!(harness.query_by_label(body_label).is_some(), !starts_open, "an inert reset folds the {title} band like the rest of it");
        assert_eq!(harness.state().session.tool.brush, BrushSettings::default(), "the {title} reset is inert");
    }
}

#[test]
fn enter_and_space_on_the_focused_reset_icon_reset_only_its_section() {
    for key in [egui::Key::Enter, egui::Key::Space] {
        let mut harness = app_with_brush(changed_brush());
        reset_icon(&harness, "Size").focus();
        harness.run_steps(SETTLE_FRAMES);

        assert!(reset_icon(&harness, "Size").is_focused());

        harness.key_press(key);
        harness.run_steps(SETTLE_FRAMES);

        let defaults = BrushSettings::default();
        let mut expected = changed_brush();
        (expected.size, expected.size_pressure, expected.min_size, expected.spacing) =
            (defaults.size, defaults.size_pressure, defaults.min_size, defaults.spacing);
        assert_eq!(harness.state().session.tool.brush, expected, "resetting Size with {key:?}");
    }
}

#[test]
fn narrow_headers_keep_title_clicks_separate_from_reset() {
    use texturecraft_ui_egui::widgets::section_with_reset;

    for right_to_left in [false, true] {
        for width in [120.0, 180.0, 300.0] {
            let title = "Lazy mouse";
            let mut harness = Harness::builder().with_size(egui::vec2(width, 180.0)).with_context_setup(texturecraft_ui_egui::theme::install).build_ui_state(
                |ui, resets| {
                    let alignment = if right_to_left { egui::Align::RIGHT } else { egui::Align::LEFT };
                    ui.with_layout(egui::Layout::top_down(alignment), |ui| {
                        ui.style_mut().right_to_left = right_to_left;
                        if section_with_reset(ui, "narrow_section", title, false, false, |ui| {
                            ui.label("Section contents");
                        }) {
                            *resets += 1;
                        }
                    });
                },
                0_u32,
            );
            harness.run_steps(STARTUP_FRAMES);

            let title_rect = harness.get_by_label(title).rect();
            let reset_label = format!("{title}: Reset to defaults");
            let reset_rect = harness.get_by_role_and_label(egui::Role::Button, &reset_label).rect();
            assert!(!title_rect.intersects(reset_rect), "title and reset overlap at width {width}, right_to_left={right_to_left}");
            assert!(reset_rect.left() >= 0.0 && reset_rect.right() <= width, "reset must stay inside the panel");

            harness.get_by_label(title).click();
            harness.run_steps(SETTLE_FRAMES);

            assert_eq!(*harness.state(), 0, "clicking the title must not reset settings");
            assert!(harness.query_by_label("Section contents").is_some(), "clicking the title unfolds the section");

            harness.get_by_role_and_label(egui::Role::Button, &reset_label).click();
            harness.run_steps(SETTLE_FRAMES);

            assert_eq!(*harness.state(), 1, "the reset remains clickable in a narrow panel");
            assert!(harness.query_by_label("Section contents").is_some(), "resetting leaves the section open");
        }
    }
}

#[test]
fn tab_visits_changed_resets_and_skips_default_resets() {
    use texturecraft_ui_egui::widgets::section_with_reset;

    for at_default in [false, true] {
        let mut harness = Harness::builder().with_size(egui::vec2(300.0, 180.0)).with_context_setup(texturecraft_ui_egui::theme::install).build_ui(|ui| {
            let _ = ui.button("Before section");
            section_with_reset(ui, "tab_section", "Size", false, at_default, |_| {});
            let _ = ui.button("After section");
        });
        harness.run_steps(STARTUP_FRAMES);
        harness.get_by_role_and_label(egui::Role::Button, "Before section").focus();
        harness.run_steps(SETTLE_FRAMES);
        assert!(harness.get_by_role_and_label(egui::Role::Button, "Before section").is_focused());
        let mut reset_was_focused = false;

        // Screen-reader mode also puts the header's labels in the focus order
        for _ in 0..8 {
            harness.key_press(egui::Key::Tab);
            harness.run_steps(SETTLE_FRAMES);
            reset_was_focused |= harness.get_by_role_and_label(egui::Role::Button, "Size: Reset to defaults").is_focused();
            if harness.get_by_role_and_label(egui::Role::Button, "After section").is_focused() {
                break;
            }
        }

        assert!(harness.get_by_role_and_label(egui::Role::Button, "After section").is_focused(), "Tab reaches the next control");
        assert_eq!(reset_was_focused, !at_default, "only an enabled reset belongs in the Tab order");
    }
}

#[test]
fn overflowing_contents_do_not_push_resets_outside_the_panel() {
    use texturecraft_ui_egui::widgets::section_with_reset;

    for right_to_left in [false, true] {
        let width = 120.0;
        let mut harness = Harness::builder().with_size(egui::vec2(width, 180.0)).with_context_setup(texturecraft_ui_egui::theme::install).build_ui_state(
            |ui, resets| {
                let alignment = if right_to_left { egui::Align::RIGHT } else { egui::Align::LEFT };
                ui.with_layout(egui::Layout::top_down(alignment), |ui| {
                    ui.style_mut().right_to_left = right_to_left;

                    // A slider in an earlier section can expand the scroll area's content width
                    ui.allocate_exact_size(egui::vec2(400.0, 1.0), egui::Sense::hover());
                    if section_with_reset(ui, "overflow_section", "Size", false, false, |_| {}) {
                        *resets += 1;
                    }
                });
            },
            0_u32,
        );
        harness.run_steps(STARTUP_FRAMES);
        let reset_rect = harness.get_by_role_and_label(egui::Role::Button, "Size: Reset to defaults").rect();
        assert!(reset_rect.left() >= 0.0 && reset_rect.right() <= width, "reset must stay visible when content overflows, right_to_left={right_to_left}");

        harness.get_by_role_and_label(egui::Role::Button, "Size: Reset to defaults").click();
        harness.run_steps(SETTLE_FRAMES);

        assert_eq!(*harness.state(), 1, "overflowing contents must not block the reset");
    }
}
