//! The GPUI window: search box, virtualized result list, status bar.

use crate::config::{self, Config};
use crate::db::{self, Hit};
use crate::sync::{self, SyncMsg};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, IconName, Theme, ThemeMode, TitleBar, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, ClipboardItem, Context, Entity,
    FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement, KeyBinding, Menu,
    MenuItem, MouseButton, MouseDownEvent, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Task,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, div, hsla,
    prelude::FluentBuilder as _, px, rgb, size, uniform_list,
};
use gpui_kit::{FocusHandle, Focusable as _, KeyDownEvent};
use std::path::PathBuf;
use std::sync::Arc;

actions!(
    issue_viewer,
    [
        SelectPrev,
        SelectNext,
        OpenSelected,
        CopyUrl,
        CopyIssueKey,
        SyncNow,
        OpenSettings,
        ToggleDarkMode,
        FocusSearch,
        FocusList,
        FocusNext,
        FocusPrev,
        ToolbarLeft,
        ToolbarRight,
        Quit
    ]
);

const CONTEXT: &str = "IssueViewer";

/// Release builds from the release workflow set `BACKLOG_VIEWER_RELEASE` at
/// compile time; every other build (`make run`, `make release`, ...) is a dev build.
const IS_DEV_BUILD: bool = option_env!("BACKLOG_VIEWER_RELEASE").is_none();

fn version_label() -> String {
    let version = env!("CARGO_PKG_VERSION");
    if IS_DEV_BUILD {
        format!("v{version}-dev")
    } else {
        format!("v{version}")
    }
}
/// Key context of the result list while it has keyboard focus.
const LIST_CONTEXT: &str = "IssueList";
/// Key context of the Sync / theme / Settings buttons.
const TOOLBAR_CONTEXT: &str = "Toolbar";
const ROW_HEIGHT: f32 = 58.;

/// Backlog's brand green, plus darker steps (light mode) and lighter steps
/// (dark mode) for hover / pressed states.
const BACKLOG_GREEN: u32 = 0x42ce9f;
const BACKLOG_GREEN_DARKER: u32 = 0x36b88b;
const BACKLOG_GREEN_DARKEST: u32 = 0x2ea47b;
const BACKLOG_GREEN_LIGHTER: u32 = 0x5ad8ae;
const BACKLOG_GREEN_LIGHTEST: u32 = 0x74e0bc;

/// Overlay Backlog green on the active theme. Must run after every theme
/// mode change, because a change reloads the base theme's colors.
fn apply_backlog_theme(cx: &mut App) {
    let green: Hsla = rgb(BACKLOG_GREEN).into();
    let dark = cx.theme().mode.is_dark();
    let (hover, active) = if dark {
        (BACKLOG_GREEN_LIGHTER, BACKLOG_GREEN_LIGHTEST)
    } else {
        (BACKLOG_GREEN_DARKER, BACKLOG_GREEN_DARKEST)
    };
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.primary = green;
        c.primary_hover = rgb(hover).into();
        c.primary_active = rgb(active).into();
        c.primary_foreground = gpui_kit::white();
        c.button_primary = c.primary;
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
        c.button_primary_foreground = gpui_kit::white();
        c.ring = green;
        c.caret = green;
        c.link = if dark {
            green
        } else {
            rgb(BACKLOG_GREEN_DARKEST).into()
        };
        c.selection = green.opacity(0.3);
        c.list_active = green.opacity(if dark { 0.18 } else { 0.12 });
        c.list_active_border = green;
        if dark {
            // Soft charcoal instead of the default near-black.
            c.background = rgb(0x23272e).into();
            c.list = c.background;
            c.list_even = c.background;
            c.title_bar = rgb(0x1e2127).into();
            c.title_bar_border = rgb(0x30353d).into();
            c.popover = rgb(0x2b3038).into();
            c.border = rgb(0x3a4049).into();
            c.input = rgb(0x464d57).into();
            c.muted = rgb(0x323842).into();
            c.secondary = rgb(0x323842).into();
            c.secondary_hover = rgb(0x3a4049).into();
            c.list_hover = rgb(0x2c3139).into();
        }
    });
}

