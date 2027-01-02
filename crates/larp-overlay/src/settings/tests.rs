use super::layout::*;
use super::*;
use crate::{text::measure, Rect, Theme};

fn setting(label: &str, control: Control) -> Row {
    Row::Setting(Setting { label: label.into(), control, changed: false, tag: None })
}

fn page() -> SettingsView {
    let mut rows = vec![
        Row::Heading { title: "Image quality".into(), note: None, major: false },
        setting("Upscaling", Control::Stepper { value: "DLSS".into(), index: 1, count: 4 }),
        setting("HDR", Control::Switch(true)),
        setting("Peak brightness", Control::Slider { value: "1000 nits".into(), fraction: 0.5 }),
        setting("Special ability", Control::Key { text: "CapsLock, Mouse4".into(), listening: false }),
        setting("Reset mouse and keyboard", Control::Button("Reset".into())),
        setting("Resolution", Control::Fixed("1920×1080".into())),
    ];
    rows.extend(vec![setting("Shadows", Control::Switch(false)); 10]);
    rows.push(Row::Heading {
        title: "Engine overrides".into(),
        note: Some("Some settings can break the picture. ".repeat(3)),
        major: true,
    });
    rows.extend(vec![setting("Sun shadows", Control::Switch(true)); 12]);
    SettingsView {
        size: SIZE,
        pad: Some(PadLook::Xbox),
        version: "0.7.8".into(),
        tabs: ["Graphics", "Display", "Controls", "Key bindings", "Controller", "Advanced"].map(String::from).into(),
        tab: 0,
        limiter: None,
        fps: None,
        vram: Some(Vram::default()),
        rows,
        selected: 1,
        scroll: 0.0,
        info: Info {
            title: "Neural Rendering resolution".into(),
            notice: None,
            about: "A long description of how the picture changes. ".repeat(12),
            facts: vec![("Applies".into(), "Next start".into()), ("Default".into(), "On".into())],
        },
        status: None,
        hints: [("Restore default", 2, Target::Reset), ("Back", 1, Target::Close)]
            .map(|(action, button, does)| Hint { action: action.into(), key: "Esc".into(), button: Some(button), does: Some(does), on: true })
            .into(),
        hover: None,
    }
}

fn control(view: &SettingsView, index: usize) -> Rect {
    let list = List::new(view);
    let (_, row, _) = list.visible_rows().find(|(i, _, _)| *i == index).unwrap();
    let Row::Setting(setting) = &view.rows[index] else { panic!("expected setting") };
    control_rect(&setting.control, row.right(), row.center().y)
}

/// Every tab, so also the open one, is whole at every size of the menu.
#[test]
fn every_tab_is_whole_beside_the_others() {
    let mut view = page();
    for (pad, width) in [(None, 1113.0), (Some(PadLook::PlayStation), 1113.0), (Some(PadLook::Xbox), 1280.0)] {
        (view.pad, view.size) = (pad, Size::new(width, width * 9.0 / 16.0));
        let room = Places::of(view.size).tabs;
        let mut right = room.x;
        for (i, rect) in tabs(&view) {
            let name = caps(&view.tabs[i]);
            assert!(rect.x >= right && rect.right() < room.right() && rect.width >= measure(&name, TAB) + 8.0, "{name}: {rect:?}");
            assert_eq!(view.target(rect.center()), Some(Target::Tab(i)));
            right = rect.right();
        }
    }
}

/// A row of controller buttons is as wide as its pictures, says so when it has
/// none or listens, and is pressed like a key.
#[test]
fn a_pad_row_shows_its_buttons_and_is_pressed_like_a_key() {
    let row = |buttons: Vec<u8>, listening: bool| Control::Pad { buttons, look: PadLook::PlayStation, listening };
    let one = control_rect(&row(vec![0], false), 600.0, 100.0);
    let three = control_rect(&row(vec![0, 1, 2], false), 600.0, 100.0);
    assert!(three.width >= one.width);
    assert_eq!(pad_text(&[], false), "None");
    assert_eq!(pad_text(&[3], true), "Press a button");
    assert_eq!(pad_text(&[3], false), "");
    let mut view = page();
    view.rows[1] = setting("Jump", row(vec![2], false));
    let rect = control(&view, 1);
    assert!(matches!(target(&view, rect.center()), Some(Target::Press(1))));
}

