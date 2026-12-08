//! Draws the whole window with the real renderer, offscreen, and checks the
//! pixels. Set `TV_SNAPSHOT_DIR` to also save each frame as a PNG to look at.

use super::columns::Column;
use super::log_view::RowSource;
use super::settings::{Rule, Settings, Store};
use super::workspace::command;
use super::workspace::{ThemeChoice, Workspace};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tv_platform::{Commands, Waker};
use tv_render::Renderer;
use tv_ui::recording::RecordingCanvas;
use tv_ui::theme::COLOR_TOKENS;
use tv_ui::{Canvas, Color, Event, Key, Modifiers, Point, Rect, Theme};

const NONE: Modifiers = Modifiers {
    ctrl: false,
    shift: false,
    alt: false,
};
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    shift: false,
    alt: false,
};
const ALT: Modifiers = Modifiers {
    ctrl: false,
    shift: false,
    alt: true,
};

fn sample_log(dir: &tempfile::TempDir) -> PathBuf {
    let messages = [
        (1, "Connected to management point mp01.contoso.com"),
        (1, "Sending state message body to the management point"),
        (3, "Failed to download policy from mp01 - error 0x80004005"),
        (2, "Retrying policy download in 15 minutes"),
        (1, "Software update scan completed, 3 updates applicable"),
        (3, "Content download failed for KB5034441: hash mismatch"),
        (1, "Client certificate validation succeeded"),
    ];
    let mut text = String::new();
    for row in 0..2000 {
        let (kind, message) = messages[row % messages.len()];
        text.push_str(&format!(
            "<![LOG[{message}]LOG]!><time=\"10:{:02}:{:02}.{:03}+000\" date=\"04-06-2026\" component=\"PolicyAgent\" context=\"\" type=\"{kind}\" thread=\"4128\" file=\"a.cpp\">\r\n",
            row / 60 % 60,
            row % 60,
            row % 1000
        ));
    }
    let path = dir.path().join("PolicyAgent.log");
    std::fs::write(&path, text).unwrap();
    path
}

struct Frame {
    pixels: Vec<u8>,
    width: u32,
    scale: f32,
}

impl Frame {
    fn at(&self, x: f32, y: f32) -> Color {
        let at = (((y * self.scale) as u32 * self.width + (x * self.scale) as u32) * 4) as usize;
        Color {
            r: self.pixels[at],
            g: self.pixels[at + 1],
            b: self.pixels[at + 2],
        }
    }

    /// The colour just inside a row's right edge, clear of its text.
    fn row_color(&self, workspace: &Workspace, row: usize) -> Color {
        let rect = workspace.active_tab().unwrap().view.row_rect(row);
        self.at(rect.right - 30.0, rect.top + rect.height() / 2.0)
    }

    fn has_ink(&self, rect: Rect, background: Color) -> bool {
        let mut y = rect.top;
        while y < rect.bottom {
            let mut x = rect.left;
            while x < rect.right {
                if self.at(x, y) != background {
                    return true;
                }
                x += 0.5;
            }
            y += 0.5;
        }
        false
    }
}

fn save(name: &str, frame: &Frame, height: u32) {
    let Some(dir) = std::env::var_os("TV_SNAPSHOT_DIR") else {
        return;
    };
    let path = PathBuf::from(dir).join(format!("{name}.png"));
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut encoder = png::Encoder::new(file, frame.width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&frame.pixels).unwrap();
    writer.finish().unwrap();
}

fn send(workspace: &mut Workspace, event: Event) {
    workspace.event(event, &mut RecordingCanvas::new(), &mut Commands::default());
}

/// Draws frames the way the window would until the visible rows and the
/// details pane have loaded and `done` holds, then keeps the last frame.
fn render(
    workspace: &mut Workspace,
    name: &str,
    dpi: f32,
    done: impl Fn(&Workspace) -> bool,
) -> Frame {
    let scale = dpi / 96.0;
    let (width, height) = ((1200.0 * scale) as u32, (640.0 * scale) as u32);
    let mut renderer = Renderer::offscreen(width, height, dpi).unwrap();
    let size = renderer.logical_size();
    let started = Instant::now();
    loop {
        let mut commands = Commands::default();
        workspace.woken(&mut commands);
        // Checked before drawing, so the frame kept was drawn with everything loaded.
        let loaded = workspace.active_tab().is_none_or(|tab| {
            // An empty view right after opening hasn't been laid out yet, so it doesn't count.
            let rows_ready = tab.rows().is_some_and(|rows| {
                let mut visible = tab.view.visible_rows().peekable();
                rows.row_count() == 0
                    || (visible.peek().is_some() && visible.all(|row| rows.cells(row).is_some()))
            });
            let details_ready = tab.cursor_file_row().is_none() || tab.details.shown().is_some();
            rows_ready && details_ready
        });
        let finished = loaded && done(workspace);
        renderer.set_fonts(workspace.fonts());
        renderer.begin();
        workspace.draw(&mut renderer, size, scale, &mut commands);
        renderer.end().unwrap();
        if finished {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{name}: never finished loading"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let frame = Frame {
        pixels: renderer.rgba_pixels().unwrap(),
        width,
        scale,
    };
    save(name, &frame, height);
    frame
}

fn opened(theme: ThemeChoice) -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_log(&dir);
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.theme_choice = theme;
    workspace.open_paths(vec![path]);
    // The checks look at the first rows, so stay at the top rather than following.
    workspace.tabs[0].following = false;
    (dir, workspace)
}

