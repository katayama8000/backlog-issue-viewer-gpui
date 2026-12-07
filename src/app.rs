//! The GPUI window: search box, virtualized result list, status bar.

use crate::config::{self, Config};
use crate::db::{self, Hit};
use crate::sync::{self, SyncMsg};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, Theme, ThemeMode, TitleBar,
    WindowExt as _,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, ClipboardItem, Context, Entity,
    FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement, KeyBinding, Menu,
    MenuItem, MouseButton, MouseDownEvent, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Task,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, div, hsla,
    prelude::FluentBuilder as _, px, rgb, size, uniform_list,
};
use gpui_kit::{
    ElementInputHandler, FocusHandle, Focusable as _, InputHandler, Pixels, Point,
    TextInputConfiguration, UTF16Selection, canvas,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

actions!(
    issue_viewer,
    [
        SelectPrev,
        SelectNext,
        OpenSelected,
        OpenFromSearch,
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

/// 12345 → "12,345".
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Key bindings. Bound after the component defaults so these win inside the
/// search box (e.g. down leaves it instead of moving the caret, tab moves focus
/// instead of indenting).
fn bind_keys(cx: &mut App) {
    // Keyboard focus moves between the search box, the toolbar buttons
    // and the result list.
    cx.bind_keys([
        // Result list.
        KeyBinding::new("up", SelectPrev, Some(LIST_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(LIST_CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPrev, Some(LIST_CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNext, Some(LIST_CONTEXT)),
        KeyBinding::new("enter", OpenSelected, Some(LIST_CONTEXT)),
        KeyBinding::new("cmd-enter", OpenSelected, Some(LIST_CONTEXT)),
        KeyBinding::new("escape", FocusSearch, Some(LIST_CONTEXT)),
        // Search box.
        KeyBinding::new("down", FocusList, Some("Input")),
        KeyBinding::new("ctrl-n", FocusList, Some("Input")),
        KeyBinding::new("cmd-enter", OpenFromSearch, Some("Input")),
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
}

pub fn run() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            apply_backlog_theme(cx);
            bind_keys(cx);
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
    /// Issues fetched so far and, when known, how many this sync will fetch.
    sync_progress: (usize, Option<usize>),
    /// Seconds until Backlog's rate limit resets, while sync waits for it.
    sync_wait: Option<u64>,
    /// Why the last sync failed, until the next sync or until dismissed.
    sync_error: Option<SharedString>,
    /// Set to stop the running sync after its current request.
    sync_stop: Arc<AtomicBool>,
    sync_status: SharedString,
    _sync_task: Option<Task<()>>,

    /// Keyboard focus targets, besides the search box.
    list_focus: FocusHandle,
    sync_focus: FocusHandle,
    theme_focus: FocusHandle,
    settings_focus: FocusHandle,
}

/// The search box's text input handler, registered for the result list.
///
/// Typing while the list has focus continues the query. Going through the
/// platform input handler (rather than inserting key events) keeps IME
/// composition working, e.g. Japanese input. `InputState` itself only accepts
/// text while its own box has focus, so this reports that it accepts text.
struct SearchTextInput(ElementInputHandler<InputState>);

impl InputHandler for SearchTextInput {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }

    fn marked_text_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<std::ops::Range<usize>> {
        self.0.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_text_in_range(replacement_range, text, window, cx)
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_selected_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range, window, cx)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.0.unmark_text(window, cx)
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.bounds_for_range(range_utf16, window, cx)
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Bounds<Pixels>> {
        self.0.selection_bounds_for_range(range_utf16, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.0.character_index_for_point(point, window, cx)
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.set_selected_text_range(range_utf16, window, cx)
    }

    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.0.element_bounds(window, cx)
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }

    fn accepts_text_input(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        true
    }

    fn text_input_editable_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<std::ops::Range<usize>> {
        self.0.text_input_editable_range(window, cx)
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.0.text_input_configuration(window, cx)
    }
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
        let db_path = std::env::var_os("BACKLOG_VIEWER_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|| config::data_dir().join("issues.sqlite3"));
        let config = Config::load().map_err(|e| format!("{e:#}"));
        let appearance = config::load_appearance().map(|dark| {
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        });
        Self::with_config(config, db_path, appearance, window, cx)
    }

    fn with_config(
        config: Result<Config, String>,
        db_path: PathBuf,
        appearance: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search issues (key, summary, description, attachment names)…")
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    // Text typed while the list has focus lands in the search
                    // box (see `SearchTextInput`); keep typing there.
                    if this.list_focus.contains_focused(window, cx) {
                        this.focus(FocusTarget::Search, window, cx);
                    }
                    this.search(cx)
                }
                // The selection is hidden while typing, so Enter first moves to
                // the list to show it; Enter there opens the issue.
                InputEvent::PressEnter { .. } if !this.hits.is_empty() => {
                    this.focus(FocusTarget::List, window, cx)
                }
                _ => {}
            },
        )
        .detach();
        input.update(cx, |state, cx| state.focus(window, cx));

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
            appearance,
            total: 0,
            syncing: false,
            sync_progress: (0, None),
            sync_wait: None,
            sync_error: None,
            sync_stop: Arc::new(AtomicBool::new(false)),
            _sync_task: None,
            list_focus: cx.focus_handle(),
            sync_focus: cx.focus_handle(),
            theme_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
        };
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
    /// Run the query again (new query: back to the top).
    fn search(&mut self, cx: &mut Context<Self>) {
        self.run_search(false, cx)
    }

    /// Re-run the same query for new data, keeping the selected issue and
    /// the scroll position, e.g. while issues arrive during a sync.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.run_search(true, cx)
    }

    fn run_search(&mut self, keep_position: bool, cx: &mut Context<Self>) {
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
                        let selected_key = keep_position
                            .then(|| this.hits.get(this.selected).map(|h| h.issue_key.clone()))
                            .flatten();
                        this.total = total;
                        this.hits = Arc::new(result.hits);
                        this.truncated = result.truncated;
                        match selected_key {
                            Some(key) => {
                                this.selected = this
                                    .hits
                                    .iter()
                                    .position(|h| h.issue_key == key)
                                    .unwrap_or(0);
                            }
                            None if keep_position => {}
                            None => {
                                this.selected = 0;
                                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                            }
                        }
                        this.selected = this.selected.min(this.hits.len().saturating_sub(1));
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
        self.sync_progress = (0, None);
        self.sync_wait = None;
        self.sync_error = None;
        self.sync_stop = Arc::new(AtomicBool::new(false));
        self.sync_status = "Syncing…".into();
        cx.notify();

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let db_path = self.db_path.clone();
        let stop = self.sync_stop.clone();
        std::thread::spawn(move || {
            sync::run(config, &db_path, stop, |msg| {
                let _ = tx.unbounded_send(msg);
            })
        });
        self._sync_task = Some(cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.next().await {
                let keep_going = this
                    .update(cx, |this, cx| this.on_sync_msg(msg, cx))
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn stop_sync(&mut self, cx: &mut Context<Self>) {
        if self.syncing {
            self.sync_stop.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn on_sync_msg(&mut self, msg: SyncMsg, cx: &mut Context<Self>) {
        match msg {
            SyncMsg::Progress { fetched, total } => {
                self.sync_progress = (fetched, total);
                self.sync_wait = None;
                // Show issues as they arrive, without moving the selection.
                if fetched > 0 {
                    self.refresh(cx);
                }
            }
            SyncMsg::Waiting { seconds } => self.sync_wait = Some(seconds),
            SyncMsg::Done(result) => {
                self.syncing = false;
                self.sync_wait = None;
                match result {
                    Ok(outcome) if outcome.stopped => {
                        self.sync_status = format!(
                            "Sync stopped after {} issues. Sync again to continue.",
                            thousands(outcome.fetched)
                        )
                        .into();
                    }
                    Ok(outcome) => {
                        self.sync_status = format!(
                            "Sync complete: {} issues fetched",
                            thousands(outcome.fetched)
                        )
                        .into();
                    }
                    Err(e) => {
                        self.sync_status = "Sync failed".into();
                        self.sync_error = Some(e.into());
                    }
                }
                self.refresh(cx);
            }
        }
        cx.notify();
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
            db::ensure_space(&conn, &space)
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

    /// Which target holds keyboard focus, if any.
    fn focused_target(&self, window: &Window, cx: &App) -> Option<FocusTarget> {
        FocusTarget::ORDER
            .into_iter()
            .find(|t| self.focus_handle_of(*t, cx).contains_focused(window, cx))
    }

    /// Tab / Shift-Tab: the next target in `step` direction, skipping the list
    /// while it is empty. With nothing focused, Tab starts at the search box.
    fn tab_target(&self, step: isize, window: &Window, cx: &App) -> FocusTarget {
        let mut target = match self.focused_target(window, cx) {
            Some(current) => current.step(step),
            None if step > 0 => FocusTarget::Search,
            None => FocusTarget::List,
        };
        if target == FocusTarget::List && self.hits.is_empty() {
            target = target.step(step);
        }
        target
    }

    fn focus(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        if target == FocusTarget::List {
            // Typing in the list continues the query, so put the search caret
            // at the end first.
            self.input.update(cx, |input, cx| {
                let end = input.value().len();
                input.set_selected_range(end..end, cx);
            });
        }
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

    /// Progress bar under the toolbar while syncing.
    fn render_sync_progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (fetched, total) = self.sync_progress;
        let stopping = self.sync_stop.load(Ordering::Relaxed);
        let label: SharedString = match self.sync_wait {
            _ if stopping => "Stopping after the current request…".into(),
            Some(secs) => format!("Backlog's request limit reached. Continuing in {secs}s…").into(),
            None => "Downloading issues from Backlog…".into(),
        };
        let count: SharedString = match total {
            Some(total) => format!("{} / {}", thousands(fetched), thousands(total)).into(),
            None => "".into(),
        };
        let percent = match total {
            Some(total) if total > 0 => fetched as f32 / total as f32 * 100.,
            _ => 0.,
        };
        let color = if self.sync_wait.is_some() {
            theme.warning
        } else {
            theme.primary
        };
        div()
            .id("sync-progress")
            .flex()
            .flex_col()
            .gap_1p5()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .when(self.sync_wait.is_some(), |d| d.text_color(theme.warning))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().text_color(theme.muted_foreground).child(count))
                            .child(
                                Button::new("sync-stop")
                                    .xsmall()
                                    .label("Stop")
                                    .disabled(stopping)
                                    .tooltip("Stop syncing. Downloaded issues are kept; Sync continues from there.")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_sync(cx))),
                            ),
                    ),
            )
            .child(
                Progress::new("sync-progress-bar")
                    .color(color)
                    // Until the total is known, show that something is happening.
                    .loading(total.is_none())
                    .value(percent),
            )
    }

    /// Why the last sync failed, with a way to try again.
    fn render_sync_error(&self, error: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.danger)
            .bg(theme.danger.opacity(0.12))
            .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).text_color(theme.danger))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.danger)
                            .child("Sync failed"),
                    )
                    .child(div().text_xs().child(error))
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).child(
                            "Issues downloaded so far are kept. Retry continues from there.",
                        ),
                    ),
            )
            .child(
                Button::new("sync-retry")
                    .label("Retry")
                    .on_click(cx.listener(|this, _, window, cx| this.start_sync(window, cx))),
            )
            .child(
                Button::new("sync-error-close")
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip("Dismiss")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_error = None;
                        cx.notify();
                    })),
            )
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.selected_url(cx) else {
            return;
        };
        cx.open_url(&url);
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
            // ⌘-click opens the issue in the browser.
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.select(ix, cx);
                this.focus(FocusTarget::List, window, cx);
                if ev.modifiers().platform {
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
            .context_menu({
                let list_focus = self.list_focus.clone();
                move |menu, _, _| {
                    menu.action_context(list_focus.clone())
                        .menu_with_icon(
                            "Open in Browser",
                            IconName::ExternalLink,
                            Box::new(OpenSelected),
                        )
                        .menu_with_icon("Copy URL", IconName::Copy, Box::new(CopyUrl))
                        .menu("Copy Issue Key", Box::new(CopyIssueKey))
                        .separator()
                        .menu_with_icon("Settings…", IconName::Settings, Box::new(OpenSettings))
                }
            })
            .into_any_element()
    }
}

