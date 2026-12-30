//! 左端の「機能の列」と、その右に開く操作盤（N10）。

use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, Role,
    Stateful, Toggled, Window, div, prelude::*, px,
};

use crate::glass::surface;
use crate::grid::commands::{ALL_COMMANDS, CommandContext, CommandId, disabled_reason};
use crate::grid::m4::SidePanel;
use crate::grid::m6::KINDS;
use crate::grid::sections::{Group, Section};
use crate::settings::ThemeMode;
use crate::theme::Theme;
use crate::views::panels::{chip, section_title};
use crate::views::{EDGE, HEADER, PANEL, RAIL, ROW, Root};
use crate::widgets::{
    button, choices, drawing, glyph, icon, icon_button, input_box, link, motion, segment, segments,
    slider, tip,
};

/// 開いた操作盤や見出しを、設定ファイルに書くまでの間。続けて押したときに、1回にまとめる。
const REMEMBER_AFTER: Duration = Duration::from_millis(300);

fn picture(section: Section) -> &'static str {
    match section {
        Section::File => drawing::FILE,
        Section::Text => drawing::TEXT,
        Section::Number => drawing::NUMBER,
        Section::Function => drawing::FORMULA,
        Section::Table => drawing::TABLE,
        Section::Chart => drawing::CHART,
        Section::Rules => drawing::RULES,
        Section::Macro => drawing::FLOW,
        Section::History => drawing::HISTORY,
        Section::Settings => drawing::SETTINGS,
    }
}

/// 操作盤の中の、縦の並び。
pub(crate) fn stack(id: &'static str) -> Stateful<Div> {
    div().id(id).flex().flex_col().gap(px(10.))
}

