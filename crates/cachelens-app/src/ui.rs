use super::{ActiveTab, CacheLensApp, FocusTarget, ProxyStatus};
use cachelens_core::{lookup_pricing_status, CacheMissRecord, TurnRecord};
use gpui::{
    div, prelude::*, px, relative, rgb, uniform_list, ClipboardItem, Context, Div, FontWeight,
    KeyDownEvent, Modifiers, MouseButton, ScrollStrategy, Window, WindowControlArea,
};

const CANVAS: u32 = 0x111316;
const PANEL: u32 = 0x17191D;
const SURFACE: u32 = 0x1D2026;
const HOVER: u32 = 0x22262C;
const ACTIVE: u32 = 0x233349;
const RULE: u32 = 0x30353E;
const INK: u32 = 0xF0F3F6;
const SECONDARY: u32 = 0xB6BFCA;
const MUTED: u32 = 0x949FAA;
const BLUE: u32 = 0x8AB8FF;
const HIT: u32 = 0x64E3BF;
const BUST: u32 = 0xFF8B78;
const AMBER: u32 = 0xF5BE68;
const TOOLS: u32 = 0xBAA6F9;
const HISTORY: u32 = 0x8191A6;
const CODE: u32 = 0x0D1014;
const REMOVED: u32 = 0x472929;
const ADDED: u32 = 0x173C36;

fn row() -> Div {
    div().flex().items_center()
}
fn column() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn fixed(width: f32) -> Div {
    div().w(px(width)).flex_none()
}
fn label() -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(SECONDARY))
}
fn title() -> Div {
    div()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
}
fn mono_font_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "JetBrains Mono"
    }
}

fn header_left_inset() -> f32 {
    if cfg!(target_os = "macos") {
        88.
    } else {
        16.
    }
}

fn primary_shortcut_modifier(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control && !modifiers.alt
    } else {
        modifiers.control && !modifiers.platform && !modifiers.alt
    }
}

fn proxy_env_assignment(key: &str, bind_addr: &str, path: &str, windows_shell: bool) -> String {
    if windows_shell {
        format!("$env:{key}=\"http://{bind_addr}{path}\"")
    } else {
        format!("{key}=http://{bind_addr}{path}")
    }
}

fn mono() -> Div {
    div()
        .font_family(mono_font_family())
        .text_size(px(12.))
        .line_height(px(18.))
        .font_weight(FontWeight::NORMAL)
}
fn number(width: f32) -> Div {
    mono().w(px(width)).flex_none().text_right()
}
fn action(focused: bool) -> Div {
    row()
        .h(px(32.))
        .flex_none()
        .px(px(8.))
        .rounded(px(6.))
        .border_2()
        .border_color(rgb(if focused { BLUE } else { PANEL }))
        .cursor_pointer()
        .text_color(rgb(SECONDARY))
        .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(INK)))
}

fn visible_focus_targets(
    collapsed: bool,
    show_sessions: bool,
    has_session: bool,
) -> Vec<FocusTarget> {
    let mut targets = Vec::new();
    if collapsed {
        targets.push(FocusTarget::SessionsToggle);
    }
    if !(collapsed && show_sessions) {
        targets.push(FocusTarget::TabTurns);
        targets.push(FocusTarget::TabDiffs);
        targets.push(FocusTarget::TabWhatIf);
    }
    if !collapsed || show_sessions {
        targets.push(FocusTarget::ConnectionSettings);
        targets.push(FocusTarget::SyncAntigravity);
        targets.push(FocusTarget::LoadDemo);
        if has_session {
            targets.push(FocusTarget::ExportReport);
            targets.push(FocusTarget::DeleteSession);
        }
    }
    targets
}

fn step_focus(
    current: Option<FocusTarget>,
    targets: &[FocusTarget],
    reverse: bool,
) -> Option<FocusTarget> {
    if targets.is_empty() {
        return None;
    }
    match current.and_then(|cur| targets.iter().position(|t| *t == cur)) {
        Some(idx) => {
            let next = if reverse {
                (idx + targets.len() - 1) % targets.len()
            } else {
                (idx + 1) % targets.len()
            };
            Some(targets[next])
        }
        None => Some(if reverse {
            targets[targets.len() - 1]
        } else {
            targets[0]
        }),
    }
}
fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut output = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            output.push(',');
        }
        output.push(d);
    }
    output
}
fn turn_count(n: usize) -> String {
    if n == 1 {
        "1 turn".into()
    } else {
        format!("{n} turns")
    }
}

fn change_summary(m: &CacheMissRecord) -> &str {
    // The diff already shows both tool names. Keep the index in the heading,
    // including for sessions saved before this UI change.
    if m.cause_kind == "tools_reordered"
        && !m.before_snippet.is_empty()
        && !m.after_snippet.is_empty()
    {
        if let Some((heading, _)) = m.summary.split_once(": expected '") {
            return heading;
        }
    }
    &m.summary
}

fn change_label(m: &CacheMissRecord, compact: bool) -> String {
    if compact {
        format!("Turn {:02} · {}", m.turn_index, cause(m))
    } else {
        change_summary(m).to_owned()
    }
}

fn impact(m: &CacheMissRecord) -> String {
    format!(
        "≈{} tokens  ·  ≈${:.4}",
        count(m.wasted_tokens),
        m.wasted_usd
    )
}
fn cause(m: &CacheMissRecord) -> &'static str {
    match m.cause_kind.as_str() {
        "tools_reordered" => "Tools reordered",
        "tool_schema_mutated" => "Schema changed",
        "tool_count_changed" => "Tool count changed",
        "system_block_changed" => "System changed",
        "history_mutated" => "History changed",
        "model_switched" => "Model switched",
        "cache_dropped" => "Cache dropped",
        _ => "Prefix changed",
    }
}

