use super::*;
pub(super) fn note(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(palette().text_dim)
        .child(value.into())
}
pub(super) fn line() -> Div {
    div().flex().items_center().justify_between().gap_2()
}
impl Browser {
    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let total = if self.all {
            self.inbox.stats.threads
        } else {
            self.inbox.stats.active
        };
        let page = self.history.len();
        let rows = self.page.rows.iter().enumerate().map(|(i, row)| {
            let selected = self.selected == i;
            div()
                .id(("row", i))
                .cursor_pointer()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .border_b_1()
                .border_color(p.line)
                .when(selected, |d| d.bg(p.select))
                .when(!selected, |d| d.hover(|s| s.bg(p.raised_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, _, cx| s.act(Action::Select(i), cx)),
                )
                .child(
                    line()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(if row.settled { p.icon_dim } else { p.success }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(theme::STRONG)
                                        .child(row.title.clone()),
                                ),
                        )
                        .child(note(self.ago(row.latest)).flex_none()),
                )
                .child(note(row.preview.clone()).truncate())
                .child(note(format!(
                    "{}   ·   {} messages   ·   {}",
                    row.author,
                    row.count,
                    if row.settled { "Settled" } else { "Active" }
                )))
        });
        let key = page * 2 + usize::from(self.all);
        div()
            .w(px(398.))
            .flex_none()
            .h_full()
            .bg(p.panel)
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(p.line)
            .child(
                line()
                    .px_4()
                    .h(px(68.))
                    .flex_none()
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .child(div().font_weight(theme::STRONG).text_size(px(18.)).child(
                                if self.all {
                                    "All threads"
                                } else {
                                    "Active threads"
                                },
                            ))
                            .child(note(format!("{total} threads  ·  Latest reply first"))),
                    )
                    .child(self.control(
                        cx,
                        "filter",
                        if self.all {
                            "Hide settled"
                        } else {
                            "Include settled"
                        },
                        true,
                        Action::Filter,
                    )),
            )
            .child(
                div()
                    .id(("threads", key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                line()
                    .px_4()
                    .h(px(50.))
                    .flex_none()
                    .border_t_1()
                    .border_color(p.line)
                    .child(self.control(cx, "back", "Previous", page > 1, Action::Back))
                    .child(note(format!(
                        "Page {page} of {}",
                        total.div_ceil(PAGE as u64)
                    )))
                    .child(self.control(
                        cx,
                        "next",
                        "Next",
                        self.page.next.is_some(),
                        Action::Next,
                    )),
            )
    }
}
impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let stats = &self.inbox.stats;
        div().size_full().flex().flex_col().bg(p.canvas).text_color(p.text).text_size(px(13.))
          .child(div().flex_1().min_h_0().flex().child(self.sidebar(cx)).child(self.conversation(cx)))
          .child(line().flex_none().h(px(32.)).px_4().border_t_1().border_color(p.line)
            .child(note(format!("Generated  ·  {:.2} GiB   /   {} active   /   {} settled   /   {} messages",stats.bytes as f64/(1024*MIB) as f64,stats.active,stats.threads-stats.active,stats.messages)))
            .child(note(self.error.as_ref().unwrap_or(&self.timing).clone())))
    }
}