fn check_theme(choice: ThemeChoice, name: &str, dpi: f32) {
    let (_dir, mut workspace) = opened(choice);
    // Select once the file is open, so there's a selected row to check.
    render(&mut workspace, name, dpi, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.tabs[0].select_file_row(9);
    let frame = render(&mut workspace, name, dpi, |_| true);
    let theme = workspace.theme();

    assert_eq!(
        frame.row_color(&workspace, 2),
        theme.error_row,
        "{name}: error row"
    );
    assert_eq!(
        frame.row_color(&workspace, 3),
        theme.warning_row,
        "{name}: warning row"
    );
    assert_eq!(
        frame.row_color(&workspace, 9),
        theme.selected_row,
        "{name}: selected row"
    );

    let first = workspace.tabs[0].view.row_rect(0);
    let message = Rect::new(
        first.left + 340.0,
        first.top,
        first.left + 640.0,
        first.bottom,
    );
    assert!(
        frame.has_ink(message, theme.grid_background),
        "{name}: the first row's text didn't draw"
    );
    let menu_bar = Rect::new(0.0, 0.0, 200.0, 24.0);
    assert!(
        frame.has_ink(menu_bar, frame.at(199.0, 2.0)),
        "{name}: the menu titles didn't draw"
    );
    let filter = workspace.filter_rect();
    assert_eq!(
        frame.at(filter.right - 4.0, filter.top + filter.height() / 2.0),
        theme.input_background
    );
}

#[test]
fn every_theme_renders_correctly() {
    for theme in Theme::ALL {
        check_theme(
            ThemeChoice::Fixed(theme),
            &format!("{}-100", theme.name.to_lowercase()),
            96.0,
        );
    }
}

#[test]
fn fractional_display_scale_renders_correctly() {
    check_theme(ThemeChoice::Fixed(&Theme::CLASSIC), "classic-125", 120.0);
}

#[test]
fn high_density_display_renders_correctly() {
    check_theme(ThemeChoice::Fixed(&Theme::DARK), "dark-200", 192.0);
}

#[test]
fn find_matches_are_highlighted() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "find", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('F'), CTRL));
    for character in "hash mismatch".chars() {
        send(&mut workspace, Event::Char(character));
    }
    send(&mut workspace, Event::KeyDown(Key::Enter, NONE));
    let frame = render(&mut workspace, "find", 96.0, |workspace| {
        workspace.tabs[0].cursor_file_row().is_some()
    });
    let theme = workspace.theme();
    // The first match is selected; the next one is highlighted over its error colour.
    assert_eq!(workspace.tabs[0].cursor_file_row(), Some(5));
    assert_eq!(frame.row_color(&workspace, 12), theme.highlight_row);
    assert_eq!(frame.row_color(&workspace, 2), theme.error_row);
}

#[test]
fn the_pause_button_is_a_square_with_a_symbol() {
    use super::workspace::BarButton;
    for (theme, name) in [
        (&Theme::CLASSIC, "pause-classic"),
        (&Theme::DARK, "pause-dark"),
    ] {
        let (_dir, mut workspace) = opened(ThemeChoice::Fixed(theme));
        render(&mut workspace, name, 144.0, |workspace| {
            workspace.tabs[0].document().is_some()
        });
        for paused in [false, true] {
            workspace.tabs[0].set_paused(paused);
            let shot = format!("{name}-{}", if paused { "paused" } else { "live" });
            let frame = render(&mut workspace, &shot, 144.0, |_| true);
            let (_, rect) = workspace
                .bar_buttons()
                .find(|(button, _)| *button == BarButton::Pause)
                .unwrap();
            assert!(
                (rect.width() - rect.height()).abs() < 0.01,
                "{shot}: not square"
            );
            let inside = Rect::new(
                rect.left + 3.0,
                rect.top + 3.0,
                rect.right - 3.0,
                rect.bottom - 3.0,
            );
            assert!(
                frame.has_ink(inside, theme.chip_background),
                "{shot}: the symbol didn't draw"
            );
            if !paused {
                // Two bars with a gap between them, at the middle.
                let middle = rect.left + rect.width() / 2.0;
                let row = rect.top + rect.height() / 2.0;
                assert_eq!(
                    frame.at(middle, row),
                    theme.chip_background,
                    "{shot}: no gap"
                );
                assert_ne!(
                    frame.at(middle - 3.0, row),
                    theme.chip_background,
                    "{shot}: no left bar"
                );
                assert_ne!(
                    frame.at(middle + 3.0, row),
                    theme.chip_background,
                    "{shot}: no right bar"
                );
            }
        }
    }
}

#[test]
fn a_box_with_text_draws_its_clear_button() {
    use super::workspace::BarButton;
    for (theme, name) in [
        (&Theme::CLASSIC, "clear-classic"),
        (&Theme::DARK, "clear-dark"),
    ] {
        let (_dir, mut workspace) = opened(ThemeChoice::Fixed(theme));
        render(&mut workspace, name, 144.0, |workspace| {
            workspace.tabs[0].document().is_some()
        });
        send(&mut workspace, Event::KeyDown(Key::Char('F'), CTRL));
        for character in "a long search that runs past the end of the find box".chars() {
            send(&mut workspace, Event::Char(character));
        }
        let frame = render(&mut workspace, name, 144.0, |_| true);
        let (_, clear) = workspace
            .bar_buttons()
            .find(|(button, _)| *button == BarButton::ClearFind)
            .expect("the find box has text");
        assert!(
            frame.has_ink(clear, theme.input_background),
            "{name}: the × didn't draw"
        );
        // The text stops short of the ×, so its left edge is clear of ink.
        let gap = Rect::new(
            clear.left,
            clear.top + 2.0,
            clear.left + 3.0,
            clear.bottom - 2.0,
        );
        assert!(
            !frame.has_ink(gap, theme.input_background),
            "{name}: text ran under the ×"
        );
    }
}