pub fn run() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            apply_backlog_theme(cx);
            // Bound after the component defaults so that, inside the search
            // box, up/down move the selection instead of the caret.
            // Keyboard focus moves between the search box, the toolbar buttons
            // and the result list. Bound after the component defaults so these
            // win inside the search box (e.g. down leaves it instead of moving
            // the caret, tab moves focus instead of indenting).
            cx.bind_keys([
                // Result list.
                KeyBinding::new("up", SelectPrev, Some(LIST_CONTEXT)),
                KeyBinding::new("down", SelectNext, Some(LIST_CONTEXT)),
                KeyBinding::new("ctrl-p", SelectPrev, Some(LIST_CONTEXT)),
                KeyBinding::new("ctrl-n", SelectNext, Some(LIST_CONTEXT)),
                KeyBinding::new("enter", OpenSelected, Some(LIST_CONTEXT)),
                KeyBinding::new("escape", FocusSearch, Some(LIST_CONTEXT)),
                // Search box.
                KeyBinding::new("down", FocusList, Some("Input")),
                KeyBinding::new("ctrl-n", FocusList, Some("Input")),
                // Toolbar buttons (Enter / Space press the focused button).
                KeyBinding::new("left", ToolbarLeft, Some(TOOLBAR_CONTEXT)),
                KeyBinding::new("right", ToolbarRight, Some(TOOLBAR_CONTEXT)),
                KeyBinding::new("down", FocusList, Some(TOOLBAR_CONTEXT)),
            ]);
            for ctx in [CONTEXT, "Input"] {
                cx.bind_keys([
                    KeyBinding::new("tab", FocusNext, Some(ctx)),
                    KeyBinding::new("shift-tab", FocusPrev, Some(ctx)),
                ]);
            }
            cx.bind_keys([
                KeyBinding::new("cmd-r", SyncNow, None),
                KeyBinding::new("ctrl-r", SyncNow, None),
                KeyBinding::new("cmd-,", OpenSettings, None),
                KeyBinding::new("ctrl-,", OpenSettings, None),
                KeyBinding::new("cmd-shift-d", ToggleDarkMode, None),
                KeyBinding::new("ctrl-shift-d", ToggleDarkMode, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-shift-c", CopyUrl, Some(CONTEXT)),
            ]);
            cx.set_menus([
                Menu {
                    name: "Backlog Issue Viewer".into(),
                    items: vec![
                        MenuItem::action("Settings…", OpenSettings),
                        MenuItem::separator(),
                        MenuItem::action("Sync", SyncNow),
                        MenuItem::action("Toggle Dark Mode", ToggleDarkMode),
                        MenuItem::separator(),
                        MenuItem::action("Quit Backlog Issue Viewer", Quit),
                    ],
                    disabled: false,
                },
                Menu {
                    name: "Issue".into(),
                    items: vec![
                        MenuItem::action("Open in Browser", OpenSelected),
                        MenuItem::action("Copy URL", CopyUrl),
                        MenuItem::action("Copy Issue Key", CopyIssueKey),
                    ],
                    disabled: false,
                },
            ]);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1040.), px(720.)),
                    cx,
                ))),
                // Draw our own title bar so it follows the light/dark theme.
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| IssueViewer::new(window, cx))
            })
            .expect("failed to open window");
            cx.activate(true);
        });
}

/// True for the "nothing configured yet" error, as opposed to a broken config file.
fn is_unconfigured(error: &str) -> bool {
    error.starts_with("Not configured")
}

pub struct IssueViewer {
    input: Entity<InputState>,
    config: Result<Config, String>,
    db_path: PathBuf,

    hits: Arc<Vec<Hit>>,
    truncated: bool,
    selected: usize,
    scroll: UniformListScrollHandle,
    search_task: Task<()>,
    /// Increments per query so stale results are dropped.
    search_generation: u64,

    /// Explicit light/dark choice; `None` follows the system appearance.
    appearance: Option<ThemeMode>,

    total: usize,
    syncing: bool,
    sync_status: SharedString,
    _sync_task: Option<Task<()>>,

    /// Keyboard focus targets, besides the search box.
    list_focus: FocusHandle,
    sync_focus: FocusHandle,
    theme_focus: FocusHandle,
    settings_focus: FocusHandle,
}

