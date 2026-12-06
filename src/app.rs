//! The GPUI window: search box, virtualized result list, status bar.

use crate::config::{self, Config};
use crate::db::{self, Hit};
use crate::sync::{self, SyncMsg};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, Entity, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Task, UniformListScrollHandle,
    Window, WindowBounds, WindowOptions, actions, div, hsla, prelude::FluentBuilder as _, px,
    size, uniform_list,
};
use std::path::PathBuf;
use std::sync::Arc;

actions!(issue_viewer, [SelectPrev, SelectNext, OpenSelected, SyncNow, Quit]);

const CONTEXT: &str = "IssueViewer";
const ROW_HEIGHT: f32 = 58.;

pub fn run() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            // Bound after the component defaults so that, inside the search
            // box, up/down move the selection instead of the caret.
            for ctx in [CONTEXT, "Input"] {
                cx.bind_keys([
                    KeyBinding::new("up", SelectPrev, Some(ctx)),
                    KeyBinding::new("down", SelectNext, Some(ctx)),
                    KeyBinding::new("ctrl-p", SelectPrev, Some(ctx)),
                    KeyBinding::new("ctrl-n", SelectNext, Some(ctx)),
                ]);
            }
            cx.bind_keys([
                KeyBinding::new("enter", OpenSelected, Some(CONTEXT)),
                KeyBinding::new("cmd-r", SyncNow, None),
                KeyBinding::new("ctrl-r", SyncNow, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1040.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| IssueViewer::new(window, cx))
            })
            .expect("failed to open window");
            cx.activate(true);
        });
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

    total: usize,
    syncing: bool,
    sync_status: SharedString,
    _sync_task: Option<Task<()>>,
}

impl IssueViewer {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search issues (key, summary, description, attachment names)…")
        });
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => this.search(cx),
            InputEvent::PressEnter { .. } => this.open_selected(cx),
            _ => {}
        })
        .detach();
        input.update(cx, |state, cx| state.focus(window, cx));

        let db_path = std::env::var_os("BACKLOG_VIEWER_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|| config::data_dir().join("issues.sqlite3"));
        let config = Config::load().map_err(|e| e.to_string());
        let mut this = Self {
            input,
            sync_status: match &config {
                Ok(c) => format!("Space: {}", c.space).into(),
                Err(e) => e.clone().into(),
            },
            config,
            db_path,
            hits: Arc::new(Vec::new()),
            truncated: false,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            search_task: Task::ready(()),
            search_generation: 0,
            total: 0,
            syncing: false,
            _sync_task: None,
        };
        this.search(cx);
        this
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

    fn start_sync(&mut self, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        let config = match &self.config {
            Ok(c) => c.clone(),
            Err(e) => {
                self.sync_status = e.clone().into();
                cx.notify();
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
                                this.sync_status = format!("Syncing… {fetched} issues fetched").into();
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

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        self.selected = ix.min(self.hits.len() - 1);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(hit), Ok(config)) = (self.hits.get(self.selected), &self.config) else {
            return;
        };
        let url = config.issue_url(&hit.issue_key);
        if let Err(e) = open::that_detached(&url) {
            self.sync_status = format!("Could not open {url}: {e}").into();
            cx.notify();
        }
    }

    fn render_row(&self, ix: usize, hit: &Hit, cx: &mut Context<Self>) -> AnyElement {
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
            .when(selected, |d| d.bg(theme.list_active))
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
                            .when(!hit.issue_type.is_empty(), |d| d.child(hit.issue_type.clone()))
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
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                this.select(ix, cx);
                if ev.click_count() >= 2 {
                    this.open_selected(cx);
                }
            }))
            .into_any_element()
    }
}

impl Render for IssueViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let hits = self.hits.clone();
        let count = hits.len();
        let has_query = !self.query(cx).trim().is_empty();

        let summary_line = if self.total == 0 {
            "No issues indexed yet — press Sync (⌘R) to fetch from Backlog.".to_string()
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
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| {
                this.select(this.selected.saturating_sub(1), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select(this.selected + 1, cx)))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
            .on_action(cx.listener(|this, _: &SyncNow, _, cx| this.start_sync(cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().child(Input::new(&self.input).cleanable(true)))
                    .child(
                        Button::new("sync")
                            .primary()
                            .label(if self.syncing { "Syncing" } else { "Sync" })
                            .loading(self.syncing)
                            .on_click(cx.listener(|this, _, _, cx| this.start_sync(cx))),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    uniform_list("results", count, {
                        let hits = hits.clone();
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|ix| this.render_row(ix, &hits[ix], cx))
                                .collect::<Vec<_>>()
                        })
                    })
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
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
                    .child("↑↓ select · ⏎ open · ⌘R sync"),
            )
    }
}