#[test]
fn an_open_menu_draws_over_the_grid() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CONSOLE));
    render(&mut workspace, "menu", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('F'), ALT));
    let frame = render(&mut workspace, "menu", 96.0, |_| true);
    let theme = workspace.theme();
    let highlighted = workspace.menu().item_rect(0).unwrap();
    let plain = workspace.menu().item_rect(1).unwrap();
    assert_eq!(
        frame.at(highlighted.left + 3.0, highlighted.top + 3.0),
        theme.hover_background
    );
    assert_eq!(
        frame.at(plain.left + 3.0, plain.top + 3.0),
        theme.panel_background
    );
}

#[test]
fn a_menu_taller_than_the_window_wraps_and_lists_layouts() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "menu-view", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('V'), ALT));
    let frame = render(&mut workspace, "menu-view", 96.0, |_| true);
    let theme = workspace.theme();
    let menu = workspace.menu();
    let items = &menu.menus[menu.open_menu().unwrap()].items;
    let label = |index: usize| match &items[index] {
        tv_ui::menu::MenuItem::Command { label, .. } => label.clone(),
        tv_ui::menu::MenuItem::Separator => String::new(),
    };
    let cmtrace = (0..items.len())
        .find(|index| label(*index) == "Layout: CMTrace")
        .unwrap();
    assert_eq!(label(cmtrace + 1), "Layout: Everything");
    let first = menu.item_rect(0).unwrap();
    let last = menu.item_rect(items.len() - 1).unwrap();
    assert!(last.bottom <= 640.0, "the last item is in the window");
    assert!(last.left > first.left, "and in a second column");
    assert!(
        frame.has_ink(
            Rect::new(last.left + 20.0, last.top, last.right, last.bottom),
            theme.panel_background
        ),
        "the second column drew"
    );
}

#[test]
fn a_right_clicked_row_shows_its_menu() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::DARK));
    render(&mut workspace, "row-menu", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    let row = workspace.tabs[0].view.row_rect(4);
    let point = tv_ui::Point::new(row.left + 300.0, row.top + row.height() / 2.0);
    send(
        &mut workspace,
        Event::MouseDown(point, tv_ui::MouseButton::Right, NONE),
    );
    let frame = render(&mut workspace, "row-menu", 96.0, |_| true);
    let theme = workspace.theme();
    let menu = &workspace.row_menu.as_ref().unwrap().menu;
    let rect = menu.rect();
    assert_eq!(
        (rect.left, rect.top),
        (point.x, point.y),
        "it opens where the click was"
    );
    assert_eq!(
        frame.at(rect.right - 4.0, rect.bottom - 4.0),
        theme.panel_background
    );
    let first = menu.item_rect(0).unwrap();
    assert!(
        frame.has_ink(first, theme.panel_background),
        "Copy message drew"
    );
    assert_eq!(
        frame.row_color(&workspace, 4),
        theme.selected_row,
        "the row is selected"
    );
}