#[test]
fn pointer_hits_controls_before_their_rows() {
    let view = page();
    let [previous, next] = arrows(control(&view, 1));
    let text = About::new(&view);
    assert!(text.about.len() > 8 && text.fact_count == view.info.facts.len());
    let hint = |does| hints(&view).into_iter().find(|(hint, _)| hint.does == Some(does)).unwrap().1;
    let list = Places::of(view.size).list;
    for (bounds, expected) in [
        (hint(Target::Close), Target::Close),
        (hint(Target::Reset), Target::Reset),
        (previous, Target::Previous(1)),
        (next, Target::Next(1)),
        (control(&view, 2), Target::Switch(2)),
        (control(&view, 3), Target::Slider(3, 0.5)),
        (control(&view, 4), Target::Press(4)),
        (control(&view, 5), Target::Press(5)),
        (control(&view, 6), Target::Row(6)),
        (List::new(&view).thumb().unwrap(), Target::Scrollbar(0.0)),
    ] {
        assert!(bounds.height >= 20.0);
        assert_eq!(view.target(bounds.center()), Some(expected));
    }
    assert_eq!(view.target(Point::new(-1.0, list.y)), None);
    assert_eq!(view.target(Point::new(list.x + INSET, list.y + 16.0)), None);
    // What is not on offer is not pressed.
    let mut without = page();
    without.hints[0].on = false;
    assert_eq!(without.target(hint(Target::Reset).center()), None);
}

#[test]
fn long_values_leave_room_for_the_label_tag_and_dot() {
    let mut setting = Setting {
        label: "Texture distance, medium mat.".into(),
        control: Control::Fixed("1920×1080".into()),
        changed: true,
        tag: Some("Environment".into()),
    };
    let Places { list, .. } = Places::of(SIZE);
    let bounds = control_rect(&setting.control, list.right(), 0.0);
    assert_eq!(label(&setting, list.x + INSET, bounds).text, setting.label);
    setting.label = setting.label.repeat(4);
    let shortened = label(&setting, list.x + INSET, bounds);
    assert!(shortened.text.ends_with('…'));
    assert!(shortened.tag.unwrap().right() < shortened.dot.unwrap().x);
    assert!(shortened.dot.unwrap().x + DOT_RADIUS < bounds.x);
    let mut view = page();
    let track = control(&view, 3);
    if let Row::Setting(s) = &mut view.rows[3] {
        s.control = Control::Slider { value: "400 nits".into(), fraction: 0.0 };
    }
    assert_eq!(control(&view, 3), track);
}

#[test]
fn a_notice_stays_whole_and_never_pushes_the_facts_out() {
    let mut view = page();
    let notice = "DLSS was not loaded when the game started. On RTX 20 and 30, turn on Unlock frame generation or DLSS \
                  INT8 in the launcher, then restart the game. To use frame generation now, pick FSR.";
    view.info.title = "Frame generation type".into();
    view.info.notice = Some(notice.into());
    view.info.facts = ["Applies", "Generating now", "Ready now", "Default"].map(|f| (f.into(), "FSR".into())).into();
    for (about, shown) in [("Short.".to_owned(), true), ("A long description. ".repeat(60), false)] {
        view.info.about = about;
        let text = About::new(&view);
        assert_eq!(text.notice.join(" "), notice);
        assert_eq!(!text.about.is_empty(), shown);
        assert_eq!(text.fact_count, 4);
        let notice_end = text.notice_y + text.notice.len() as f32 * LINE_HEIGHT;
        assert!(text.about_y >= notice_end && text.facts_y > text.about_y);
        assert!(text.facts_y + 4.0 * LINE_HEIGHT <= Places::of(view.size).info.bottom());
    }
    // A warning tag uses the warning colour, and only then.
    view.info = Info::default();
    let inked = |view: &SettingsView| {
        let p = view.draw(&Theme::EMBER, 1.0);
        p.pixels.contains(&look::WARN.0)
    };
    for warn in [false, true] {
        if let Row::Setting(s) = &mut view.rows[2] {
            s.tag = Some(Tag { text: "Restart required".into(), warn });
        }
        assert_eq!(inked(&view), warn);
    }
}

#[test]
fn partial_rows_only_receive_hits_inside_the_clip() {
    let mut view = page();
    let list = Places::of(view.size).list;
    let switch = control(&view, 2).center();
    view.scroll = switch.y - list.y;
    assert_eq!(view.target(Point::new(switch.x, list.y - 1.0)), None);
    assert_eq!(view.target(Point::new(switch.x, list.y + 1.0)), Some(Target::Switch(2)));
    let bottom = control(&view, 12).center();
    view.scroll += bottom.y - list.bottom();
    assert_eq!(view.target(Point::new(bottom.x, list.bottom() - 1.0)), Some(Target::Switch(12)));
    assert_eq!(view.target(Point::new(bottom.x, list.bottom())), None);
}