/// Where keyboard focus can be, in Tab order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusTarget {
    Search,
    Sync,
    Theme,
    Settings,
    List,
}

impl FocusTarget {
    const ORDER: [FocusTarget; 5] = [
        FocusTarget::Search,
        FocusTarget::Sync,
        FocusTarget::Theme,
        FocusTarget::Settings,
        FocusTarget::List,
    ];

    /// The next (`step = 1`) or previous (`step = -1`) target, wrapping around.
    fn step(self, step: isize) -> Self {
        let len = Self::ORDER.len() as isize;
        let ix = Self::ORDER.iter().position(|t| *t == self).unwrap_or(0) as isize;
        Self::ORDER[(ix + step).rem_euclid(len) as usize]
    }

    /// Left / right within the top row (search box and buttons), not wrapping.
    fn toolbar_step(self, step: isize) -> Self {
        const ROW: [FocusTarget; 4] = [
            FocusTarget::Search,
            FocusTarget::Sync,
            FocusTarget::Theme,
            FocusTarget::Settings,
        ];
        let Some(ix) = ROW.iter().position(|t| *t == self) else {
            return self;
        };
        ROW[(ix as isize + step).clamp(0, ROW.len() as isize - 1) as usize]
    }
}

impl IssueViewer {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search issues (key, summary, description, attachment names)…")
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { .. } => this.open_selected(cx),
                _ => {}
            },
        )
        .detach();
        input.update(cx, |state, cx| state.focus(window, cx));

        let db_path = std::env::var_os("BACKLOG_VIEWER_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|| config::data_dir().join("issues.sqlite3"));
        let config = Config::load().map_err(|e| format!("{e:#}"));
        let mut this = Self {
            input,
            sync_status: match &config {
                Ok(c) => format!("Space: {}", c.space).into(),
                Err(e) if is_unconfigured(e) => {
                    "Not configured: open Settings (⌘,) to set your space and API key".into()
                }
                Err(e) => format!("Settings could not be read: {e}").into(),
            },
            config,
            db_path,
            hits: Arc::new(Vec::new()),
            truncated: false,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            search_task: Task::ready(()),
            search_generation: 0,
            appearance: None,
            total: 0,
            syncing: false,
            _sync_task: None,
            list_focus: cx.focus_handle(),
            sync_focus: cx.focus_handle(),
            theme_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
        };
        this.appearance = config::load_appearance().map(|dark| {
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        });
        this.apply_appearance(window, cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.appearance.is_none() {
                this.apply_appearance(window, cx);
            }
        })
        .detach();

        this.search(cx);
        this
    }

    fn apply_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self
            .appearance
            .unwrap_or_else(|| ThemeMode::from(window.appearance()));
        Theme::change(mode, Some(window), cx);
        apply_backlog_theme(cx);
        cx.notify();
    }

    /// Flip light/dark and remember the choice (so it no longer follows the system).
    fn toggle_dark_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = if cx.theme().mode.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.appearance = Some(mode);
        if let Err(e) = config::save_appearance(mode.is_dark()) {
            self.sync_status = format!("Could not save appearance: {e:#}").into();
        }
        self.apply_appearance(window, cx);
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Run the query on a background thread with its own connection.
    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let db_path = self.db_path.clone();
        self.search_generation += 1;
        let generation = self.search_generation;
        let work = cx.background_spawn(async move {
            let conn = db::open(&db_path)?;
            let total = db::issue_count(&conn)?;
            let result = db::search(&conn, &query)?;
            anyhow::Ok((total, result))
        });
        self.search_task = cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if generation != this.search_generation {
                    return;
                }
                match result {
                    Ok((total, result)) => {
                        this.total = total;
                        this.hits = Arc::new(result.hits);
                        this.truncated = result.truncated;
                        this.selected = 0;
                        this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    Err(e) => this.sync_status = format!("Search failed: {e:#}").into(),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn start_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        let config = match &self.config {
            Ok(c) => c.clone(),
            Err(reason) => {
                let (notice, status) = if is_unconfigured(reason) {
                    (
                        "Cannot sync: set your Backlog space and API key first.".to_string(),
                        "Cannot sync: space and API key are not set".to_string(),
                    )
                } else {
                    (
                        format!("Cannot sync: your settings could not be read. {reason}"),
                        format!("Cannot sync: settings could not be read: {reason}"),
                    )
                };
                self.sync_status = status.into();
                cx.notify();
                self.open_settings(Some(notice.into()), window, cx);
                return;
            }
        };
        self.syncing = true;
        self.sync_status = "Syncing…".into();
        cx.notify();

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let db_path = self.db_path.clone();
        std::thread::spawn(move || {
            sync::run(config, &db_path, |msg| {
                let _ = tx.unbounded_send(msg);
            })
        });
        self._sync_task = Some(cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.next().await {
                let keep_going = this
                    .update(cx, |this, cx| {
                        match msg {
                            SyncMsg::Progress { fetched } => {
                                this.sync_status =
                                    format!("Syncing… {fetched} issues fetched").into();
                            }
                            SyncMsg::Done(result) => {
                                this.syncing = false;
                                this.sync_status = match result {
                                    Ok(n) => format!("Sync complete: {n} issues updated").into(),
                                    Err(e) => format!("Sync failed: {e}").into(),
                                };
                                this.search(cx);
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// `notice` is shown at the top of the dialog, e.g. why it was opened.
    fn open_settings(
        &mut self,
        notice: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.config.as_ref().ok();
        let space_value = current.map(|c| c.space.clone()).unwrap_or_default();
        let key_value = current.map(|c| c.api_key.clone()).unwrap_or_default();
        let space = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("example.backlog.com")
                .default_value(space_value)
        });
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Backlog API key")
                .default_value(key_value)
        });
        let error: Entity<Option<SharedString>> = cx.new(|_| None);
        let viewer = cx.entity().downgrade();
        let first_build = std::cell::Cell::new(true);

        window.open_dialog(cx, move |dialog, window, cx| {
            if first_build.replace(false) {
                space.update(cx, |s, cx| s.focus(window, cx));
            }
            let theme = cx.theme();
            let muted = theme.muted_foreground;
            let danger = theme.danger;
            let warning = theme.warning;
            let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);

            let save = {
                let (space, api_key, error, viewer) =
                    (space.clone(), api_key.clone(), error.clone(), viewer.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let config = Config::normalized(
                        space.read(cx).value().to_string(),
                        api_key.read(cx).value().to_string(),
                    );
                    let show_error = |message: SharedString, cx: &mut App| {
                        error.update(cx, |slot, cx| {
                            *slot = Some(message);
                            cx.notify();
                        });
                    };
                    if let Err(problem) = config.validate() {
                        show_error(problem.into(), cx);
                        return;
                    }
                    let Some(viewer) = viewer.upgrade() else { return };
                    let (syncing, old_space) = {
                        let this = viewer.read(cx);
                        (this.syncing, this.config.as_ref().ok().map(|c| c.space.clone()))
                    };
                    let space_changed = old_space.as_deref() != Some(config.space.as_str());
                    if syncing && space_changed {
                        show_error("Wait for the sync to finish before changing the space".into(), cx);
                        return;
                    }
                    if let Err(e) = config.save() {
                        show_error(format!("{e:#}").into(), cx);
                        return;
                    }
                    viewer.update(cx, |this, cx| {
                        this.sync_status = format!("Settings saved. Space: {}", config.space).into();
                        if space_changed {
                            this.switch_space(config.space.clone(), cx);
                        }
                        this.config = Ok(config);
                        cx.notify();
                    });
                    window.close_dialog(cx);
                }
            };

            dialog
                .title("Settings")
                .w(px(460.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .when_some(notice.clone(), |d, notice| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(warning)
                                    .bg(warning.opacity(0.12))
                                    .text_sm()
                                    .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).text_color(warning))
                                    .child(notice),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(label("Space"))
                                .child(Input::new(&space))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("Host name, e.g. example.backlog.com or example.backlog.jp"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(label("API key"))
                                .child(Input::new(&api_key))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("Create one in Backlog: Personal Settings → API"),
                                ),
                        )
                        .when(config::env_overrides(), |d| {
                            d.child(div().text_xs().text_color(muted).child(
                                "Note: BACKLOG_SPACE / BACKLOG_API_KEY are set. The fields show their values, Save writes \
                                 them to the config file, and the variables still take precedence on the next launch.",
                            ))
                        })
                        .children(
                            error
                                .read(cx)
                                .clone()
                                .map(|e| div().text_xs().text_color(danger).child(e)),
                        ),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("settings-cancel")
                                .outline()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("settings-save")
                                .primary()
                                .label("Save")
                                .on_click(save),
                        ),
                )
        });
    }

    /// Drop issues synced from a different space (off the UI thread), then refresh.
    fn switch_space(&mut self, space: String, cx: &mut Context<Self>) {
        let db_path = self.db_path.clone();
        let work = cx.background_spawn(async move {
            let conn = db::open(&db_path)?;
            db::ensure_space(&conn, &space, sync::LAST_UPDATED_KEY)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(true) => this.sync_status =
                        "Space changed: local issues cleared. Press Sync to fetch the new space."
                            .into(),
                    Ok(false) => {}
                    Err(e) => this.sync_status = format!("Could not switch space: {e:#}").into(),
                }
                this.search(cx);
            })
            .ok();
        })
        .detach();
    }

    fn focus_handle_of(&self, target: FocusTarget, cx: &App) -> FocusHandle {
        match target {
            FocusTarget::Search => self.input.read(cx).focus_handle(cx),
            FocusTarget::Sync => self.sync_focus.clone(),
            FocusTarget::Theme => self.theme_focus.clone(),
            FocusTarget::Settings => self.settings_focus.clone(),
            FocusTarget::List => self.list_focus.clone(),
        }
    }

    fn focused_target(&self, window: &Window, cx: &App) -> FocusTarget {
        FocusTarget::ORDER
            .into_iter()
            .find(|t| self.focus_handle_of(*t, cx).contains_focused(window, cx))
            .unwrap_or(FocusTarget::Search)
    }

    fn focus(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.focus_handle_of(target, cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        self.selected = ix.min(self.hits.len() - 1);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// URL of the selected issue. Needs the space, so it tells the user when
    /// Settings are missing.
    fn selected_url(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let hit = self.hits.get(self.selected)?;
        match &self.config {
            Ok(config) => Some(config.issue_url(&hit.issue_key)),
            Err(_) => {
                self.sync_status = "Set your Backlog space in Settings to open issues".into();
                cx.notify();
                None
            }
        }
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.selected_url(cx) else {
            return;
        };
        if let Err(e) = open::that_detached(&url) {
            self.sync_status = format!("Could not open {url}: {e}").into();
            cx.notify();
        }
    }

    fn copy_url(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.selected_url(cx) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        self.sync_status = format!("Copied {url}").into();
        cx.notify();
    }

    fn copy_issue_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.hits.get(self.selected).map(|h| h.issue_key.clone()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(key.clone()));
        self.sync_status = format!("Copied {key}").into();
        cx.notify();
    }

    fn render_row(
        &self,
        ix: usize,
        hit: &Hit,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let selected = ix == self.selected;
        let mark = HighlightStyle {
            background_color: Some(hsla(48. / 360., 0.95, 0.55, 0.45)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let summary = StyledText::new(hit.summary.clone())
            .with_highlights(hit.summary_highlights.iter().map(|r| (r.clone(), mark)));
        let snippet = StyledText::new(hit.snippet.clone())
            .with_highlights(hit.snippet_highlights.iter().map(|r| (r.clone(), mark)));
        let updated: String = hit.updated.chars().take(10).collect();

        div()
            .id(ix)
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_3()
            .flex()
            .flex_col()
            .justify_center()
            .gap_0p5()
            .border_b_1()
            .border_color(theme.border)
            .relative()
            // The selection is shown only while the list has keyboard focus, so
            // it never looks like the search box and the list are both active.
            .when(selected && list_focused, |d| {
                d.bg(theme.list_active).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(3.))
                        .bg(theme.list_active_border),
                )
            })
            .when(!selected, |d| d.hover(|d| d.bg(theme.list_hover)))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(hit.issue_key.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(summary))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .when(!hit.status.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(theme.muted)
                                        .child(hit.status.clone()),
                                )
                            })
                            .when(!hit.issue_type.is_empty(), |d| {
                                d.child(hit.issue_type.clone())
                            })
                            .when(!hit.assignee.is_empty(), |d| d.child(hit.assignee.clone()))
                            .child(updated),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(snippet),
            )
            // ⌘-click or double-click opens the issue in the browser.
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.select(ix, cx);
                this.focus(FocusTarget::List, window, cx);
                if ev.click_count() >= 2 || ev.modifiers().platform {
                    this.open_selected(cx);
                }
            }))
            // Right-click selects the row, then shows the context menu.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.select(ix, cx);
                    this.focus(FocusTarget::List, window, cx);
                }),
            )
            .context_menu(|menu, _, _| {
                menu.menu_with_icon(
                    "Open in Browser",
                    IconName::ExternalLink,
                    Box::new(OpenSelected),
                )
                .menu_with_icon("Copy URL", IconName::Copy, Box::new(CopyUrl))
                .menu("Copy Issue Key", Box::new(CopyIssueKey))
                .separator()
                .menu_with_icon(
                    "Settings…",
                    IconName::Settings,
                    Box::new(OpenSettings),
                )
            })
            .into_any_element()
    }
}