#[test]
fn a_windows_contrast_theme_draws_in_its_own_colors() {
    let colors = tv_ui::theme::ContrastColors {
        background: Color::rgb(0x000000),
        text: Color::rgb(0xFFFFFF),
        link: Color::rgb(0x8080FF),
        disabled: Color::rgb(0xA6A6A6),
        selected: Color::rgb(0xD6B4FD),
        selected_text: Color::rgb(0x2B2B2B),
    };
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    workspace.set_contrast(Some(colors));
    render(&mut workspace, "contrast", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.tabs[0].select_file_row(9);
    let frame = render(&mut workspace, "contrast", 96.0, |_| true);
    assert_eq!(
        frame.row_color(&workspace, 2),
        colors.background,
        "an error row isn't filled"
    );
    assert_eq!(
        frame.row_color(&workspace, 3),
        colors.background,
        "nor a warning"
    );
    assert_eq!(frame.row_color(&workspace, 9), colors.selected);
    let error = workspace.tabs[0].view.row_rect(2);
    let message = Rect::new(
        error.left + 340.0,
        error.top,
        error.left + 640.0,
        error.bottom,
    );
    assert!(
        frame.has_ink(message, colors.background),
        "the error's text drew"
    );
    let filter = workspace.filter_rect();
    assert_eq!(
        frame.at(filter.right - 4.0, filter.top + filter.height() / 2.0),
        colors.background
    );
}

#[test]
fn the_start_page_shows_with_no_log() {
    for (theme, name) in [
        (&Theme::CLASSIC, "start-page-classic"),
        (&Theme::DARK, "start-page-dark"),
    ] {
        let mut workspace = Workspace::new(Waker::detached(), 0, false);
        workspace.theme_choice = ThemeChoice::Fixed(theme);
        let frame = render(&mut workspace, name, 96.0, |workspace| {
            !workspace.sidebar.places().is_empty()
        });
        let theme = workspace.theme();
        let grid = workspace.grid_rect();
        assert_eq!(
            frame.at(grid.left + 2.0, grid.bottom - 2.0),
            theme.grid_background,
            "{name}: the page"
        );
        // The list is in a card in the sidebar's colors, with a border.
        let card = workspace.home.card();
        let middle = (card.top + card.bottom) / 2.0;
        assert_eq!(
            frame.at(card.left, middle),
            theme.border,
            "{name}: its border"
        );
        assert_eq!(
            frame.at(card.left + 3.0, middle),
            theme.sidebar_background,
            "{name}: the card"
        );
        let buttons = workspace.home.buttons();
        let main = buttons[0].rect;
        assert_eq!(
            frame.at(main.left + 3.0, main.top + 3.0),
            theme.chip_active_background,
            "{name}: the main button is filled"
        );
        assert!(frame.has_ink(main, theme.chip_active_background));
        assert!(frame.has_ink(buttons[1].rect, theme.sidebar_background));
        let first = workspace.home.list.item_rect(1).unwrap();
        assert!(frame.has_ink(first, theme.sidebar_background));
    }

    // A Windows contrast theme fills only with its selection pair.
    let colors = tv_ui::theme::ContrastColors {
        background: Color::rgb(0x000000),
        text: Color::rgb(0xFFFFFF),
        link: Color::rgb(0x8080FF),
        disabled: Color::rgb(0xA6A6A6),
        selected: Color::rgb(0xD6B4FD),
        selected_text: Color::rgb(0x2B2B2B),
    };
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.set_contrast(Some(colors));
    let frame = render(&mut workspace, "start-page-contrast", 96.0, |_| true);
    let main = workspace.home.buttons()[0].rect;
    assert_eq!(frame.at(main.left + 3.0, main.top + 3.0), colors.selected);
    assert!(frame.has_ink(main, colors.selected));
    let grid = workspace.grid_rect();
    assert_eq!(
        frame.at(grid.left + 2.0, grid.bottom - 2.0),
        colors.background
    );
}

#[test]
fn a_folder_shows_its_logs_marked_by_their_errors() {
    let dir = tempfile::tempdir().unwrap();
    sample_log(&dir);
    std::fs::write(
        dir.path().join("Clean.log"),
        "2026-04-06 10:00:00 host a[1]: all good\n",
    )
    .unwrap();
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.theme_choice = ThemeChoice::Fixed(&Theme::DARK);
    workspace.open_folder(dir.path().to_path_buf());
    let frame = render(&mut workspace, "folder-view", 96.0, |workspace| {
        workspace.home.subtitle().contains("with errors")
    });
    let theme = workspace.theme();
    let swatch = |label: &str| {
        let list = &workspace.home.list;
        let index = list
            .items
            .iter()
            .position(|item| {
                matches!(item, tv_ui::list_view::ListItem::Entry { label: shown, .. } if shown == label)
            })
            .unwrap();
        let rect = list.item_rect(index).unwrap();
        frame.at(rect.left + 24.0, (rect.top + rect.bottom) / 2.0)
    };
    assert_eq!(swatch("PolicyAgent.log"), theme.histogram_error);
    assert_eq!(swatch("Clean.log"), theme.histogram_info);
}

#[test]
fn error_lookup_explains_the_selected_rows_code() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "lookup", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.tabs[0].select_file_row(2);
    render(&mut workspace, "lookup", 96.0, |workspace| {
        workspace.tabs[0].details.shown().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('L'), CTRL));
    let frame = render(&mut workspace, "lookup", 96.0, |workspace| {
        workspace
            .lookup
            .as_ref()
            .is_some_and(|panel| !panel.result().is_empty())
    });
    let theme = workspace.theme();
    let panel = workspace.lookup.as_ref().unwrap();
    assert!(panel.result().starts_with("HRESULT 0x80004005"));
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let result = Rect::new(
        rect.left + 14.0,
        panel.field_rect().bottom + 10.0,
        rect.right - 14.0,
        panel.field_rect().bottom + 40.0,
    );
    assert!(
        frame.has_ink(result, theme.panel_background),
        "the result didn't draw"
    );
}

#[test]
fn highlight_rules_color_rows_and_mark_them_in_every_theme() {
    for theme in Theme::ALL {
        let (_dir, mut workspace) = opened(ThemeChoice::Fixed(theme));
        let settings = Settings {
            rules: vec![
                Rule {
                    pattern: "hash mismatch".to_string(),
                    color: "blue".to_string(),
                    ..Rule::default()
                },
                Rule {
                    pattern: "Retrying".to_string(),
                    color: "red".to_string(),
                    style: "marker".to_string(),
                    ..Rule::default()
                },
            ],
            ..Settings::default()
        };
        workspace.use_settings(settings, Store::disabled(), None);
        workspace.theme_choice = ThemeChoice::Fixed(theme);
        let name = format!("rules-{}", theme.name.to_lowercase());
        let frame = render(&mut workspace, &name, 96.0, |workspace| {
            workspace.tabs[0]
                .rows()
                .and_then(|rows| rows.cells(5))
                .is_some_and(|cells| cells.mark.is_some())
        });
        let colors = theme.rule_colors;
        // Row 6 is an error matching the blue rule, which colors the whole row.
        assert_eq!(
            frame.row_color(&workspace, 5),
            colors[4].row,
            "{name}: rule row"
        );
        // Row 4 is a warning matching the red marker rule, so it stays a warning.
        assert_eq!(frame.row_color(&workspace, 3), theme.warning_row, "{name}");
        let marker = workspace.tabs[0].view.marker_rect(3);
        assert_eq!(
            frame.at(marker.left + 2.0, marker.top + marker.height() / 2.0),
            colors[0].marker,
            "{name}: marker"
        );
    }
}