#[derive(Clone, Copy)]
struct TurnColumns {
    compact: bool,
    turn: f32,
    read: f32,
    tokens: f32,
    ratio: f32,
    cost: f32,
}

impl TurnColumns {
    fn new(table_width: f32, compact: bool) -> Self {
        // Reserve space for a dated model ID even at the sidebar breakpoints.
        let narrow = table_width < 724. + if compact { 0. } else { 208. };
        let (turn, read, tokens, ratio) = if narrow {
            (40., 72., 84., 100.)
        } else {
            (52., 88., 104., 124.)
        };
        let fixed = 40. + turn + 156. + read + ratio + if compact { 0. } else { 2. * tokens };
        Self {
            compact,
            turn,
            read,
            tokens,
            ratio,
            cost: (table_width - fixed - 180.).clamp(92., 134.),
        }
    }
}

impl CacheLensApp {
    fn miss_index(&self, turn: u32) -> Option<usize> {
        self.misses
            .binary_search_by_key(&turn, |m| m.turn_index)
            .ok()
    }

    fn open_diff(&mut self, turn: u32, cx: &mut Context<Self>) {
        if let Some(i) = self.miss_index(turn) {
            self.select_turn(turn, cx);
            self.active_tab = ActiveTab::Diffs;
            self.diff_scroll.scroll_to_top_of_item(i);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if primary_shortcut_modifier(key.modifiers) {
            if key.modifiers.shift {
                return;
            }
            match key.key.as_str() {
                "w" => window.remove_window(),
                "q" => cx.quit(),
                "1" => {
                    self.active_tab = ActiveTab::Overview;
                    self.show_sessions = false;
                    self.keyboard_focus = None;
                    cx.notify();
                }
                "2" => {
                    self.active_tab = ActiveTab::Diffs;
                    self.show_sessions = false;
                    self.keyboard_focus = None;
                    cx.notify();
                }
                "3" => {
                    self.active_tab = ActiveTab::WhatIf;
                    self.show_sessions = false;
                    self.keyboard_focus = None;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if key.modifiers.alt || key.modifiers.control || key.modifiers.platform {
            return;
        }
        if key.key == "tab" {
            let collapsed = window.viewport_size().width < px(900.);
            let targets = visible_focus_targets(
                collapsed,
                self.show_sessions,
                self.selected_session_id.is_some(),
            );
            self.keyboard_focus = step_focus(self.keyboard_focus, &targets, key.modifiers.shift);
            cx.notify();
            return;
        }
        if key.modifiers.shift {
            return;
        }
        match key.key.as_str() {
            "escape" if self.confirm_delete => self.confirm_delete = false,
            "escape" if self.keyboard_focus.is_some() => self.keyboard_focus = None,
            "escape" if self.show_export => self.show_export = false,
            "escape" if self.show_connection => self.show_connection = false,
            "escape" if self.show_sessions => self.show_sessions = false,
            "escape" => self.active_tab = ActiveTab::Overview,
            " " | "space" | "enter" | "return" if self.keyboard_focus.is_some() => {
                if let Some(target) = self.keyboard_focus {
                    self.activate_focus_target(target, cx);
                }
                return;
            }
            _ if self.show_sessions => return,
            "left" | "right" => {
                let tabs = [ActiveTab::Overview, ActiveTab::Diffs, ActiveTab::WhatIf];
                let i = tabs.iter().position(|t| *t == self.active_tab).unwrap();
                self.active_tab = tabs[(i + if key.key == "right" { 1 } else { 2 }) % 3];
            }
            _ if self.active_tab != ActiveTab::Overview => return,
            "up" | "down" => {
                let Some(i) = self
                    .turns
                    .iter()
                    .position(|t| Some(t.turn_index) == self.selected_turn_index)
                else {
                    return;
                };
                let next = if key.key == "up" {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(self.turns.len() - 1)
                };
                self.select_turn(self.turns[next].turn_index, cx);
                self.turn_scroll
                    .scroll_to_item(next, ScrollStrategy::Nearest);
            }
            "enter" | "return" => {
                if let Some(t) = self.selected_turn_index {
                    self.open_diff(t, cx)
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn activate_focus_target(&mut self, target: FocusTarget, cx: &mut Context<Self>) {
        match target {
            FocusTarget::SessionsToggle => {
                self.show_sessions = !self.show_sessions;
                cx.notify();
            }
            FocusTarget::TabTurns => {
                self.active_tab = ActiveTab::Overview;
                cx.notify();
            }
            FocusTarget::TabDiffs => {
                self.active_tab = ActiveTab::Diffs;
                cx.notify();
            }
            FocusTarget::TabWhatIf => {
                self.active_tab = ActiveTab::WhatIf;
                cx.notify();
            }
            FocusTarget::ConnectionSettings => {
                self.show_connection = !self.show_connection;
                self.show_export = false;
                self.confirm_delete = false;
                self.status_notice = None;
                cx.notify();
            }
            FocusTarget::SyncAntigravity => self.sync_antigravity(cx),
            FocusTarget::LoadDemo => self.load_demo_session(cx),
            FocusTarget::ExportReport => {
                self.show_export = !self.show_export;
                self.show_connection = false;
                self.confirm_delete = false;
                self.status_notice = None;
                cx.notify();
            }
            FocusTarget::DeleteSession => {
                if self.confirm_delete {
                    self.delete_selected_session(cx);
                } else {
                    self.confirm_delete = true;
                    cx.notify();
                }
            }
        }
    }

    fn header(&self, width: f32, collapsed: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, color) = match self.proxy_status.lock().as_deref() {
            Ok(ProxyStatus::Listening(addr)) => (format!("Listening   {addr}"), HIT),
            Ok(ProxyStatus::ExternalOnly(reason)) => (reason.clone(), MUTED),
            _ => ("Starting proxy…".into(), AMBER),
        };
        row()
            .h(px(44.))
            .flex_none()
            .border_b_1()
            .border_color(rgb(RULE))
            .child(
                row()
                    .w(px(width))
                    .flex_none()
                    .h_full()
                    .pl(px(header_left_inset()))
                    .bg(rgb(PANEL))
                    .border_r_1()
                    .border_color(rgb(RULE))
                    .when(!collapsed, |el| el.child(title().child("CacheLens")))
                    .when(collapsed, |el| {
                        el.child(
                            action(self.keyboard_focus == Some(FocusTarget::SessionsToggle))
                                .id("toggle-sessions")
                                .child(if self.show_sessions {
                                    "Back"
                                } else {
                                    "Sessions"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.keyboard_focus = None;
                                    app.show_sessions = !app.show_sessions;
                                    cx.notify()
                                })),
                        )
                    }),
            )
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(20.))
                    .gap(px(12.))
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        if ev.click_count == 2 {
                            window.zoom_window()
                        } else {
                            window.start_window_move()
                        }
                    })
                    .child(
                        title().min_w_0().truncate().text_ellipsis_middle().child(
                            self.selected_session_id
                                .clone()
                                .unwrap_or_else(|| "No session".into()),
                        ),
                    )
                    .child(label().flex_none().child(turn_count(self.turns.len())))
                    .child(div().flex_1())
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(color)))
                    .child(label().max_w(relative(0.45)).truncate().child(status)),
            )
    }