#[test]
fn drag_continues_outside_the_control_and_clamps_at_either_end() {
    let mut view = page();
    let x = control(&view, 3).center().x;
    let before = Point::new(-100.0, -100.0);
    let after = Point::new(SIZE.width + 100.0, SIZE.height + 100.0);
    view.scroll = view.scroll_most();
    assert_eq!(view.slider_fraction(3, before), 0.0);
    assert_eq!(view.slider_fraction(3, Point::new(x, after.y)), 0.5);
    assert_eq!(view.slider_fraction(3, after), 1.0);
    assert_eq!(view.scroll_at(before), 0.0);
    assert_eq!(view.scroll_at(after), view.scroll);
    view.scroll *= 0.4;
    let thumb = List::new(&view).thumb().unwrap();
    assert!((view.scroll_at(thumb.center()) - view.scroll).abs() < 0.001);
    assert!(matches!(view.target(Point::new(Places::of(view.size).track.x + 0.5, thumb.y)), Some(Target::Scrollbar(_))));
}

#[test]
fn navigation_keeps_each_row_and_its_heading_visible() {
    let mut view = page();
    let room = Places::of(view.size).list;
    let most = view.scroll_most();
    for start in [0.0, most * 0.5, most] {
        for i in 0..view.rows.len() {
            view.scroll = start;
            view.scroll = view.scroll_to(i);
            let list = List::new(&view);
            let (_, rect, _) = list.visible_rows().find(|(n, _, _)| *n == i).unwrap();
            assert!(rect.y >= room.y && rect.bottom() <= room.bottom());
            if i > 0 && matches!(view.rows[i - 1], Row::Heading { .. }) {
                let (_, heading, _) = list.visible_rows().find(|(n, _, _)| *n == i - 1).unwrap();
                assert!(heading.y >= room.y);
            }
            assert_eq!(view.scroll_to(i), view.scroll);
        }
    }
    assert_eq!(view.scroll_to(1), 0.0);
    view.scroll = 0.0;
    assert_eq!(view.scroll_to(view.rows.len() - 1), most);
}

#[test]
fn empty_page_has_no_scroll_or_row_targets() {
    let mut view = page();
    view.rows.clear();
    view.tabs.clear();
    view.info = Info::default();
    view.vram = None;
    view.scroll = 100.0;
    let Places { list, track, logo, .. } = Places::of(view.size);
    assert_eq!(view.scroll_most(), 0.0);
    assert_eq!(view.scroll_at(track.center()), 0.0);
    assert_eq!(view.scroll_to(0), 0.0);
    assert_eq!(view.slider_fraction(0, list.center()), 0.0);
    assert_eq!(view.target(list.center()), None);
    assert_eq!(view.target(track.center()), None);
    assert_eq!(view.target(logo.center()), None);
    let picture = view.draw(&Theme::EMBER, 1.0);
    assert_eq!(picture.width, SIZE.width as u32);
}

#[test]
fn hud_and_notices_share_background_opacity() {
    use crate::{Notice, PerfView};
    let progress = Notice::Progress {
        headline: "Preparing shaders".into(), detail: None, done: Some((1, 2)), warning: None,
    };
    let perf = PerfView { fps: Some(60.0), frames_ms: vec![16.7; 120], ..Default::default() };
    for preset in ["paper", "ember"] {
        let theme = Theme::parse(preset);
        for (opacity, alpha) in [(40, 102), (80, 204), (100, 255)] {
            for p in [
                perf.draw_with_opacity(&theme, 1.0, opacity),
                progress.draw_with_opacity(&theme, 1.0, 520.0, opacity),
            ] {
                assert_eq!(p.alpha[0], 0);
                assert!(p.alpha.iter().filter(|&&a| a == alpha).count() > p.alpha.len() / 4);
                for ink in [theme.fg, theme.accent] {
                    assert!(p.pixels.iter().zip(&p.alpha).any(|(&rgb, &a)| a == 255 && rgb == ink.0),
                        "{preset}, {opacity}, width {}, ink {ink:?}", p.width);
                }
            }
        }
    }
}