#[test]
fn the_highlight_rules_editor_draws_over_the_logs() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::DARK));
    let settings = Settings {
        rules: vec![Rule {
            pattern: "download failed level:error".to_string(),
            ..Rule::default()
        }],
        ..Settings::default()
    };
    workspace.use_settings(settings, Store::disabled(), None);
    workspace.theme_choice = ThemeChoice::Fixed(&Theme::DARK);
    render(&mut workspace, "rules-editor", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('H'), CTRL));
    let frame = render(&mut workspace, "rules-editor", 96.0, |_| true);
    let theme = workspace.theme();
    let panel = workspace.rules_panel.as_ref().unwrap();
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let field = panel.field_rect();
    assert_eq!(
        frame.at(field.right - 4.0, field.top + field.height() / 2.0),
        theme.input_background
    );
    let first_rule = panel.list.item_rect(0).unwrap();
    assert!(
        frame.has_ink(first_rule, theme.sidebar_background),
        "the rule list didn't draw"
    );
}

#[test]
fn sccm_logs_show_the_thread_and_the_columns_editor_draws() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CONSOLE));
    let frame = render(&mut workspace, "columns", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    let theme = workspace.theme();
    let view = &workspace.tabs[0].view;
    let thread = view.header_rect(Column::Thread).unwrap();
    assert!(
        frame.has_ink(thread, theme.header_background),
        "the Thread header didn't draw"
    );
    workspace.run_command(command::COLUMNS, &mut Commands::default());
    let frame = render(&mut workspace, "columns-editor", 96.0, |_| true);
    let panel = workspace.columns_panel.as_ref().unwrap();
    assert_eq!(panel.title(), "Columns for SCCM logs");
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let first = panel.list.item_rect(0).unwrap();
    assert!(
        frame.has_ink(first, theme.selected_row),
        "the column list didn't draw"
    );
}

#[test]
fn long_rows_scroll_sideways_beside_the_row_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("WUAHandler.log");
    // Every third row runs far past the window's edge.
    let text: String = (0..60)
        .map(|row| {
            let more = if row % 3 == 0 {
                " and more words".repeat(30)
            } else {
                String::new()
            };
            format!(
                "<![LOG[Row {row} starts here{more}]LOG]!><time=\"10:00:{row:02}.000+000\" date=\"04-06-2026\" component=\"WUAHandler\" context=\"\" type=\"1\" thread=\"4128\" file=\"a.cpp\">\r\n"
            )
        })
        .collect();
    std::fs::write(&path, text).unwrap();
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.theme_choice = ThemeChoice::Fixed(&Theme::CLASSIC);
    workspace.open_paths(vec![path]);
    workspace.tabs[0].following = false;
    render(&mut workspace, "sideways-start", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    // Each press moves eight characters, so this goes past the end.
    for _ in 0..200 {
        send(&mut workspace, Event::KeyDown(Key::Right, NONE));
    }
    let frame = render(&mut workspace, "sideways-end", 96.0, |_| true);
    let theme = workspace.theme();
    let view = &workspace.tabs[0].view;
    let body = view.body_rect();

    // The scroll bar under the rows has its thumb at the right end.
    let bar = body.bottom + 7.0;
    assert_eq!(frame.at(body.right - 10.0, bar), theme.scrollbar_thumb);
    assert_eq!(frame.at(body.left + 10.0, bar), theme.scrollbar_track);
    // The long rows end at the grid's edge, and short ones are scrolled past.
    let near_edge = |row: usize| {
        let rect = view.row_rect(row);
        Rect::new(body.right - 80.0, rect.top, body.right - 10.0, rect.bottom)
    };
    assert!(frame.has_ink(near_edge(0), theme.grid_background));
    assert!(!frame.has_ink(near_edge(1), theme.grid_background));
    // Row numbers still draw, and no text runs over the gap beside them.
    for row in 0..3 {
        let marker = view.marker_rect(row);
        let rect = view.row_rect(row);
        let number = Rect::new(body.left, rect.top, marker.left - 2.0, rect.bottom);
        assert!(
            frame.has_ink(number, theme.grid_background),
            "row {row}'s number"
        );
        assert!(
            !frame.has_ink(marker, theme.grid_background),
            "text ran beside row {row}'s number"
        );
    }
}

