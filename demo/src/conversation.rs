use super::*;
use crate::render::{line, note};
impl Browser {
    pub(super) fn timeline(count: usize) -> ListState {
        ListState::new(count, ListAlignment::Bottom, px(100.)).with_uniform_item_height(px(110.))
    }

    // The storage cursor starts at the newest reply. The viewport counts from the oldest.
    pub(super) fn post_at(&mut self, i: usize) -> rust_database::Result<&Post> {
        let row = &self.page.rows[self.selected];
        if i >= row.count {
            return Err("invalid message number".into());
        }
        let offset = row.count - 1 - i;
        let page = offset / CHUNK;
        let entry = if let Some(pos) = self.pages.iter().position(|(n, _)| *n == page) {
            self.pages.remove(pos).unwrap()
        } else {
            (page, self.inbox.read(row, page)?)
        };
        self.pages.push_front(entry);
        self.pages.truncate(3);
        self.pages[0]
            .1
            .get(offset % CHUNK)
            .ok_or_else(|| "incomplete message page".into())
    }

    fn message(&mut self, i: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let now = self.inbox.stats.now;
        let open = self.trace == Some(i);
        let post = match self.post_at(i) {
            Ok(post) => post,
            Err(error) => return note(error.to_string()).px_6().py_4().into_any_element(),
        };
        div()
            .w_full()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(p.line)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                line()
                    .child(
                        div()
                            .font_weight(theme::STRONG)
                            .text_color(if post.author.contains("Agent") {
                                p.accent
                            } else {
                                p.text_strong
                            })
                            .child(post.author.clone()),
                    )
                    .child(note(format!(
                        "#{}   ·   {}",
                        i + 1,
                        Self::age(now, post.time)
                    ))),
            )
            .child(
                div()
                    .line_height(px(21.))
                    .text_size(px(14.))
                    .child(post.text.clone()),
            )
            .when(!post.trace.is_empty(), |d| {
                d.child(
                    div()
                        .id(("trace", i))
                        .cursor_pointer()
                        .text_color(p.accent)
                        .child(if open {
                            "Hide diagnostic trace".to_owned()
                        } else {
                            format!("Show diagnostic trace  ·  {} KB", post.trace.len() / 1024)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| s.act(Action::Trace(i), cx)),
                        ),
                )
            })
            .when(open, |d| {
                d.child(
                    div()
                        .bg(p.panel)
                        .p_3()
                        .rounded_md()
                        .font_family("Menlo")
                        .text_size(px(11.))
                        .child(post.trace.clone()),
                )
            })
            .into_any_element()
    }

    pub(super) fn conversation(&self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let row = &self.page.rows[self.selected];
        let messages = list(self.timeline.clone(), cx.processor(Self::message)).size_full();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_6()
                    .py_4()
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(theme::STRONG)
                            .child(row.title.clone()),
                    )
                    .child(note(format!(
                        "{}   ·   {} messages   ·   Scroll up for earlier messages",
                        if row.settled { "Settled" } else { "Active" },
                        row.count
                    ))),
            )
            .child(ui_kit_gpui::scrollbar::scroll_area(
                "conversation",
                self.timeline.clone(),
                messages,
            ))
            .child(
                line()
                    .flex_none()
                    .px_6()
                    .h(px(48.))
                    .border_t_1()
                    .border_color(p.line)
                    .children(
                        self.draft
                            .clone()
                            .map(|draft| div().flex_1().min_w_0().child(draft)),
                    )
                    .child(self.control(
                        cx,
                        "settle",
                        if row.settled { "Reopen" } else { "Settle" },
                        true,
                        Action::ToggleSettled,
                    ))
                    .child(self.control(cx, "latest", "Jump to latest", true, Action::Latest)),
            )
    }
}