impl Root {
    /// 機能の列を押したとき。開いている機能なら閉じる。
    pub(crate) fn toggle_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::timing::input();
        if self.settings.section == Some(section) {
            if !self.leave_edit(window, cx) {
                return;
            }
            self.close_detail();
            self.settings.section = None;
            self.remember_view(cx);
            cx.notify();
        } else {
            self.open_section(section, window, cx);
        }
    }

    pub(crate) fn open_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.section == Some(section) || !self.leave_edit(window, cx) {
            return;
        }
        self.close_detail();
        self.settings.section = Some(section);
        self.open_first_detail();
        self.remember_view(cx);
        cx.notify();
    }

    /// 打っている内容を確定し、入力先を表へ戻す。確定できなければ `false`。
    /// 操作盤の入力欄が消えても、キーが届くようにする。
    pub(crate) fn leave_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.workspace.is_editing() {
            if let Err(err) = self.workspace.commit_before_action() {
                self.workspace.set_error(err.to_string());
                cx.notify();
                return false;
            }
            self.sync_inputs(window, cx);
        }
        window.focus(&self.grid_focus, cx);
        true
    }

    fn close_detail(&mut self) {
        self.workspace.side_panel = None;
        self.workspace.filter_panel = None;
    }

    /// 機能を開いたときに、初めから見せる細かい設定。
    /// 並べ替えは表の範囲を調べるので、頼まれるまで開かない。
    pub(crate) fn open_first_detail(&mut self) {
        match self.settings.section {
            Some(Section::Rules) => {
                let _ = self.workspace.open_conditions();
            }
            Some(Section::Chart) => self.workspace.open_chart_panel(),
            _ => {}
        }
    }

    /// 描く前に、細かい設定と機能の列をそろえる。
    /// キーやセルの印から開いた設定でも、その機能の操作盤が開く。
    pub(crate) fn settle_panel(&mut self, cx: &mut Context<Self>) {
        self.settle_history(cx);
        self.settle_macros(cx);
        // 数式を打ちながらほかのシートを見ている間は、操作盤を元のシートのまま残す。
        if self.workspace.is_peeking() {
            return;
        }
        self.settle_breakdown();
        match self.workspace.close_stale_panels() {
            // 別のシートへ移ったら、そのシートの規則を出し直す。
            Some(SidePanel::Conditions) => {
                let _ = self.workspace.open_conditions();
            }
            Some(SidePanel::Validation) => {
                let _ = self.workspace.open_validation();
            }
            _ => {}
        }
        if let Some(detail) = self.workspace.side_panel
            && self.settings.section != Some(detail.section())
        {
            self.settings.section = Some(detail.section());
            self.remember_view(cx);
        }
    }

    pub(crate) fn toggle_group(
        &mut self,
        group: Group,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let detail = self.workspace.side_panel;
        if group.is_open(&self.settings.folded, detail) {
            if group.detail() == detail && detail.is_some() {
                if !self.leave_edit(window, cx) {
                    return;
                }
                self.close_detail();
            }
            if !group.only_detail() {
                self.settings.folded.retain(|folded| *folded != group);
                self.settings.folded.push(group);
                self.remember_view(cx);
            }
        } else if group.only_detail() {
            match group {
                Group::Find => {
                    let replace = self.workspace.find_replace.replace_mode;
                    self.open_find_panel(replace, window, cx);
                }
                Group::Conditions => self.open_conditions(window, cx),
                Group::Validation => self.open_validation(window, cx),
                Group::Csv => self.open_csv_panel(cx),
                Group::ChartSettings => self.workspace.open_chart_panel(),
                _ => {}
            }
        } else {
            self.settings.folded.retain(|folded| *folded != group);
            self.remember_view(cx);
        }
        cx.notify();
    }

    /// 開いている機能と、たたんだ見出しを覚える。操作を待たせないように、後から裏で書く。
    pub(crate) fn remember_view(&mut self, cx: &mut Context<Self>) {
        self.remember_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REMEMBER_AFTER).await;
            let Ok(settings) = this.read_with(cx, |this, _| this.settings.clone()) else { return };
            cx.background_executor()
                .spawn(async move {
                    let _ = settings.save();
                })
                .await;
        }));
    }

    pub(crate) fn rail(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        let item = |section: Section| {
            let on = self.settings.section == Some(section);
            div()
                .id(section.key())
                .role(Role::Button)
                .aria_label(section.name())
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .flex_none()
                .w(px(RAIL - 12.))
                .h(px(50.))
                .rounded(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme.ink(0.08)))
                .when(!on, |d| d.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_section(section, window, cx);
                }))
                .child(drawing(picture(section), 20., theme.text))
                .child(div().text_size(px(11.)).line_height(px(13.)).child(section.name()))
        };
        let settings = item(Section::Settings);
        let items: Vec<_> =
            Section::ALL.into_iter().filter(|s| *s != Section::Settings).map(item).collect();
        div()
            .absolute()
            .left(px(EDGE))
            .top(px(EDGE))
            .bottom(px(EDGE))
            .w(px(RAIL))
            .rounded(px(18.))
            .block_mouse_except_scroll()
            .child(surface(&theme, true, 18.))
            .child(
                div()
                    .relative()
                    .size_full()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        // 低い窓では、設定を残して上だけをスクロールする。
                        div()
                            .id("sections")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(items),
                    )
                    .child(settings),
            )
    }

    pub(crate) fn section_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let section = self.settings.section?;
        let theme = self.theme;
        let body: Vec<AnyElement> = match section {
            Section::File => self.file_section(cx),
            Section::Text => vec![
                self.group(Group::Font, |this, cx| Some(this.font_group(cx)), cx),
                self.group(Group::Colors, |this, cx| Some(this.color_group(cx)), cx),
                self.group(Group::Align, |this, cx| Some(this.align_group(cx)), cx),
                self.group(Group::Border, |this, cx| Some(this.border_group(cx)), cx),
                self.group(Group::Merge, |this, cx| Some(this.merge_group(cx)), cx),
            ],
            Section::Number => vec![
                self.group(Group::NumberFormat, |this, cx| Some(this.number_group(cx)), cx),
                self.group(Group::ColumnKind, |this, cx| Some(this.kind_group(cx)), cx),
            ],
            Section::Function => self.function_section(cx),
            Section::Table => self.table_section(cx),
            Section::Chart => self.chart_section(cx),
            Section::Rules => vec![
                self.group(Group::Conditions, Self::conditions_panel, cx),
                self.group(Group::Validation, Self::validation_panel, cx),
            ],
            Section::Macro => self.macro_section(cx),
            Section::History => self.history_section(cx),
            Section::Settings => vec![self.settings_section(cx)],
        };
        Some(
            div()
                .absolute()
                .left(px(EDGE * 2. + RAIL))
                .top(px(HEADER))
                .bottom(px(EDGE))
                .w(px(PANEL))
                .child(
                    div()
                        .id(("section-panel", section as usize))
                        .role(Role::Group)
                        .aria_label(section.name())
                        .size_full()
                        .overflow_y_scroll()
                        .when(section == Section::Table, |d| d.track_scroll(&self.table_scroll))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(14.))
                        .bg(theme.card)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .children(body)
                        .with_animation(
                            ("section-in", section as usize),
                            motion::ease(200),
                            |d, part| d.opacity(part),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 折りたためる見出しと、その中身。閉じている間は、中身を作らない。
    pub(crate) fn group(
        &self,
        group: Group,
        body: impl FnOnce(&Self, &mut Context<Self>) -> Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        let open = group.is_open(&self.settings.folded, self.workspace.side_panel);
        let body = if open { body(self, cx) } else { None };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(group.key())
                    .role(Role::Button)
                    .aria_label(group.title())
                    .aria_expanded(open)
                    .h(px(34.))
                    .mx(px(-6.))
                    .px(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.toggle_group(group, window, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group.title()),
                    )
                    .child(
                        icon(if open { glyph::DOWN } else { glyph::RIGHT }, 9.)
                            .text_color(theme.sub),
                    ),
            )
            .children(body.map(|body| div().pt(px(4.)).pb(px(14.)).child(body)))
            .into_any_element()
    }

    /// 操作の一覧にあるものを、短い名前のボタンで出す。読み上げと吹き出しには元の名前を使う。
    fn command_chip(
        &self,
        label: &'static str,
        id: CommandId,
        context: &CommandContext,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let name = ALL_COMMANDS.iter().find(|entry| entry.id == id).map_or(label, |e| e.name);
        chip(("command", id.number()), label, false, &theme)
            .aria_label(name)
            .when(name != label, |d| d.tooltip(tip(name, theme)))
            .when(disabled_reason(id, context).is_some(), |d| d.opacity(0.4))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute_command(id, window, cx);
            }))
    }

    fn context(&self) -> CommandContext {
        self.workspace.command_context(self.file_job.is_some() || self.paste_control.is_some())
    }

    // ---- ファイル ----

    fn file_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let action = |glyph, label: &'static str, keys: &'static str, id: CommandId| {
            let hover = theme.ink(0.05);
            div()
                .id(("file-action", id.number()))
                .role(Role::Button)
                .aria_label(label)
                .h(px(ROW))
                .mx(px(-6.))
                .px(px(6.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.execute_command(id, window, cx);
                }))
                .child(icon(glyph, 14.))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(div().text_size(px(11.5)).text_color(theme.sub).child(keys))
        };
        let actions = div()
            .flex_none()
            .pb(px(8.))
            .child(action(glyph::NEW_FILE, "新しいブック", "Ctrl+N", CommandId::NewBook))
            .child(action(glyph::OPEN, "開く", "Ctrl+O", CommandId::OpenBook))
            .child(action(glyph::SAVE_AS, "別名で保存", "Ctrl+Shift+S", CommandId::SaveBookAs))
            .child(action(glyph::PRINT, "印刷・PDF", "Ctrl+P", CommandId::Print))
            .into_any_element();
        let mut all =
            vec![actions, self.group(Group::Books, |this, cx| Some(this.book_list(cx)), cx)];
        if self.workspace.doc().csv_style().is_some() {
            all.push(self.group(Group::Csv, Self::csv_panel, cx));
        }
        all
    }

    fn book_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        let several = self.workspace.docs.len() > 1;
        let books = self.workspace.docs.iter().enumerate().map(|(index, doc)| {
            let doc_id = doc.id;
            let active = index == self.workspace.active_doc;
            let title = self.book_title(index);
            div()
                .id(("book", doc_id as usize))
                .role(Role::Tab)
                .aria_label(title.clone())
                .aria_selected(active)
                .h(px(32.))
                .mx(px(-6.))
                .px(px(6.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .when(active, |d| d.bg(theme.ink(0.08)))
                .when(!active, |d| d.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.workspace.is_editing() && this.workspace.doc().id == doc_id {
                        // 今のブックを押しただけなら、打っている内容に触れない。
                        return;
                    }
                    if let Some(target) = this.workspace.doc_index_by_id(doc_id) {
                        if let Err(err) = this.workspace.switch_book(target) {
                            this.workspace.set_error(err.to_string());
                        } else {
                            this.sync_inputs(window, cx);
                            window.focus(&this.grid_focus, cx);
                        }
                    }
                    cx.notify();
                }))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .when(several, |d| {
                    d.child(
                        icon_button(
                            ("close-book", doc_id as usize),
                            glyph::CLOSE,
                            "ブックを閉じる",
                            false,
                            &theme,
                        )
                        .size(px(24.))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close_book(doc_id, window, cx);
                            },
                        )),
                    )
                })
        });
        stack("books").gap(px(2.)).children(books).into_any_element()
    }

    /// ブックの名前。保存していない変更があれば、印を付ける。
    pub(crate) fn book_title(&self, index: usize) -> String {
        let Some(doc) = self.workspace.docs.get(index) else { return String::new() };
        let mark = if self.workspace.is_doc_dirty_by_id(doc.id) { " *" } else { "" };
        format!("{}{mark}", doc.title)
    }

    // ---- 表 ----

    /// 「表」の見出しの並び。`table_section` と同じ順。
    pub(crate) const TABLE_GROUPS: [Group; 9] = [
        Group::Sort,
        Group::Filter,
        Group::Table,
        Group::Pivot,
        Group::Lines,
        Group::Freeze,
        Group::Find,
        Group::Notes,
        Group::Names,
    ];

    fn table_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            self.group(Group::Sort, |this, cx| Some(this.sort_group(cx)), cx),
            self.group(Group::Filter, |this, cx| Some(this.filter_group(cx)), cx),
            self.group(Group::Table, |this, cx| Some(this.table_group(cx)), cx),
            self.group(Group::Pivot, |this, cx| Some(this.pivot_group(cx)), cx),
            self.group(Group::Lines, |this, cx| Some(this.lines_group(cx)), cx),
            self.group(Group::Freeze, |this, cx| Some(this.freeze_group(cx)), cx),
            self.group(Group::Find, |this, cx| Some(this.find_replace_panel(cx)), cx),
            self.group(Group::Notes, |this, cx| Some(this.notes_group(cx)), cx),
            self.group(Group::Names, |this, cx| Some(this.names_group(cx)), cx),
        ]
    }

    fn sort_group(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace.side_panel == Some(SidePanel::Sort) {
            return self.sort_panel(cx);
        }
        let context = self.context();
        choices(3)
            .child(self.command_chip("昇順", CommandId::SortAscending, &context, cx))
            .child(self.command_chip("降順", CommandId::SortDescending, &context, cx))
            .child(self.command_chip("細かく決める", CommandId::OpenSort, &context, cx))
            .into_any_element()
    }

    fn filter_group(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace.side_panel == Some(SidePanel::Filter)
            && let Some(panel) = self.filter_panel(cx)
        {
            return panel;
        }
        let context = self.context();
        let (label, id) = if context.has_filter {
            ("フィルターを解除", CommandId::ClearFilter)
        } else {
            ("フィルターを付ける", CommandId::ToggleFilter)
        };
        choices(1).child(self.command_chip(label, id, &context, cx)).into_any_element()
    }

    fn lines_group(&self, cx: &mut Context<Self>) -> AnyElement {
        use CommandId as C;
        let theme = self.theme;
        let context = self.context();
        let mut line = |name: &'static str, commands: [(&'static str, CommandId); 4]| {
            let chips = commands.map(|(label, id)| self.command_chip(label, id, &context, cx));
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().w(px(20.)).flex_none().text_color(theme.sub).child(name))
                .child(choices(4).flex_1().children(chips))
        };
        stack("lines")
            .gap(px(6.))
            .child(line(
                "行",
                [
                    ("挿入", C::InsertRows),
                    ("削除", C::DeleteRows),
                    ("隠す", C::HideRows),
                    ("表示", C::ShowRows),
                ],
            ))
            .child(line(
                "列",
                [
                    ("挿入", C::InsertCols),
                    ("削除", C::DeleteCols),
                    ("隠す", C::HideCols),
                    ("表示", C::ShowCols),
                ],
            ))
            .into_any_element()
    }

    fn freeze_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let context = self.context();
        choices(2)
            .child(self.command_chip("先頭の行", CommandId::FreezeTopRow, &context, cx))
            .child(self.command_chip("先頭の列", CommandId::FreezeFirstCol, &context, cx))
            .child(self.command_chip("選んだ位置", CommandId::FreezeAtActive, &context, cx))
            .child(self.command_chip("固定を解除", CommandId::Unfreeze, &context, cx))
            .into_any_element()
    }

    // ---- 図表 ----

    fn chart_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut all =
            vec![self.group(Group::NewChart, |this, cx| Some(this.new_chart_group(cx)), cx)];
        if self.workspace.selected_chart.is_some() {
            all.push(self.group(Group::ChartSettings, Self::chart_panel, cx));
        }
        all.push(self.group(Group::NewFigure, |this, cx| Some(this.new_figure_group(cx)), cx));
        if self.workspace.selected_figure().is_some() {
            all.push(self.group(Group::FigureSettings, Self::figure_panel, cx));
        }
        all
    }

    fn new_chart_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        choices(3)
            .children(KINDS.iter().enumerate().map(|(i, &(name, kind))| {
                chip(("chart-new", i), name, false, &theme)
                    .tooltip(tip("選んだ範囲からグラフを追加", theme))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.insert_chart(kind, window, cx);
                        window.focus(&this.grid_focus, cx);
                    }))
            }))
            .into_any_element()
    }

    // ---- 設定 ----

    fn settings_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let modes = [
            ("自動", ThemeMode::System),
            ("ライト", ThemeMode::Light),
            ("ダーク", ThemeMode::Dark),
        ];
        let on = modes.iter().position(|(_, mode)| *mode == self.settings.theme);
        let change = cx.entity().downgrade();
        let finish = change.clone();
        stack("settings-body")
            .py(px(8.))
            .child(section_title("外観", &theme))
            .child(segments(
                "theme-mode",
                &theme,
                on,
                modes.into_iter().enumerate().map(|(i, (label, mode))| {
                    segment(("mode", i), label, mode == self.settings.theme, &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.settings.theme = mode;
                            this.remember_view(cx);
                            cx.notify();
                        }),
                    )
                }),
            ))
            .child(section_title("変更履歴に残す名前", &theme).mt(px(8.)))
            .child(div().flex().child(input_box(&self.user_input, &theme, cx)))
            .child(section_title("ガラスの透け方", &theme).mt(px(8.)))
            .child(slider(
                "ガラスの透け方",
                self.settings.glass,
                self.slider_held,
                &theme,
                move |value, _, cx| {
                    let _ = change.update(cx, |this, cx| {
                        this.slider_held = true;
                        this.settings.glass = value;
                        cx.notify();
                    });
                },
                move |_, cx| {
                    let _ = finish.update(cx, |this, cx| {
                        this.slider_held = false;
                        this.remember_view(cx);
                        cx.notify();
                    });
                },
            ))
            .into_any_element()
    }
}

/// 題と、その右に置く文字の操作。
pub(crate) fn titled(
    title: &'static str,
    id: &'static str,
    action: &'static str,
    theme: &Theme,
    run: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(section_title(title, theme))
        .child(link(id, action, theme).text_size(px(12.)).on_click(run))
}

/// 操作盤の幅いっぱいのボタン。
pub(crate) fn wide_button(id: &'static str, label: &'static str, theme: &Theme) -> Stateful<Div> {
    button(id, label, false, theme).w_full().px(px(8.))
}