impl Render for IssueViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let hits = self.hits.clone();
        let count = hits.len();
        let has_query = !self.query(cx).trim().is_empty();

        // Why the app can't sync yet, if it can't: nothing configured, or a broken file.
        let setup_problem: Option<SharedString> = match &self.config {
            Ok(_) => None,
            Err(e) if is_unconfigured(e) => Some(
                "Backlog space and API key are not set. Add them in Settings to sync your issues."
                    .into(),
            ),
            Err(e) => Some(format!("Your settings could not be read: {e}").into()),
        };
        let open_settings_button = |id: &'static str| {
            Button::new(id)
                .primary()
                .icon(IconName::Settings)
                .label("Open Settings")
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(None, window, cx)))
        };

        let summary_line = if self.total == 0 {
            "No issues yet".to_string()
        } else if has_query {
            format!(
                "{}{} of {} issues",
                count,
                if self.truncated { "+" } else { "" },
                self.total
            )
        } else {
            format!("{} issues indexed", self.total)
        };

        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectPrev, window, cx| {
                // Up from the first issue moves to the search box.
                if this.selected == 0 {
                    this.focus(FocusTarget::Search, window, cx);
                } else {
                    this.select(this.selected - 1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.focus(FocusTarget::Search, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| {
                if !this.hits.is_empty() {
                    this.focus(FocusTarget::List, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                let mut next = this.focused_target(window, cx).step(1);
                if next == FocusTarget::List && this.hits.is_empty() {
                    next = next.step(1);
                }
                this.focus(next, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPrev, window, cx| {
                let mut prev = this.focused_target(window, cx).step(-1);
                if prev == FocusTarget::List && this.hits.is_empty() {
                    prev = prev.step(-1);
                }
                this.focus(prev, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToolbarLeft, window, cx| {
                let target = this.focused_target(window, cx).toolbar_step(-1);
                this.focus(target, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToolbarRight, window, cx| {
                let target = this.focused_target(window, cx).toolbar_step(1);
                this.focus(target, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &SelectNext, _, cx| this.select(this.selected + 1, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
            .on_action(cx.listener(|this, _: &CopyUrl, _, cx| this.copy_url(cx)))
            .on_action(cx.listener(|this, _: &CopyIssueKey, _, cx| this.copy_issue_key(cx)))
            .on_action(cx.listener(|this, _: &SyncNow, window, cx| this.start_sync(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleDarkMode, window, cx| {
                    this.toggle_dark_mode(window, cx)
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(
                TitleBar::new().child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1())
                        .child("Backlog Issue Viewer")
                        // Version at the top right, with a badge on dev builds.
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .justify_end()
                                .items_center()
                                .gap_1p5()
                                .pr_3()
                                .when(IS_DEV_BUILD, |d| {
                                    d.child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(theme.warning)
                                            .text_color(theme.warning_foreground)
                                            .child("DEV"),
                                    )
                                })
                                .child(version_label()),
                        ),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.input).cleanable(true)),
                    )
                    .child(
                        div()
                            .key_context(TOOLBAR_CONTEXT)
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("sync")
                                    .track_focus(&self.sync_focus)
                                    .primary()
                                    .icon(IconName::RefreshCw)
                                    .label(if self.syncing { "Syncing" } else { "Sync" })
                                    .loading(self.syncing)
                                    .tooltip("Sync from Backlog (⌘R)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_sync(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("appearance")
                                    .track_focus(&self.theme_focus)
                                    .ghost()
                                    .icon(if is_dark {
                                        IconName::Sun
                                    } else {
                                        IconName::Moon
                                    })
                                    .tooltip(if is_dark {
                                        "Light mode (⇧⌘D)"
                                    } else {
                                        "Dark mode (⇧⌘D)"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_dark_mode(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("settings")
                                    .track_focus(&self.settings_focus)
                                    .ghost()
                                    .icon(IconName::Settings)
                                    .tooltip("Settings (⌘,)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_settings(None, window, cx)
                                    })),
                            ),
                    ),
            )
            // Setup banner, shown above existing results. With no results the
            // empty state below carries the same message instead.
            .when_some(setup_problem.clone().filter(|_| count > 0), |d, problem| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.warning)
                        .bg(theme.warning.opacity(0.12))
                        .child(
                            gpui_kit::component::Icon::new(IconName::TriangleAlert)
                                .text_color(theme.warning),
                        )
                        .child(div().flex_1().child(problem))
                        .child(open_settings_button("banner-open-settings")),
                )
            })
            .when(count == 0, |d| {
                let (title, detail): (SharedString, SharedString) =
                    if let Some(problem) = setup_problem.clone() {
                        ("Welcome to Backlog Issue Viewer".into(), problem)
                    } else if self.total == 0 {
                        (
                            "No issues yet".into(),
                            "Press Sync to download your issues from Backlog.".into(),
                        )
                    } else {
                        (
                            "No matching issues".into(),
                            "Try fewer or different words.".into(),
                        )
                    };
                d.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .p_6()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(div().text_color(theme.muted_foreground).child(detail))
                        .when(setup_problem.is_some(), |d| {
                            d.child(
                                div()
                                    .mt_2()
                                    .child(open_settings_button("empty-open-settings")),
                            )
                        }),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    div()
                        .track_focus(&self.list_focus)
                        .key_context(LIST_CONTEXT)
                        // Typing while the list is focused goes to the search box.
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            let m = &ev.keystroke.modifiers;
                            let Some(text) = ev.keystroke.key_char.clone() else {
                                return;
                            };
                            if m.platform || m.control || text.chars().any(char::is_control) {
                                return;
                            }
                            this.focus(FocusTarget::Search, window, cx);
                            this.input
                                .update(cx, |input, cx| input.insert(text, window, cx));
                            this.search(cx);
                            cx.stop_propagation();
                        }))
                        .flex_1()
                        .min_h_0()
                        .child(
                            uniform_list("results", count, {
                                let hits = hits.clone();
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, window, cx| {
                                        let list_focused = this.list_focus.is_focused(window);
                                        range
                                            .map(|ix| {
                                                this.render_row(ix, &hits[ix], list_focused, cx)
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                )
                            })
                            .track_scroll(&self.scroll)
                            .size_full(),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_4()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary_line)
                    .child(div().truncate().child(self.sync_status.clone()))
                    .child(
                        "↑↓ move · ⇥ next control · ⏎ / ⌘-click open · right-click menu · ⌘R sync",
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::FocusTarget::{self, *};

    #[test]
    fn tab_order_wraps() {
        assert_eq!(Search.step(1), Sync);
        assert_eq!(Settings.step(1), List);
        assert_eq!(List.step(1), Search);
        assert_eq!(Search.step(-1), List);
    }

    #[test]
    fn toolbar_arrows_stay_in_the_top_row() {
        assert_eq!(Search.toolbar_step(1), Sync);
        assert_eq!(Sync.toolbar_step(-1), Search);
        assert_eq!(Settings.toolbar_step(1), Settings);
        assert_eq!(Search.toolbar_step(-1), Search);
        assert_eq!(FocusTarget::List.toolbar_step(1), FocusTarget::List);
    }
}