#[test]
fn the_details_pane_wraps_scrolls_and_selects_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setupact.log");
    let words: Vec<String> = (0..300).map(|word| format!("word{word}")).collect();
    let text = format!(
        "<![LOG[Setup {}]LOG]!><time=\"10:00:00.000+000\" date=\"04-06-2026\" component=\"MOUPG\" context=\"\" type=\"1\" thread=\"4128\" file=\"a.cpp\">\r\n",
        words.join(" ")
    );
    std::fs::write(&path, text).unwrap();
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.theme_choice = ThemeChoice::Fixed(&Theme::CLASSIC);
    workspace.open_paths(vec![path]);
    render(&mut workspace, "details-start", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.tabs[0].select_file_row(0);
    render(&mut workspace, "details-shown", 96.0, |workspace| {
        workspace.tabs[0].details.shown().is_some()
    });

    // Events measure text with the same fonts the frame was drawn with.
    let mut measure = Renderer::offscreen(100, 100, 96.0).unwrap();
    measure.set_fonts(workspace.fonts());
    let line = measure.line_height(tv_ui::FontRole::Grid);
    let pane = workspace.details_rect();
    // The message starts below the summary line, 30 down and 10 in.
    let first = Point::new(pane.left + 13.0, pane.top + 30.0 + line / 2.0);
    workspace.event(
        Event::DoubleClick(first, NONE),
        &mut measure,
        &mut Commands::default(),
    );
    assert_eq!(
        workspace.tabs[0].details.selected_text().as_deref(),
        Some("Setup")
    );
    let frame = render(&mut workspace, "details-selected", 96.0, |_| true);
    let theme = workspace.theme();

    // The word is highlighted, and the text after it isn't.
    let strip = |x: f32| {
        (0..line as u32)
            .map(|y| frame.at(x, pane.top + 30.0 + y as f32))
            .collect::<Vec<Color>>()
    };
    assert!(strip(pane.left + 12.0).contains(&theme.text_selection));
    let after = measure.text_width("Setup word0 ", tv_ui::FontRole::Grid);
    assert!(!strip(pane.left + 10.0 + after).contains(&theme.text_selection));
    // The message is too long for the pane, so a scroll bar shows beside it,
    // with its thumb at the top.
    let bar = pane.right - 7.0;
    assert_eq!(frame.at(bar, pane.top + 32.0), theme.scrollbar_thumb);
    assert_eq!(frame.at(bar, pane.bottom - 8.0), theme.scrollbar_track);
    // Lines wrap before the bar, so no text runs under it.
    assert!(!frame.has_ink(
        Rect::new(
            pane.right - 18.0,
            pane.top + 30.0,
            pane.right - 15.0,
            pane.bottom - 4.0
        ),
        theme.panel_background
    ));
}

#[test]
fn the_filter_box_history_drops_down_with_its_pins() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "history-start", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    let ctrl_shift = Modifiers {
        ctrl: true,
        shift: true,
        alt: false,
    };
    for text in ["level:error", "policy", "download failed"] {
        send(&mut workspace, Event::KeyDown(Key::Char('F'), ctrl_shift));
        for character in text.chars() {
            send(&mut workspace, Event::Char(character));
        }
        send(&mut workspace, Event::KeyDown(Key::Enter, NONE));
    }
    // Down opens the list, and the menu key pins the search selected in it.
    send(&mut workspace, Event::KeyDown(Key::Down, NONE));
    render(&mut workspace, "history-open", 96.0, |_| true);
    send(&mut workspace, Event::KeyDown(Key::Down, NONE));
    send(&mut workspace, Event::KeyDown(Key::Down, NONE));
    send(&mut workspace, Event::KeyDown(Key::Down, NONE));
    send(&mut workspace, Event::KeyDown(Key::Menu, NONE));
    send(&mut workspace, Event::KeyDown(Key::Enter, NONE));
    assert_eq!(workspace.settings().filter_history.pinned, ["level:error"]);
    send(&mut workspace, Event::KeyDown(Key::Up, NONE));
    send(&mut workspace, Event::KeyDown(Key::Up, NONE));
    let frame = render(&mut workspace, "history-pinned", 96.0, |_| true);
    let theme = workspace.theme();
    let list = workspace.history.as_ref().unwrap().list.rect();

    // It hangs from the filter box, as wide as it, over the grid.
    let filter = workspace.filter_rect();
    assert_eq!(
        (list.left, list.right, list.top),
        (filter.left, filter.right, filter.bottom)
    );
    assert_eq!(frame.at(list.left, list.top + 10.0), theme.border);
    assert_eq!(
        frame.at(list.right - 40.0, list.bottom - 4.0),
        theme.panel_background
    );
    // The pinned search's pin is drawn at its row's right end, in the accent color.
    let pinned_row = Rect::new(
        list.right - 28.0,
        list.top + 24.0,
        list.right - 2.0,
        list.top + 46.0,
    );
    let mut accent = false;
    let mut y = pinned_row.top;
    while y < pinned_row.bottom {
        accent |= (0..26).any(|x| frame.at(pinned_row.left + x as f32, y) == theme.accent);
        y += 1.0;
    }
    assert!(accent, "no pin drawn");
    // Both boxes show their ▾.
    for button in [
        super::workspace::BarButton::FilterHistory,
        super::workspace::BarButton::FindHistory,
    ] {
        let (_, rect) = workspace
            .bar_buttons()
            .find(|(each, _)| *each == button)
            .unwrap();
        assert!(
            frame.has_ink(rect, theme.input_background)
                || frame.has_ink(rect, theme.hover_background)
        );
    }
}

#[test]
fn rows_fit_their_font_at_every_size() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "fonts-default", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    // The defaults keep CMTrace's density.
    assert_eq!(workspace.tabs[0].view.row_rect(1).height(), 18.0);
    for _ in 0..7 {
        workspace.run_command(command::LARGER_TEXT, &mut Commands::default());
    }
    workspace.run_command(command::FONTS, &mut Commands::default());
    let frame = render(&mut workspace, "fonts-large", 96.0, |_| true);
    let theme = workspace.theme();
    let view = &workspace.tabs[0].view;
    let row = view.row_rect(2);
    assert!(row.height() >= 26.0, "a 20-pixel font needs a taller row");
    assert_eq!(frame.row_color(&workspace, 2), theme.error_row);
    let message = view.header_rect(Column::Message).unwrap();
    assert!(message.height() > 22.0, "the header grows too");
    let panel = workspace.fonts_panel.as_ref().unwrap();
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );

    // Row spacing's buttons say what they do to it.
    send(&mut workspace, Event::KeyDown(Key::Down, NONE));
    render(&mut workspace, "fonts-rows", 96.0, |_| true);
    let panel = workspace.fonts_panel.as_ref().unwrap();
    let labels: Vec<&str> = panel
        .button_chips()
        .iter()
        .map(|chip| chip.label.as_str())
        .collect();
    assert_eq!(labels, ["Less space", "More space", "Reset"]);
}