impl Render for IssueViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sync_progress = self
            .syncing
            .then(|| self.render_sync_progress(cx).into_any_element());
        let sync_error = self
            .sync_error
            .clone()
            .map(|error| self.render_sync_error(error, cx).into_any_element());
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
            // ⌘Enter in the search box shows the selection in the list and
            // opens it straight away.
            .on_action(cx.listener(|this, _: &OpenFromSearch, window, cx| {
                if !this.hits.is_empty() {
                    this.focus(FocusTarget::List, window, cx);
                    this.open_selected(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                let target = this.tab_target(1, window, cx);
                this.focus(target, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPrev, window, cx| {
                let target = this.tab_target(-1, window, cx);
                this.focus(target, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToolbarLeft, window, cx| {
                if let Some(current) = this.focused_target(window, cx) {
                    this.focus(current.toolbar_step(-1), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToolbarRight, window, cx| {
                if let Some(current) = this.focused_target(window, cx) {
                    this.focus(current.toolbar_step(1), window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &SelectNext, _, cx| this.select(this.selected + 1, cx)),
            )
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
                            .relative()
                            .child(Input::new(&self.input).cleanable(true))
                            // While the list has focus, text input (including IME
                            // composition) goes to the search box.
                            .child({
                                let list_focus = self.list_focus.clone();
                                let input = self.input.clone();
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, cx| {
                                        window.handle_input(
                                            &list_focus,
                                            SearchTextInput(ElementInputHandler::new(
                                                bounds, input,
                                            )),
                                            cx,
                                        );
                                    },
                                )
                                .absolute()
                                .size_full()
                            }),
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
            .children(sync_progress)
            .children(sync_error)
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
            // The list area keeps its focus handle even while empty, so focus
            // never falls out of the window when a search returns nothing.
            .child(
                div()
                    .track_focus(&self.list_focus)
                    .key_context(LIST_CONTEXT)
                    // Issue actions act on the visible selection, so they only
                    // run while the list (or its context menu) has focus.
                    .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
                    .on_action(cx.listener(|this, _: &CopyUrl, _, cx| this.copy_url(cx)))
                    .on_action(cx.listener(|this, _: &CopyIssueKey, _, cx| this.copy_issue_key(cx)))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(count == 0, |d| {
                        let (title, detail): (SharedString, SharedString) =
                            if let Some(problem) = setup_problem.clone() {
                                ("Welcome to Backlog Issue Viewer".into(), problem)
                            } else if self.total == 0 && self.syncing {
                                (
                                    "Downloading your issues…".into(),
                                    "The first sync of a large space takes a while. Issues show up here as they arrive."
                                        .into(),
                                )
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
                            uniform_list("results", count, {
                                let hits = hits.clone();
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, window, cx| {
                                        // Includes the row's context menu.
                                        let list_focused =
                                            this.list_focus.contains_focused(window, cx);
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
                        )
                    }),
            )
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
                        "↑↓ move · Tab switch focus · ⌘⏎ / ⌘-click open · right-click menu · ⌘R sync",
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::FocusTarget::{self, *};

    #[test]
    fn thousands_separators() {
        assert_eq!(super::thousands(0), "0");
        assert_eq!(super::thousands(999), "999");
        assert_eq!(super::thousands(1000), "1,000");
        assert_eq!(super::thousands(1234567), "1,234,567");
    }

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

/// UI tests: a real window on GPUI's headless test platform, driven with key
/// presses and typed text. OS input methods are not simulated.
#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::db;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext, WindowBounds, WindowOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SPACE: &str = "example.backlog.com";

    /// A throwaway database file, deleted when dropped.
    struct TempDb(PathBuf);

    impl TempDb {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "backlog-issue-viewer-ui-test-{}-{}.sqlite3",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut conn = db::open(&path).unwrap();
            let issues: Vec<crate::backlog::Issue> = [
                (1, "PROJ-1", "Login page is slow"),
                (2, "PROJ-2", "Login button is misaligned"),
                (3, "PROJ-3", "Search results are empty"),
            ]
            .into_iter()
            .map(|(id, key, summary)| {
                serde_json::from_value(serde_json::json!({
                    "id": id, "issueKey": key, "summary": summary,
                    "updated": format!("2024-01-0{id}T00:00:00Z"),
                }))
                .unwrap()
            })
            .collect();
            db::upsert_issues(&mut conn, &issues).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    struct Ui<'a> {
        cx: &'a mut TestAppContext,
        window: AnyWindowHandle,
        view: Entity<IssueViewer>,
        _db: TempDb,
    }

    impl<'a> Ui<'a> {
        fn open(cx: &'a mut TestAppContext) -> Self {
            let db = TempDb::new();
            let db_path = db.0.clone();
            let (window, view) = cx.update(|cx| {
                gpui_kit::init(cx);
                bind_keys(cx);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1040.), px(720.)),
                        cx,
                    ))),
                    ..Default::default()
                };
                let (window, view) = gpui_kit::open_window(options, cx, |window, cx| {
                    let config = Ok(Config {
                        space: SPACE.into(),
                        api_key: "test".into(),
                    });
                    cx.new(|cx| {
                        IssueViewer::with_config(
                            config,
                            db_path,
                            Some(ThemeMode::Light),
                            window,
                            cx,
                        )
                    })
                })
                .unwrap();
                (window, view)
            });
            let mut ui = Self {
                cx,
                window,
                view,
                _db: db,
            };
            ui.settle();
            ui
        }

        /// Finish background searches and render the result.
        fn settle(&mut self) {
            self.cx.run_until_parked();
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }

        fn press(&mut self, key: &str) {
            self.cx
                .update_window(self.window, |_, window, cx| window.press(key, cx))
                .unwrap();
            self.settle();
        }

        fn type_text(&mut self, text: &str) {
            self.cx
                .update_window(self.window, |_, window, cx| window.input(text, cx))
                .unwrap();
            self.settle();
        }

        fn focused(&mut self) -> Option<FocusTarget> {
            let view = self.view.clone();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    view.read(cx).focused_target(window, cx)
                })
                .unwrap()
        }

        fn query(&mut self) -> String {
            self.cx.read(|cx| self.view.read(cx).query(cx))
        }

        fn selected(&mut self) -> usize {
            self.cx.read(|cx| self.view.read(cx).selected)
        }

        fn hit_count(&mut self) -> usize {
            self.cx.read(|cx| self.view.read(cx).hits.len())
        }

        fn selected_url(&mut self) -> String {
            self.cx.read(|cx| {
                let view = self.view.read(cx);
                format!(
                    "https://{SPACE}/view/{}",
                    view.hits[view.selected].issue_key
                )
            })
        }

        fn clipboard(&mut self) -> Option<String> {
            self.cx.read_from_clipboard().and_then(|item| item.text())
        }
    }

    #[gpui_kit::test]
    fn arrows_move_between_search_and_list(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        assert_eq!(ui.hit_count(), 3);
        assert_eq!(ui.focused(), Some(FocusTarget::Search));

        ui.press("down");
        assert_eq!(ui.focused(), Some(FocusTarget::List));
        assert_eq!(ui.selected(), 0);
        ui.press("down");
        assert_eq!(ui.selected(), 1);
        ui.press("up");
        assert_eq!(ui.selected(), 0);
        assert_eq!(ui.focused(), Some(FocusTarget::List));

        ui.press("up");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));
    }

    #[gpui_kit::test]
    fn tab_and_arrows_reach_every_toolbar_button(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        for expected in [
            FocusTarget::Sync,
            FocusTarget::Theme,
            FocusTarget::Settings,
            FocusTarget::List,
            FocusTarget::Search,
        ] {
            ui.press("tab");
            assert_eq!(ui.focused(), Some(expected));
        }
        ui.press("shift-tab");
        assert_eq!(ui.focused(), Some(FocusTarget::List));
        ui.press("escape");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));

        ui.press("tab");
        ui.press("right");
        assert_eq!(ui.focused(), Some(FocusTarget::Theme));
        ui.press("left");
        assert_eq!(ui.focused(), Some(FocusTarget::Sync));
        ui.press("down");
        assert_eq!(ui.focused(), Some(FocusTarget::List));
    }

    #[gpui_kit::test]
    fn enter_in_search_shows_the_selection_before_opening(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        // Leave a selection on the second row, then go back to typing.
        ui.press("down");
        ui.press("down");
        ui.press("escape");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));

        ui.press("enter");
        assert_eq!(ui.cx.opened_url(), None);
        assert_eq!(ui.focused(), Some(FocusTarget::List));
        assert_eq!(ui.selected(), 1);

        ui.press("enter");
        let url = ui.selected_url();
        assert_eq!(ui.cx.opened_url(), Some(url));
    }

    #[gpui_kit::test]
    fn cmd_enter_opens_from_search_and_list(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        ui.press("down");
        ui.press("down");
        ui.press("escape");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));

        // From the search box: opens the selected issue and shows it.
        ui.press("cmd-enter");
        let url = ui.selected_url();
        assert_eq!(ui.cx.opened_url(), Some(url));
        assert_eq!(ui.focused(), Some(FocusTarget::List));
        assert_eq!(ui.selected(), 1);

        // From the list.
        ui.press("up");
        ui.press("cmd-enter");
        let url = ui.selected_url();
        assert_eq!(ui.cx.opened_url(), Some(url));
    }

    #[gpui_kit::test]
    fn sync_shows_progress_waits_and_failures(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        let send = |ui: &mut Ui, msg: SyncMsg| {
            ui.view.update(ui.cx, |this, cx| {
                this.syncing = true;
                this.on_sync_msg(msg, cx)
            });
            ui.settle();
        };
        send(
            &mut ui,
            SyncMsg::Progress {
                fetched: 1200,
                total: Some(15000),
            },
        );
        ui.view.read_with(ui.cx, |this, _| {
            assert_eq!(this.sync_progress, (1200, Some(15000)));
            assert_eq!(this.sync_wait, None);
        });

        send(&mut ui, SyncMsg::Waiting { seconds: 42 });
        ui.view
            .read_with(ui.cx, |this, _| assert_eq!(this.sync_wait, Some(42)));

        // Progress after the wait clears it.
        send(
            &mut ui,
            SyncMsg::Progress {
                fetched: 1300,
                total: Some(15000),
            },
        );
        ui.view
            .read_with(ui.cx, |this, _| assert_eq!(this.sync_wait, None));

        // Stop: the flag is set and the label says so until the sync ends.
        ui.view.update(ui.cx, |this, cx| this.stop_sync(cx));
        ui.settle();
        ui.view.read_with(ui.cx, |this, _| {
            assert!(this.sync_stop.load(Ordering::Relaxed))
        });
        send(
            &mut ui,
            SyncMsg::Done(Ok(sync::Outcome {
                fetched: 1300,
                stopped: true,
            })),
        );
        ui.view.read_with(ui.cx, |this, _| {
            assert!(!this.syncing);
            assert_eq!(this.sync_error, None);
            assert!(
                this.sync_status
                    .starts_with("Sync stopped after 1,300 issues")
            );
        });

        send(&mut ui, SyncMsg::Done(Err("rate limited".into())));
        ui.view.read_with(ui.cx, |this, _| {
            assert!(!this.syncing);
            assert_eq!(this.sync_error.as_deref(), Some("rate limited"));
        });

        // Dismissing the error hides it.
        ui.view.update(ui.cx, |this, cx| {
            this.sync_error = None;
            cx.notify();
        });
        ui.settle();
        ui.view
            .read_with(ui.cx, |this, _| assert_eq!(this.sync_error, None));
    }

    #[gpui_kit::test]
    fn issues_arriving_during_sync_keep_the_selection(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        ui.press("down");
        ui.press("down");
        let url = ui.selected_url();
        ui.view.update(ui.cx, |this, cx| {
            this.syncing = true;
            this.on_sync_msg(
                SyncMsg::Progress {
                    fetched: 100,
                    total: Some(500),
                },
                cx,
            )
        });
        ui.settle();
        assert_eq!(ui.selected_url(), url);
        assert_eq!(ui.focused(), Some(FocusTarget::List));
    }

    #[gpui_kit::test]
    fn copy_shortcut_only_acts_on_a_visible_selection(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        ui.press("cmd-shift-c");
        assert_eq!(ui.clipboard(), None);

        ui.press("down");
        ui.press("cmd-shift-c");
        let url = ui.selected_url();
        assert_eq!(ui.clipboard(), Some(url));
    }

    #[gpui_kit::test]
    fn typing_in_the_list_continues_the_query_at_the_end(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        ui.type_text("login");
        assert_eq!(ui.hit_count(), 2);
        // Put the caret at the start, as if the user had clicked there.
        let input = ui.cx.read(|cx| ui.view.read(cx).input.clone());
        ui.cx
            .update(|cx| input.update(cx, |input, cx| input.set_selected_range(0..0, cx)));

        ui.press("down");
        assert_eq!(ui.focused(), Some(FocusTarget::List));
        ui.type_text(" b");
        assert_eq!(ui.query(), "login b");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));
        assert_eq!(ui.hit_count(), 1);
    }

    #[gpui_kit::test]
    fn keyboard_still_works_after_the_results_disappear(cx: &mut TestAppContext) {
        let mut ui = Ui::open(cx);
        ui.press("down");
        assert_eq!(ui.focused(), Some(FocusTarget::List));

        // A search that matches nothing while the list has focus, e.g. after a
        // sync or a space change re-ran it.
        let view = ui.view.clone();
        ui.cx
            .update_window(ui.window, |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.input
                        .update(cx, |input, cx| input.set_value("no such issue", window, cx));
                    this.search(cx);
                })
            })
            .unwrap();
        ui.settle();
        assert_eq!(ui.hit_count(), 0);
        assert_eq!(ui.focused(), Some(FocusTarget::List));

        ui.press("escape");
        assert_eq!(ui.focused(), Some(FocusTarget::Search));
        // The empty list is skipped by Tab.
        ui.press("shift-tab");
        assert_eq!(ui.focused(), Some(FocusTarget::Settings));
    }

    #[gpui_kit::test]
    fn tab_with_nothing_focused_starts_at_search(cx: &mut TestAppContext) {
        let ui = Ui::open(cx);
        let view = ui.view.clone();
        let target = ui
            .cx
            .update_window(ui.window, |_, window, cx| {
                window.blur(cx);
                view.read(cx).tab_target(1, window, cx)
            })
            .unwrap();
        assert_eq!(target, FocusTarget::Search);
    }
}
