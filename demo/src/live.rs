use super::*;
use std::time::Duration;
use ui_kit_gpui::text_field::{TextField, TextFieldEvent};

const REFRESH: Duration = Duration::from_secs(1);

impl Browser {
    pub(super) fn connect(&mut self, cx: &mut Context<Self>) {
        let draft = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Reply")
                .with_placeholder("Write a reply and press Enter")
        });
        cx.subscribe(&draft, |browser, _, event, cx| {
            if *event == TextFieldEvent::Submit {
                browser.send(cx);
            }
        })
        .detach();
        self.draft = Some(draft);
        cx.spawn(async move |browser, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                if browser.update(cx, Self::poll).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        match self.catch_up() {
            Ok(false) => return,
            Ok(true) => {}
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn catch_up(&mut self) -> rust_database::Result<bool> {
        let changed = self.inbox.refresh()?;
        if changed {
            self.reload(self.current())?;
        }
        Ok(changed)
    }

    pub(super) fn send(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.clone() else {
            return;
        };
        let text = draft.read(cx).text().to_owned();
        self.error = match self.reply(&text) {
            Ok(()) => {
                draft.update(cx, |field, cx| field.set_text("", cx));
                None
            }
            Err(error) => Some(error.to_string()),
        };
        cx.notify();
    }

    fn current(&self) -> u64 {
        self.page.rows[self.selected].thread
    }

    pub(super) fn reply(&mut self, text: &str) -> rust_database::Result<()> {
        let start = Instant::now();
        let thread = self.current();
        self.inbox.reply(thread, text)?;
        self.history = vec![None];
        self.reload(thread)?;
        self.timeline.scroll_to_end();
        self.took("Reply + reorder", start);
        Ok(())
    }

    pub(super) fn toggle_settled(&mut self) -> rust_database::Result<()> {
        let start = Instant::now();
        let settled = self.page.rows[self.selected].settled;
        self.inbox.set_settled(self.current(), !settled)?;
        self.reload(self.current())?;
        self.took("Change status", start);
        Ok(())
    }

    fn took(&mut self, label: &str, start: Instant) {
        self.timing = format!("{label}   {:.2} ms", start.elapsed().as_secs_f64() * 1000.);
    }

    fn reload(&mut self, thread: u64) -> rust_database::Result<()> {
        let mut page = self.inbox.list(self.all, *self.history.last().unwrap())?;
        if page.rows.is_empty() {
            self.all = true;
            self.history = vec![None];
            page = self.inbox.list(true, None)?;
        }
        let selected = page.rows.iter().position(|row| row.thread == thread);
        let selected = selected.unwrap_or(0);
        let row = &page.rows[selected];
        let posts = self.inbox.read(row, 0)?;
        let shown = self.page.rows[self.selected].count;
        if row.thread != self.current() {
            self.timeline = Self::timeline(row.count);
            self.trace = None;
        } else if row.count > shown {
            self.timeline.splice(shown..shown, row.count - shown);
        }
        self.pages = [(0, posts)].into();
        self.page = page;
        self.selected = selected;
        Ok(())
    }
}