#[test]
fn the_shortcut_panel_draws_and_explains_a_refused_key() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::DARK));
    render(&mut workspace, "keys", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.run_command(command::KEYS, &mut Commands::default());
    for character in "split view".chars() {
        send(&mut workspace, Event::Char(character));
    }
    render(&mut workspace, "keys-list", 96.0, |_| true);
    send(&mut workspace, Event::KeyDown(Key::Enter, NONE));
    send(&mut workspace, Event::KeyDown(Key::Char('V'), CTRL));
    let frame = render(&mut workspace, "keys-capture", 96.0, |_| true);
    let theme = workspace.theme();
    let panel = workspace.shortcut_panel.as_ref().unwrap();
    assert!(panel.prompt().contains("Ctrl+V is kept for editing"));
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let problem = Rect::new(
        rect.left + 14.0,
        rect.top + 54.0,
        rect.right - 14.0,
        rect.top + 76.0,
    );
    assert!(
        frame.has_ink(problem, theme.panel_background),
        "the reason didn't draw"
    );
}

#[test]
fn the_log_formats_editor_tries_a_pattern_on_the_open_log() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::LIGHT));
    render(&mut workspace, "formats", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.run_command(command::FORMATS, &mut Commands::default());
    for character in r#"^<!\[LOG\[(?P<message>.*?)\]LOG\]!><time="(?P<time>[^"]+)""#.chars() {
        send(&mut workspace, Event::Char(character));
    }
    let frame = render(&mut workspace, "formats-editor", 96.0, |workspace| {
        workspace.formats_panel.as_ref().is_some_and(|panel| {
            panel
                .test()
                .first()
                .is_some_and(|line| line.starts_with("Matches"))
        })
    });
    let theme = workspace.theme();
    let panel = workspace.formats_panel.as_ref().unwrap();
    assert_eq!(
        panel.test()[0],
        "Matches 20 of the first 20 lines of PolicyAgent.log"
    );
    assert!(
        panel.test()[1].contains("message Connected to management point"),
        "{}",
        panel.test()[1]
    );
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let field = panel.field_rect();
    assert!(
        frame.has_ink(field, theme.input_background),
        "the pattern didn't draw"
    );
}

#[test]
fn the_theme_editor_recolors_the_window_as_a_color_is_typed() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "themes", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    workspace.run_command(command::EDIT_THEME, &mut Commands::default());
    let error_row = COLOR_TOKENS
        .iter()
        .position(|token| *token == "error_row")
        .unwrap();
    let panel = workspace.themes_panel.as_mut().unwrap();
    panel.select(error_row);
    panel.field.select_all();
    for character in "#336699".chars() {
        send(&mut workspace, Event::Char(character));
    }
    let frame = render(&mut workspace, "themes-editor", 96.0, |_| true);
    let theme = workspace.theme();
    assert_eq!(theme.name, "Classic copy");
    assert_eq!(theme.error_row, Color::rgb(0x33_66_99));
    assert_eq!(frame.row_color(&workspace, 2), Color::rgb(0x33_66_99));
    let panel = workspace.themes_panel.as_ref().unwrap();
    let rect = panel.rect();
    assert_eq!(
        frame.at(rect.right - 4.0, rect.top + 4.0),
        theme.panel_background
    );
    let field = panel.field_rect();
    assert!(
        frame.has_ink(field, theme.input_background),
        "the color didn't draw"
    );
}

#[test]
fn the_sidebar_draws_beside_the_logs() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    workspace.show_sidebar = true;
    let frame = render(&mut workspace, "sidebar", 96.0, |workspace| {
        workspace.tabs[0].document().is_some() && workspace.sidebar.list.items.len() > 3
    });
    let theme = workspace.theme();
    let grid = workspace.grid_rect();
    assert!(grid.left >= workspace.sidebar.width());
    assert_eq!(frame.at(4.0, 600.0), theme.sidebar_background);
    let first = workspace.sidebar.list.item_rect(1).unwrap();
    assert!(
        frame.has_ink(first, theme.sidebar_background),
        "the first entry's text drew"
    );
}

#[test]
fn chips_and_the_histogram_draw_above_the_grid() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::DARK));
    workspace.show_histogram = true;
    let frame = render(&mut workspace, "overview", 96.0, |workspace| {
        workspace.histogram_rect().height() > 0.0
    });
    let theme = workspace.theme();
    let (error_chip, rect) = workspace
        .chip_list()
        .find(|(chip, _)| chip.label == "Error")
        .unwrap();
    assert_eq!(error_chip.count, Some(571));
    assert!(frame.has_ink(rect.unwrap(), theme.chip_background));
    let bars = workspace.histogram_rect();
    let error_bar = Rect::new(bars.left, bars.top, bars.right - 4.0, bars.top + 28.0);
    let mut red = false;
    let mut y = error_bar.top;
    while y < error_bar.bottom && !red {
        let mut x = error_bar.left;
        while x < error_bar.right && !red {
            red = frame.at(x, y) == theme.histogram_error;
            x += 1.0;
        }
        y += 1.0;
    }
    assert!(red, "error segments drew");
}