    fn sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        column()
            .w(px(width))
            .flex_none()
            .h_full()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(RULE))
            .child(
                row()
                    .h(px(48.))
                    .px(px(16.))
                    .flex_none()
                    .justify_between()
                    .text_color(rgb(SECONDARY))
                    .child("Sessions")
                    .child(mono().child(self.sessions.len().to_string())),
            )
            .child(
                column()
                    .id("sessions")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .gap(px(4.))
                    .children(self.sessions.iter().map(|sess| {
                        let selected = self.selected_session_id.as_ref() == Some(&sess.id);
                        let id = sess.id.clone();
                        column()
                            .id(format!("session-{id}"))
                            .flex_none()
                            .rounded(px(6.))
                            .h(px(52.))
                            .px(px(10.))
                            .justify_center()
                            .cursor_pointer()
                            .gap(px(3.))
                            .when(selected, |el| el.bg(rgb(ACTIVE)))
                            .when(!selected, |el| el.hover(|s| s.bg(rgb(HOVER))))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(id.clone()),
                            )
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(4.))
                                    .child(label().min_w_0().truncate().child(format!(
                                        "{} · {}",
                                        turn_count(sess.total_turns as usize),
                                        sess.provider
                                    )))
                                    .child(
                                        mono()
                                            .flex_none()
                                            .child(format!("${:.4}", sess.total_cost_usd)),
                                    ),
                            )
                            .on_click(
                                cx.listener(move |app, _, _, cx| {
                                    app.select_session(id.clone(), cx)
                                }),
                            )
                    })),
            )
            .child(
                column()
                    .flex_none()
                    .p(px(8.))
                    .border_t_1()
                    .border_color(rgb(RULE))
                    .when_some(self.status_notice.clone(), |el, n| {
                        el.child(label().px(px(8.)).child(n))
                    })
                    .child(
                        action(self.keyboard_focus == Some(FocusTarget::ConnectionSettings))
                            .id("connect")
                            .child(if self.show_connection {
                                "Hide connection settings"
                            } else {
                                "Connection settings"
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.keyboard_focus = None;
                                app.confirm_delete = false;
                                app.show_export = false;
                                app.show_connection = !app.show_connection;
                                app.status_notice = None;
                                cx.notify()
                            })),
                    )
                    .when(self.show_connection, |el| {
                        let custom_url = self.custom_upstream.clone();
                        el.child(
                            column()
                                .bg(rgb(SURFACE))
                                .rounded(px(6.))
                                .p(px(4.))
                                .child(mono().px(px(8.)).truncate().child(self.bind_addr.clone()))
                                .children(
                                    [
                                        ("Anthropic", "ANTHROPIC_BASE_URL", ""),
                                        ("OpenAI", "OPENAI_BASE_URL", "/v1"),
                                        ("Gemini", "GEMINI_API_BASE_URL", ""),
                                        ("OpenRouter", "OPENAI_BASE_URL", "/openrouter/v1"),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(name, key, path)| {
                                            let value = proxy_env_assignment(
                                                key,
                                                &self.bind_addr,
                                                path,
                                                cfg!(target_os = "windows"),
                                            );
                                            action(false)
                                                .id(name)
                                                .child(format!("Copy {name} config"))
                                                .on_click(cx.listener(move |app, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(value.clone()),
                                                    );
                                                    app.status_notice =
                                                        Some(format!("{name} config copied"));
                                                    cx.notify()
                                                }))
                                        },
                                    ),
                                )
                                .when_some(custom_url, |el, url| {
                                    let value = proxy_env_assignment(
                                        "OPENAI_BASE_URL",
                                        &self.bind_addr,
                                        "/custom/v1",
                                        cfg!(target_os = "windows"),
                                    );
                                    el.child(
                                        action(false)
                                            .id("Custom")
                                            .child("Copy Custom config")
                                            .on_click(cx.listener(move |app, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    value.clone(),
                                                ));
                                                app.status_notice =
                                                    Some("Custom config copied".into());
                                                cx.notify()
                                            })),
                                    )
                                    .child(
                                        label()
                                            .px(px(8.))
                                            .text_color(rgb(MUTED))
                                            .truncate()
                                            .child(format!("→ {url}")),
                                    )
                                }),
                        )
                    })
                    .child(
                        action(self.keyboard_focus == Some(FocusTarget::SyncAntigravity))
                            .id("sync-antigravity")
                            .child("Sync Antigravity")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.keyboard_focus = None;
                                app.sync_antigravity(cx)
                            })),
                    )
                    .child(
                        action(self.keyboard_focus == Some(FocusTarget::LoadDemo))
                            .id("demo")
                            .child("Load demo")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.keyboard_focus = None;
                                app.load_demo_session(cx)
                            })),
                    )
                    .when(self.selected_session_id.is_some(), |el| {
                        el.child(
                            action(self.keyboard_focus == Some(FocusTarget::ExportReport))
                                .id("export-report")
                                .child(if self.show_export {
                                    "Hide export"
                                } else {
                                    "Export report"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.keyboard_focus = None;
                                    app.confirm_delete = false;
                                    app.show_connection = false;
                                    app.show_export = !app.show_export;
                                    app.status_notice = None;
                                    cx.notify()
                                })),
                        )
                        .when(self.show_export, |el| {
                            el.child(
                                column()
                                    .bg(rgb(SURFACE))
                                    .rounded(px(6.))
                                    .p(px(4.))
                                    .child(
                                        action(false)
                                            .id("export-copy-md")
                                            .child("Copy Markdown")
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.copy_export_report(false, cx)
                                            })),
                                    )
                                    .child(
                                        action(false)
                                            .id("export-copy-json")
                                            .child("Copy JSON")
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.copy_export_report(true, cx)
                                            })),
                                    )
                                    .child(
                                        action(false)
                                            .id("export-save-md")
                                            .child("Save Markdown file")
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.save_export_report(false, cx)
                                            })),
                                    )
                                    .child(
                                        action(false)
                                            .id("export-save-json")
                                            .child("Save JSON file")
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.save_export_report(true, cx)
                                            })),
                                    ),
                            )
                        })
                    })
                    .when(self.selected_session_id.is_some(), |el| {
                        let focused = self.keyboard_focus == Some(FocusTarget::DeleteSession);
                        let confirming = self.confirm_delete;
                        el.child(
                            action(focused)
                                .id("delete-session")
                                .text_color(rgb(if confirming { BUST } else { SECONDARY }))
                                .child(if confirming {
                                    "Confirm delete"
                                } else {
                                    "Delete session"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.keyboard_focus = None;
                                    if app.confirm_delete {
                                        app.delete_selected_session(cx);
                                    } else {
                                        app.confirm_delete = true;
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
    }

    fn telemetry(&self) -> Div {
        let (total, read, saved, waste) = self.session_totals();
        let values = [
            ("Session cost", format!("${total:.4}"), INK),
            (
                "Cache read",
                read.map_or_else(|| "—".into(), |p| format!("{p:.1}%")),
                if read.unwrap_or_default() > 0. {
                    HIT
                } else {
                    INK
                },
            ),
            ("Read savings", format!("${saved:.4}"), INK),
            (
                "Est. miss cost",
                format!("${waste:.4}"),
                if self.misses.is_empty() { INK } else { BUST },
            ),
        ];
        div()
            .grid()
            .grid_cols(4)
            .h(px(72.))
            .flex_none()
            .items_center()
            .border_b_1()
            .border_color(rgb(RULE))
            .children(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, value, color))| {
                        column()
                            .pl(px(20.))
                            .pr(px(12.))
                            .gap(px(3.))
                            .when(i > 0, |el| el.border_l_1().border_color(rgb(RULE)))
                            .child(label().child(name))
                            .child(
                                mono()
                                    .text_size(px(20.))
                                    .line_height(px(24.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(color))
                                    .truncate()
                                    .child(value),
                            )
                    }),
            )
    }

    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let tabs = [
            (
                ActiveTab::Overview,
                FocusTarget::TabTurns,
                "Turns".to_string(),
            ),
            (
                ActiveTab::Diffs,
                FocusTarget::TabDiffs,
                format!("Diffs  {}", self.misses.len()),
            ),
            (ActiveTab::WhatIf, FocusTarget::TabWhatIf, "What-if".into()),
        ];
        row()
            .h(px(36.))
            .flex_none()
            .gap(px(28.))
            .px(px(20.))
            .border_b_1()
            .border_color(rgb(RULE))
            .children(
                tabs.into_iter()
                    .enumerate()
                    .map(|(i, (tab, target, name))| {
                        let focused = self.keyboard_focus == Some(target);
                        row()
                            .id(("tab", i))
                            .h_full()
                            .cursor_pointer()
                            .border_b_2()
                            .border_color(rgb(CANVAS))
                            .text_color(rgb(SECONDARY))
                            .when(self.active_tab == tab, |el| {
                                el.border_color(rgb(BLUE))
                                    .text_color(rgb(INK))
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(focused, |el| {
                                el.border_2().border_color(rgb(BLUE)).rounded(px(4.))
                            })
                            .hover(|s| s.text_color(rgb(INK)))
                            .child(name)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.keyboard_focus = None;
                                app.active_tab = tab;
                                cx.notify()
                            }))
                    }),
            )
    }

    fn turn_row(
        &self,
        t: &TurnRecord,
        columns: TurnColumns,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let turn = t.turn_index;
        let selected = Some(turn) == self.selected_turn_index;
        let miss = self.miss_index(turn).map(|i| &self.misses[i]);
        let read = t.usage.cache_read_tokens;
        let (name, color) = match miss {
            Some(m) => (format!("{}  →", cause(m)), BUST),
            None if read > 0 => ("Reused".into(), HIT),
            None if self
                .turns
                .first()
                .is_some_and(|first| first.turn_index == turn) =>
            {
                ("First request".into(), SECONDARY)
            }
            None => ("No read".into(), SECONDARY),
        };
        let share = t.cost.cache_hit_ratio.clamp(0., 1.);
        row()
            .id(("turn", turn))
            .w_full()
            .h(px(36.))
            .flex_none()
            .pl(px(18.))
            .pr(px(20.))
            .cursor_pointer()
            .border_l_2()
            .border_color(rgb(CANVAS))
            .when(selected, |el| el.bg(rgb(ACTIVE)).border_color(rgb(BLUE)))
            .when(!selected, |el| el.hover(|s| s.bg(rgb(HOVER))))
            .on_click(cx.listener(move |app, _, _, cx| app.select_turn(turn, cx)))
            .child(
                mono()
                    .w(px(columns.turn))
                    .flex_none()
                    .text_color(rgb(if selected { BLUE } else { SECONDARY }))
                    .child(format!("{turn:02}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr(px(12.))
                    .truncate()
                    .child(t.model.clone()),
            )
            .child(
                fixed(156.)
                    .text_color(rgb(color))
                    .truncate()
                    .child(name)
                    .id(("cause", turn))
                    .when(miss.is_some(), |el| {
                        el.hover(|s| s.underline())
                            .on_click(cx.listener(move |app, _, _, cx| {
                                cx.stop_propagation();
                                app.open_diff(turn, cx)
                            }))
                    }),
            )
            .child(number(columns.read).child(count(read)))
            .when(!columns.compact, |el| {
                el.child(number(columns.tokens).child(count(t.usage.cache_write_tokens)))
                    .child(number(columns.tokens).child(count(t.usage.input_tokens)))
            })
            .child(
                row()
                    .w(px(columns.ratio))
                    .pl(px(12.))
                    .flex_none()
                    .justify_between()
                    .child(meter(columns.ratio - 76., share as f32, HIT))
                    .child(
                        mono()
                            .text_color(rgb(if read > 0 { HIT } else { SECONDARY }))
                            .child(if t.usage.total_prompt_tokens() == 0 {
                                "—".to_string()
                            } else {
                                format!("{:.1}%", share * 100.)
                            }),
                    ),
            )
            .child(
                number(columns.cost)
                    .pl(px(12.))
                    .truncate()
                    .child(format!("${:.4}", t.cost.total_usd)),
            )
    }

    fn turns_view(&self, columns: TurnColumns, short: bool, cx: &mut Context<Self>) -> Div {
        let compact = columns.compact;
        let header = row()
            .flex_none()
            .h(px(32.))
            .px(px(20.))
            .border_b_1()
            .border_color(rgb(RULE))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(fixed(columns.turn).child("Turn"))
            .child(div().flex_1().child("Model"))
            .child(fixed(156.).child("Prefix"))
            .child(fixed(columns.read).text_right().child("Read"))
            .when(!compact, |el| {
                el.child(fixed(columns.tokens).text_right().child("Write"))
                    .child(fixed(columns.tokens).text_right().child("Input"))
            })
            .child(fixed(columns.ratio).text_right().child("Read %"))
            .child(fixed(columns.cost).text_right().child("Cost"));
        column()
            .flex_1()
            .child(
                div()
                    .id("table-x")
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .child(
                        column()
                            .min_w(px(if compact { 680. } else { 848. }))
                            .w_full()
                            .h_full()
                            .child(header)
                            .when(self.turns.is_empty(), |el| {
                                el.child(
                                    column()
                                        .flex_1()
                                        .child(label().p(px(20.)).child("No turns recorded yet.")),
                                )
                            })
                            .when(!self.turns.is_empty(), |el| {
                                el.child(
                                    uniform_list(
                                        "turns",
                                        self.turns.len(),
                                        cx.processor(
                                            move |app,
                                                  range: std::ops::Range<usize>,
                                                  _window,
                                                  cx| {
                                                range
                                                    .map(|idx| {
                                                        app.turn_row(&app.turns[idx], columns, cx)
                                                    })
                                                    .collect::<Vec<_>>()
                                            },
                                        ),
                                    )
                                    .w_full()
                                    .flex_1()
                                    .track_scroll(&self.turn_scroll),
                                )
                            }),
                    ),
            )
            .when_some(self.current_turn(), |el, t| {
                let turn = t.turn_index;
                let miss = self.miss_index(turn).map(|i| &self.misses[i]);
                let height =
                    348. + if miss.is_some() { 52. } else { 0. } + if compact { 28. } else { 0. };
                el.child(
                    column()
                        .id(("inspector", turn))
                        .flex_none()
                        .bg(rgb(PANEL))
                        .border_t_1()
                        .border_color(rgb(RULE))
                        .h(px(height))
                        .when(short, |el| el.max_h(relative(0.45)))
                        .overflow_y_scroll()
                        .when_some(miss, |el, m| {
                            el.child(
                                row()
                                    .id("view-diff")
                                    .h(px(52.))
                                    .flex_none()
                                    .px(px(20.))
                                    .gap(px(16.))
                                    .cursor_pointer()
                                    .border_b_1()
                                    .border_color(rgb(RULE))
                                    .hover(|s| s.bg(rgb(HOVER)))
                                    .child(div().w(px(3.)).h(px(18.)).bg(rgb(BUST)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(change_label(m, compact)),
                                    )
                                    .child(
                                        mono().flex_none().text_color(rgb(BUST)).child(impact(m)),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(rgb(BLUE))
                                            .child("View diff  →"),
                                    )
                                    .on_click(
                                        cx.listener(move |app, _, _, cx| app.open_diff(turn, cx)),
                                    ),
                            )
                        })
                        .child(composition(t, compact)),
                )
            })
    }

    fn diffs(&self) -> impl IntoElement {
        column()
            .id("diffs")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.diff_scroll)
            .p(px(20.))
            .gap(px(12.))
            .when(!self.recommendations.is_empty(), |el| {
                el.child(
                    column()
                        .flex_none()
                        .bg(rgb(PANEL))
                        .rounded(px(8.))
                        .p(px(12.))
                        .gap(px(8.))
                        .child(
                            row()
                                .justify_between()
                                .child(title().child("Recommended fixes"))
                                .child(
                                    label().text_color(rgb(MUTED)).child(format!(
                                        "{} suggestions",
                                        self.recommendations.len()
                                    )),
                                ),
                        )
                        .children(self.recommendations.iter().map(|rec| {
                            row()
                                .flex_none()
                                .border_t_1()
                                .border_color(rgb(RULE))
                                .pt(px(8.))
                                .gap(px(12.))
                                .items_start()
                                .child(
                                    column()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(INK))
                                                .whitespace_normal()
                                                .child(rec.title.clone()),
                                        )
                                        .child(
                                            label()
                                                .min_w_0()
                                                .whitespace_normal()
                                                .child(rec.detail.clone()),
                                        ),
                                )
                                .when(rec.estimated_savings_usd > 0.0, |el| {
                                    el.child(
                                        mono().flex_none().text_color(rgb(HIT)).child(format!(
                                            "Save ≈${:.4}",
                                            rec.estimated_savings_usd
                                        )),
                                    )
                                })
                        })),
                )
            })
            .when(self.misses.is_empty(), |el| {
                el.child(label().child("No prefix changes detected."))
            })
            .children(self.misses.iter().map(|m| {
                let before = &m.before_snippet;
                let after = &m.after_snippet;
                let (prefix, removed, added, suffix) = changed_spans(before, after);
                column()
                    .flex_none()
                    .bg(rgb(PANEL))
                    .rounded(px(8.))
                    .p(px(12.))
                    .gap(px(12.))
                    .child(
                        row()
                            .gap(px(12.))
                            .child(
                                title()
                                    .flex_none()
                                    .text_color(rgb(
                                        if self.selected_turn_index == Some(m.turn_index) {
                                            BLUE
                                        } else {
                                            INK
                                        },
                                    ))
                                    .child(format!("Turn {:02}", m.turn_index)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .child(change_summary(m).to_owned()),
                            )
                            .child(mono().flex_none().text_color(rgb(BUST)).child(impact(m))),
                    )
                    .when(!before.is_empty() || !after.is_empty(), |el| {
                        el.child(
                            row()
                                .bg(rgb(CODE))
                                .rounded(px(6.))
                                .p(px(12.))
                                .child(
                                    column()
                                        .w(px(96.))
                                        .flex_none()
                                        .gap(px(8.))
                                        .child(mono().text_color(rgb(BUST)).child("−  Before"))
                                        .child(mono().text_color(rgb(HIT)).child("+  After")),
                                )
                                .child(
                                    column()
                                        .id(("snippet", m.id as u64))
                                        .flex_1()
                                        .overflow_x_scroll()
                                        .gap(px(8.))
                                        .child(diff_line(prefix, removed, suffix, false))
                                        .child(diff_line(prefix, added, suffix, true)),
                                ),
                        )
                    })
            }))
    }

    fn simulator(&self) -> impl IntoElement {
        let actual = self.session_totals().0;
        column()
            .id("what-if")
            .flex_1()
            .overflow_y_scroll()
            .p(px(20.))
            .child(
                row()
                    .h(px(36.))
                    .justify_between()
                    .child(title().child("What-if"))
                    .child(mono().child(format!("Session cost   ${actual:.4}"))),
            )
            .child(
                row()
                    .h(px(36.))
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .child(div().flex_1().child("Target model"))
                    .child(fixed(120.).text_right().child("Est. cost"))
                    .child(fixed(180.).text_right().child("Difference"))
                    .child(fixed(110.).text_right().child("Savings")),
            )
            .children(self.what_if.iter().map(|w| {
                let (delta, color) = difference(w.delta_usd);
                row()
                    .flex_none()
                    .h(px(36.))
                    .border_t_1()
                    .border_color(rgb(RULE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(w.target_model.clone()),
                    )
                    .child(number(120.).child(format!("${:.4}", w.estimated_usd)))
                    .child(number(180.).text_color(rgb(color)).child(delta))
                    .child(number(110.).child(if actual > 0. {
                        format!("{:.1}%", w.savings_pct)
                    } else {
                        "—".into()
                    }))
            }))
            .child(
                label().mt(px(16.)).child(
                    if self
                        .turns
                        .iter()
                        .any(|t| lookup_pricing_status(&t.model).1)
                    {
                        "Estimates reuse recorded token counts and the local pricing table. Unrecognized models use fallback pricing."
                    } else {
                        "Estimates reuse recorded token counts and the local pricing table."
                    },
                ),
            )
    }
}

impl Render for CacheLensApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = window.viewport_size();
        let collapsed = bounds.width < px(900.);
        if !collapsed {
            self.show_sessions = false;
        }
        let compact = bounds.width < px(1080.);
        let width = if compact { 200. } else { 232. };
        let table_width = f32::from(bounds.width) - if collapsed { 0. } else { width };
        let short = bounds.height < px(720.);
        let choosing_session = collapsed && self.show_sessions;
        column()
            .size_full()
            .bg(rgb(CANVAS))
            .text_color(rgb(INK))
            .text_size(px(13.))
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .child(self.header(width, collapsed, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!collapsed || self.show_sessions, |el| {
                        el.child(self.sidebar(
                            if choosing_session {
                                bounds.width.into()
                            } else {
                                width
                            },
                            cx,
                        ))
                    })
                    .when(!choosing_session, |el| {
                        el.child(
                            column()
                                .flex_1()
                                .overflow_hidden()
                                .child(self.telemetry())
                                .child(self.tabs(cx))
                                .child(match self.active_tab {
                                    ActiveTab::Overview => self
                                        .turns_view(
                                            TurnColumns::new(table_width, compact),
                                            short,
                                            cx,
                                        )
                                        .into_any_element(),
                                    ActiveTab::Diffs => self.diffs().into_any_element(),
                                    ActiveTab::WhatIf => self.simulator().into_any_element(),
                                }),
                        )
                    }),
            )
    }
}

