use gpui::{prelude::*, *};
use std::{path::PathBuf, time::Instant};
use thread_workload::{CHUNK, Inbox, MIB, PAGE, Page, Post};
use ui_kit_gpui::{
    theme::{self, palette},
    widgets::button,
};
mod render;

struct Browser {
    inbox: Inbox,
    page: Page,
    history: Vec<Option<thread_workload::Cursor>>,
    all: bool,
    selected: usize,
    timeline: ListState,
    pages: std::collections::VecDeque<(usize, Vec<Post>)>,
    trace: Option<usize>,
    timing: String,
    error: Option<String>,
    draft: Option<Entity<ui_kit_gpui::text_field::TextField>>,
}

#[derive(Clone, Copy)]
enum Action {
    ToggleSettled,
    Filter,
    Next,
    Back,
    Select(usize),
    Latest,
    Trace(usize),
}

impl Browser {
    fn open(path: PathBuf) -> rust_database::Result<Self> {
        let start = Instant::now();
        let inbox = Inbox::open(&path)?;
        let page = inbox.list(false, None)?;
        let posts = inbox.read(page.rows.first().ok_or("No active threads")?, 0)?;
        Ok(Self {
            inbox,
            timeline: Self::timeline(page.rows[0].count),
            page,
            pages: [(0, posts)].into(),
            history: vec![None],
            all: false,
            selected: 0,

            trace: None,
            error: None,
            draft: None,
            timing: format!(
                "Open + first page   {:.2} ms",
                start.elapsed().as_secs_f64() * 1000.
            ),
        })
    }
    fn change(&mut self, action: Action) -> rust_database::Result<()> {
        let start = Instant::now();
        let mut all = self.all;
        let mut history = self.history.clone();
        let mut selected = self.selected;

        let mut list = false;
        match action {
            Action::ToggleSettled => return self.toggle_settled(),
            Action::Filter => {
                all = !all;
                history = vec![None];
                list = true;
            }
            Action::Next => {
                if self.page.next.is_none() {
                    return Ok(());
                }
                history.push(self.page.next);
                list = true;
            }
            Action::Back => {
                if history.len() == 1 {
                    return Ok(());
                }
                history.pop();
                list = true;
            }
            Action::Select(n) => selected = n,
            Action::Latest => {
                self.timeline.scroll_to_end();
                return Ok(());
            }
            Action::Trace(n) => {
                self.trace = if self.trace == Some(n) { None } else { Some(n) };
                return Ok(());
            }
        }
        let label = if list {
            "List + conversation"
        } else {
            "Conversation"
        };
        let new_page = if list {
            selected = 0;
            Some(self.inbox.list(all, *history.last().unwrap())?)
        } else {
            None
        };
        let row = &new_page.as_ref().unwrap_or(&self.page).rows[selected];
        let posts = self.inbox.read(row, 0)?;
        self.timeline = Self::timeline(row.count);
        if let Some(page) = new_page {
            self.page = page;
        }
        self.pages = [(0, posts)].into();
        self.history = history;
        self.all = all;
        self.selected = selected;

        self.trace = None;
        self.timing = format!("{label}   {:.2} ms", start.elapsed().as_secs_f64() * 1000.);
        Ok(())
    }
    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.error = self.change(action).err().map(|e| e.to_string());
        cx.notify();
    }
    fn control(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        label: &str,
        enabled: bool,
        action: Action,
    ) -> impl IntoElement {
        button(id, label.to_owned(), enabled).when(enabled, |b| {
            b.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, _, cx| s.act(action, cx)),
            )
        })
    }
    fn ago(&self, time: u64) -> String {
        Self::age(self.inbox.stats.now, time)
    }
    fn age(now: u64, time: u64) -> String {
        let minutes = now.saturating_sub(time) / 60;
        match minutes {
            0 => "Now".into(),
            1..=59 => format!("{minutes}m"),
            60..=1439 => format!("{}h", minutes / 60),
            _ => format!("{}d", minutes / 1440),
        }
    }
}

fn main() -> rust_database::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("large.redb"));
    let board = Browser::open(path)?;
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            theme::install(cx, ui_kit_gpui::suite::THEME);
            ui_kit_gpui::bind_keys(cx);
            let bounds = Bounds::centered(None, size(px(1180.), px(800.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(920.), px(550.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Thread browser".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut board = board;
                        board.connect(cx);
                        board
                    })
                },
            )
            .unwrap();
            cx.activate(true);
        });
    Ok(())
}
mod conversation;
mod live;

#[cfg(test)]
mod tests {
    use super::{Action, Browser};
    #[test]
    fn navigate() -> rust_database::Result<()> {
        let path = std::env::temp_dir().join(format!("browser-test-{}.redb", std::process::id()));
        thread_workload::seed(&path, 128)?;
        let mut b = Browser::open(path.clone())?;
        assert!(b.page.rows.iter().all(|row| !row.settled));
        b.change(Action::Filter)?;
        assert!(b.page.rows.iter().any(|row| row.settled));
        let first = b.page.rows[0].thread;
        b.change(Action::Next)?;
        assert_ne!(b.page.rows[0].thread, first);
        b.change(Action::Back)?;
        assert_eq!(b.page.rows[0].thread, first);
        b.change(Action::Select(1))?;
        let count = b.page.rows[b.selected].count;
        let latest = b.page.rows[b.selected].latest;
        assert_eq!(b.post_at(count - 1)?.time, latest);
        let mut previous = 0;
        for i in 0..count {
            let time = b.post_at(i)?.time;
            assert!(time > previous);
            previous = time;
        }
        assert!(b.pages.len() <= 3);
        assert!(b.post_at(count).is_err());
        b.change(Action::Filter)?;
        assert_eq!(b.pages.len(), 1);
        assert_eq!(b.pages[0].0, 0);
        assert!(!b.all);
        drop(b);
        std::fs::remove_file(path)?;
        Ok(())
    }
}