#[test]
fn the_command_palette_draws_over_everything() {
    let (_dir, mut workspace) = opened(ThemeChoice::Fixed(&Theme::CLASSIC));
    render(&mut workspace, "palette", 96.0, |workspace| {
        workspace.tabs[0].document().is_some()
    });
    send(&mut workspace, Event::KeyDown(Key::Char('K'), CTRL));
    for character in "theme".chars() {
        send(&mut workspace, Event::Char(character));
    }
    let frame = render(&mut workspace, "palette", 96.0, |_| true);
    let theme = workspace.theme();
    let palette = &workspace.palette.as_ref().unwrap().palette;
    assert!(palette.match_count() >= 5, "every theme matches");
    let first = palette.match_rect(0).unwrap();
    assert!(frame.has_ink(first, frame.at(first.right - 2.0, first.top + 2.0)));
    let _ = theme;
}

#[test]
fn hide_rows_starting_with_names_itself_in_a_tag() {
    for theme in [&Theme::GRAPHITE, &Theme::PAPER] {
        let (_dir, mut workspace) = opened(ThemeChoice::Fixed(theme));
        render(&mut workspace, "hide-starting", 96.0, |workspace| {
            workspace.tabs[0].document().is_some()
        });
        workspace.tabs[0].select_file_row(4);
        render(&mut workspace, "hide-starting", 96.0, |workspace| {
            workspace.tabs[0].details.shown().is_some()
        });
        workspace.run_command(
            command::HIDE_STARTING,
            &mut tv_platform::Commands::default(),
        );
        let name = format!("hide-starting-{}", theme.name.to_lowercase());
        let frame = render(&mut workspace, &name, 96.0, |workspace| {
            workspace.palette.is_some()
        });
        let palette = &workspace.palette.as_ref().expect("it asks").palette;
        assert_eq!(palette.title(), Some("Hide rows starting with"));
        // The tag sits in the row above the field, in the active chip's colors.
        let field = palette.field_rect();
        assert_eq!(
            frame.at(
                field.left + 2.0,
                field.top - tv_ui::palette::TITLE_HEIGHT / 2.0
            ),
            theme.chip_active_background,
            "{}: the tag",
            theme.name
        );
    }
}

#[test]
fn split_view_draws_two_logs_and_marks_the_focused_one() {
    let dir = tempfile::tempdir().unwrap();
    let first = sample_log(&dir);
    let second = dir.path().join("Second.log");
    std::fs::copy(&first, &second).unwrap();
    let mut workspace = Workspace::new(Waker::detached(), 0, false);
    workspace.theme_choice = ThemeChoice::Fixed(&Theme::CONSOLE);
    workspace.open_paths(vec![first, second]);
    render(&mut workspace, "split", 96.0, |workspace| {
        workspace.tabs.iter().all(|tab| tab.document().is_some())
    });
    for tab in &mut workspace.tabs {
        tab.following = false;
        tab.view.scroll_to(0.0);
    }
    send(&mut workspace, Event::KeyDown(Key::Char('\\'), CTRL));
    let frame = render(&mut workspace, "split", 96.0, |workspace| {
        workspace.split.is_some()
    });
    let theme = workspace.theme();
    let focused = workspace.tabs[workspace.active].view.row_rect(2);
    assert_eq!(
        frame.at(focused.left + 200.0, focused.top + 8.0),
        theme.error_row,
        "the focused pane's error row"
    );
    let other = workspace.tabs[0].view.row_rect(2);
    assert_eq!(
        frame.at(other.left + 200.0, other.top + 8.0),
        theme.error_row,
        "the other pane's error row"
    );
    let below_tabs = tv_ui::menu::BAR_HEIGHT + tv_ui::tab_bar::BAR_HEIGHT;
    assert_eq!(
        frame.at(20.0, below_tabs + 1.0),
        theme.accent,
        "the focused pane is marked"
    );
}

#[test]
fn the_top_bar_draws_its_search_box_and_toggles() {
    use super::workspace::BarButton;
    for theme in [&Theme::CLASSIC, &Theme::GRAPHITE] {
        let (_dir, mut workspace) = opened(ThemeChoice::Fixed(theme));
        workspace.show_sidebar = true;
        let name = format!("top-bar-{}", theme.name.to_lowercase());
        let frame = render(&mut workspace, &name, 96.0, |_| true);
        let rect = |wanted: BarButton| {
            workspace
                .bar_buttons()
                .find(|(button, _)| *button == wanted)
                .map(|(_, rect)| rect)
                .unwrap_or_else(|| panic!("{wanted:?} should show"))
        };
        let search = rect(BarButton::Search);
        let middle = (search.top + search.bottom) / 2.0;
        assert_eq!(
            frame.at(search.left, middle),
            theme.border,
            "{}: the search box's outline",
            theme.name
        );
        assert!(
            frame.has_ink(search, theme.panel_background),
            "{}: its magnifier and label",
            theme.name
        );
        // The sidebar shows, so its toggle is filled; split view is off.
        let sidebar = rect(BarButton::Sidebar);
        assert_eq!(
            frame.at(sidebar.left + 2.0, middle),
            theme.chip_active_background,
            "{}: the sidebar's toggle is on",
            theme.name
        );
        let split = rect(BarButton::Split);
        assert_eq!(
            frame.at(split.left + 2.0, middle),
            theme.panel_background,
            "{}: split view's toggle is off",
            theme.name
        );
        assert!(
            frame.has_ink(split, theme.panel_background),
            "{}: its outline",
            theme.name
        );
    }
}