fn difference(delta: f64) -> (String, u32) {
    if delta.abs() < 0.00005 {
        ("Same cost".into(), SECONDARY)
    } else if delta > 0. {
        (format!("Save ${delta:.4}"), HIT)
    } else {
        (format!("Costs ${:.4} more", -delta), BUST)
    }
}

// Convert common Unicode characters into byte offsets only at slice boundaries.
fn changed_spans<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str, &'a str, &'a str) {
    let prefix: usize = a
        .chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let suffix: usize = a[prefix..]
        .chars()
        .rev()
        .zip(b[prefix..].chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    (
        &a[..prefix],
        &a[prefix..a.len() - suffix],
        &b[prefix..b.len() - suffix],
        &a[a.len() - suffix..],
    )
}

fn diff_line(prefix: &str, changed: &str, suffix: &str, added: bool) -> Div {
    let visible = |s: &str| s.replace('\n', "↵").replace('\r', "␍").replace('\t', "⇥");
    row()
        .flex_none()
        .whitespace_nowrap()
        .text_color(rgb(SECONDARY))
        .child(mono().flex_none().child(visible(prefix)))
        .child(
            mono()
                .flex_none()
                .bg(rgb(if added { ADDED } else { REMOVED }))
                .text_color(rgb(if added { HIT } else { BUST }))
                .child(visible(changed)),
        )
        .child(mono().flex_none().child(visible(suffix)))
}

fn meter(width: f32, share: f32, color: u32) -> Div {
    fixed(width)
        .h(px(4.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(rgb(RULE))
        .child(
            div()
                .w(relative(share.clamp(0., 1.)))
                .h_full()
                .bg(rgb(color)),
        )
}

fn composition(t: &TurnRecord, compact: bool) -> Div {
    let b = &t.bloat;
    let categories = [
        ("Tools", b.tools_chars, TOOLS),
        ("System", b.system_chars, BLUE),
        ("History", b.history_chars, HISTORY),
        ("Tool results", b.tool_results_chars, AMBER),
    ];
    let share = |n: usize| n as f32 / b.total_chars.max(1) as f32;
    column()
        .flex_none()
        .px(px(20.))
        .py(px(14.))
        .child(
            row()
                .gap(px(16.))
                .child(title().child(format!("Turn {:02}", t.turn_index)))
                .child(label().flex_1().child("Prompt composition"))
                .child(mono().text_color(rgb(SECONDARY)).child(format!(
                    "≈{} tokens",
                    count(b.total_chars.div_ceil(4) as u64)
                ))),
        )
        .when(compact, |el| {
            el.child(mono().mt(px(8.)).text_color(rgb(SECONDARY)).child(format!(
                "Write  {}     Input  {}",
                count(t.usage.cache_write_tokens),
                count(t.usage.input_tokens)
            )))
        })
        .when(b.total_chars == 0, |el| {
            el.child(label().mt(px(16.)).child("No prompt captured."))
        })
        .when(b.total_chars > 0, |el| {
            el.child(
                row()
                    .w_full()
                    .mt(px(14.))
                    .h(px(8.))
                    .rounded(px(2.))
                    .overflow_hidden()
                    .children(
                        categories
                            .iter()
                            .filter(|(_, n, _)| *n > 0)
                            .map(|(_, n, c)| div().h_full().w(relative(share(*n))).bg(rgb(*c))),
                    ),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(4)
                    .mt(px(12.))
                    .children(categories.iter().map(|(name, n, c)| {
                        row()
                            .gap(px(6.))
                            .child(div().size(px(8.)).rounded(px(2.)).bg(rgb(*c)))
                            .child(label().child(*name))
                            .child(mono().child(format!("{:.1}%", share(*n) * 100.)))
                    })),
            )
            .child(
                row()
                    .mt(px(16.))
                    .h(px(32.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Largest segments"),
                    )
                    .child(label().w(px(140.)).text_right().child("Est. tokens"))
                    .child(label().w(px(130.)).text_right().child("Share")),
            )
            .children(b.top_offenders.iter().take(5).enumerate().map(|(i, o)| {
                row()
                    .h(px(32.))
                    .border_t_1()
                    .border_color(rgb(RULE))
                    .child(
                        mono()
                            .w(px(32.))
                            .text_color(rgb(MUTED))
                            .child((i + 1).to_string()),
                    )
                    .child(
                        mono()
                            .flex_1()
                            .pr(px(12.))
                            .truncate()
                            .text_ellipsis_middle()
                            .child(o.label.clone()),
                    )
                    .child(meter(
                        if compact { 96. } else { 220. },
                        o.pct_of_prompt as f32 / 100.,
                        if i == 0 { AMBER } else { HISTORY },
                    ))
                    .child(number(140.).child(count(o.est_tokens as u64)))
                    .child(
                        number(130.)
                            .text_color(rgb(if i == 0 { AMBER } else { SECONDARY }))
                            .child(format!("{:.1}%", o.pct_of_prompt)),
                    )
            }))
            .child(label().mt(px(12.)).text_color(rgb(MUTED)).child(
                "Shares use prompt characters. Token estimates assume four characters per token.",
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cachelens_core::{seed_demo_session, simulate_what_if, Store, UsageMetrics};

    #[test]
    fn snippet_bounds_are_unicode_safe_and_do_not_overlap() {
        assert_eq!(changed_spans("π🙂終", "πé終"), ("π", "🙂", "é", "終"));
        assert_eq!(changed_spans("aba", "abba"), ("ab", "", "b", "a"));
        assert_eq!(changed_spans("x", ""), ("", "x", "", ""));
        assert_eq!(changed_spans("same", "same"), ("same", "", "", ""));
        assert_eq!(
            changed_spans("09:00:00Z", "09:03:45Z"),
            ("09:0", "0:00", "3:45", "Z")
        );
    }

    #[test]
    fn differences_match_four_decimal_currency_precision() {
        assert_eq!(difference(0.000001), ("Same cost".into(), SECONDARY));
        assert_eq!(difference(-0.01), ("Costs $0.0100 more".into(), BUST));
        assert_eq!(difference(0.15), ("Save $0.1500".into(), HIT));
        assert_eq!(count(0), "0");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn session_counts_use_the_correct_plural() {
        assert_eq!(turn_count(0), "0 turns");
        assert_eq!(turn_count(1), "1 turn");
        assert_eq!(turn_count(4), "4 turns");
    }

    #[test]
    fn demo_distinguishes_partial_cache_reads_and_prefix_changes() {
        let store = Store::open_in_memory().unwrap();
        seed_demo_session(&store, "ui").unwrap();
        let turns = store.get_session_turns("ui").unwrap();
        let misses = store.get_session_misses("ui").unwrap();
        assert_eq!(turns[2].usage.cache_read_tokens, 4500);
        assert_eq!(misses[0].turn_index, turns[2].turn_index);
        assert_eq!(cause(&misses[0]), "System changed");
        assert_eq!(cause(&misses[1]), "Tools reordered");
        assert_eq!(change_label(&misses[1], true), "Turn 04 · Tools reordered");
        assert_eq!(
            change_label(&misses[1], false),
            "Tool array reordered at index 0"
        );
        assert_eq!(change_summary(&misses[0]), misses[0].summary);
        let mut without_snippet = misses[1].clone();
        without_snippet.after_snippet.clear();
        assert_eq!(change_summary(&without_snippet), misses[1].summary);
        assert_eq!(impact(&misses[1]), "≈30,646 tokens  ·  ≈$0.4137");
        let mut usage = UsageMetrics::default();
        for turn in &turns {
            usage.accumulate(turn.usage);
        }
        let actual = turns.iter().map(|t| t.cost.total_usd).sum();
        let models = simulate_what_if(actual, &usage, &["gpt-4o-mini"]);
        assert_eq!(difference(models[0].delta_usd).0, "Save $3.9540");
    }

    #[test]
    fn turn_columns_preserve_model_and_cost_space_across_supported_widths() {
        for (viewport_w, compact) in [(1280., false), (1080., false), (900., true), (680., true)] {
            let sidebar = if viewport_w < 900. {
                0.
            } else if compact {
                200.
            } else {
                232.
            };
            let table_w = viewport_w - sidebar;
            let cols = TurnColumns::new(table_w, compact);
            let fixed = 40.
                + cols.turn
                + 156.
                + cols.read
                + cols.ratio
                + if compact { 0. } else { 2. * cols.tokens }
                + cols.cost;
            let model_w = table_w - fixed;
            assert!(
                cols.cost >= 92.,
                "cost column too narrow at {viewport_w}: {}",
                cols.cost
            );
            assert!(
                model_w >= 180.,
                "model column too narrow at {viewport_w}: {model_w}"
            );
        }
    }

    #[test]
    fn keyboard_focus_cycles_visible_targets_and_skips_hidden_controls() {
        let wide = visible_focus_targets(false, false, true);
        assert!(!wide.contains(&FocusTarget::SessionsToggle));
        assert!(wide.contains(&FocusTarget::ExportReport));
        assert!(wide.contains(&FocusTarget::DeleteSession));
        assert_eq!(step_focus(None, &wide, false), Some(FocusTarget::TabTurns));
        assert_eq!(
            step_focus(Some(FocusTarget::TabTurns), &wide, true),
            Some(FocusTarget::DeleteSession)
        );

        let collapsed_main = visible_focus_targets(true, false, true);
        assert_eq!(collapsed_main[0], FocusTarget::SessionsToggle);
        assert!(!collapsed_main.contains(&FocusTarget::LoadDemo));

        let collapsed_drawer = visible_focus_targets(true, true, false);
        assert!(!collapsed_drawer.contains(&FocusTarget::TabTurns));
        assert!(!collapsed_drawer.contains(&FocusTarget::ExportReport));
        assert!(!collapsed_drawer.contains(&FocusTarget::DeleteSession));
        assert!(collapsed_drawer.contains(&FocusTarget::LoadDemo));
    }

    #[test]
    fn cross_platform_helpers_match_target_conventions() {
        assert_eq!(
            proxy_env_assignment("OPENAI_BASE_URL", "127.0.0.1:8787", "/v1", false),
            "OPENAI_BASE_URL=http://127.0.0.1:8787/v1"
        );
        assert_eq!(
            proxy_env_assignment("ANTHROPIC_BASE_URL", "127.0.0.1:8787", "", true),
            "$env:ANTHROPIC_BASE_URL=\"http://127.0.0.1:8787\""
        );

        let platform_only = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        let control_only = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let alt_ctrl = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };

        if cfg!(target_os = "macos") {
            assert!(primary_shortcut_modifier(platform_only));
            assert!(!primary_shortcut_modifier(control_only));
            assert_eq!(mono_font_family(), "Menlo");
            assert_eq!(header_left_inset(), 88.);
        } else {
            assert!(primary_shortcut_modifier(control_only));
            assert!(!primary_shortcut_modifier(platform_only));
            assert_eq!(header_left_inset(), 16.);
        }
        assert!(!primary_shortcut_modifier(alt_ctrl));
    }
}
