//! The installer's screens: what is wanted, what will change, how it goes.
//! It changes nothing itself: `install.sh`, beside it, does, and can do
//! without it (`--text`, `--yes`).

mod items;
mod pad;
mod run;
mod ui;

use items::Found;
use ratatui::crossterm::event::{self, Event, KeyCode as Key, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use run::{Checked, Run};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

/// "Not on this terminal": install.sh asks in plain lines then.
const NOT_HERE: i32 = 64;
const LEAST: (u16, u16) = (64, 20);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Choose,
    Check,
    Work,
    Failed,
    Done,
}

/// What a finger or the mouse can press.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Item(usize),
    Button(usize),
}

pub struct App {
    pub ru: bool,
    pub found: Found,
    pub page: Page,
    /// Among the items, then the page's buttons.
    pub focus: usize,
    /// Lines up from the end (the journal) or down from the top.
    pub scroll: usize,
    /// sudo asks nothing.
    pub free: bool,
    pub word: Zeroizing<String>,
    pub say: Option<String>,
    checking: Option<Receiver<Checked>>,
    /// Whether the password is right was not to be told.
    unsure: bool,
    pub run: Option<Run>,
    pub began: Instant,
    pub took: Duration,
    /// Really break it off?
    pub stop: bool,
    pub hits: Vec<(ratatui::layout::Rect, Hit)>,
    program: String,
    quit: Option<i32>,
}

impl App {
    fn new(ru: bool, found: Found, free: bool, program: String) -> App {
        App {
            ru,
            found,
            page: Page::Choose,
            focus: 0,
            scroll: 0,
            free,
            // Never moved while typed into: no copies left behind.
            word: Zeroizing::new(String::with_capacity(1024)),
            say: None,
            checking: None,
            unsure: false,
            run: None,
            began: Instant::now(),
            took: Duration::ZERO,
            stop: false,
            hits: Vec::new(),
            program,
            quit: None,
        }
    }

    pub fn t(&self, w: (&'static str, &'static str)) -> &'static str {
        if self.ru { w.1 } else { w.0 }
    }

    pub fn busy(&self) -> bool {
        self.checking.is_some()
    }

    pub fn buttons(&self) -> &'static [(&'static str, &'static str)] {
        if self.stop {
            return &[("Go on installing", "Продолжать установку"), ("Break off", "Прервать")];
        }
        match self.page {
            Page::Choose => &[("Next", "Далее"), ("Quit", "Выйти")],
            Page::Check => &[("Install", "Установить"), ("Back", "Назад")],
            Page::Work => &[],
            Page::Failed => &[("Try again", "Повторить"), ("Change the choice", "Изменить выбор"), ("Quit", "Выйти")],
            Page::Done => &[("Restart now", "Перезагрузить"), ("Later", "Позже")],
        }
    }

    /// Where the buttons begin in `focus`.
    pub fn first(&self) -> usize {
        if self.page == Page::Choose && !self.stop { self.found.items.len() } else { 0 }
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.focus = 0;
        self.scroll = 0;
        self.say = None;
        self.stop = false;
    }

    fn key(&mut self, k: Key, ctrl: bool) {
        if self.busy() {
            return;
        }
        if ctrl {
            if k == Key::Char('c') {
                match self.page {
                    Page::Work => (self.stop, self.focus) = (true, 0),
                    _ => self.quit = Some(1),
                }
            }
            return;
        }
        let first = self.first();
        let all = first + self.buttons().len();
        let typing = self.page == Page::Check && !self.free;
        match k {
            Key::Char(c) if typing => {
                if self.word.len() + c.len_utf8() <= 1000 {
                    self.word.push(c);
                }
                self.say = None;
            }
            Key::Backspace if typing => {
                self.word.pop();
            }
            Key::Up | Key::Down if self.focus >= first && first == 0 && !self.stop => {
                // Nothing to choose above the buttons: the text moves.
                let up = (k == Key::Up) != (self.page == Page::Check);
                self.scroll = if up { self.scroll + 1 } else { self.scroll.saturating_sub(1) };
            }
            Key::Up if self.focus >= first => self.focus = first.saturating_sub(1),
            Key::Up => self.focus = if self.focus == 0 { first } else { self.focus - 1 },
            Key::Down => self.focus = if self.focus >= first { 0 } else { self.focus + 1 },
            Key::Right if self.focus < first => self.focus = first,
            Key::Left if self.focus == first && first > 0 => self.focus = 0,
            Key::Right | Key::Left if all > 0 => {
                let n = if k == Key::Right { self.focus + 1 } else { self.focus.saturating_sub(1) };
                self.focus = n.clamp(first, all - 1);
            }
            Key::Tab if all > 0 => self.focus = if self.focus < first { first } else if self.focus + 1 < all { self.focus + 1 } else { 0 },
            Key::Enter | Key::Char(' ') if self.focus < first => self.press(Hit::Item(self.focus)),
            Key::Enter | Key::Char(' ') if self.focus < all => self.press(Hit::Button(self.focus - first)),
            Key::F(10) if all > 0 => self.press(Hit::Button(0)),
            Key::PageUp => self.scroll += 10,
            Key::PageDown => self.scroll = self.scroll.saturating_sub(10),
            Key::Esc => match self.page {
                _ if self.stop => self.stop = false,
                Page::Choose => self.quit = Some(1),
                Page::Check => self.leave(),
                Page::Work => (self.stop, self.focus) = (true, 0),
                Page::Failed => self.go(Page::Choose),
                Page::Done => {}
            },
            _ => {}
        }
    }

    /// Back to the choice; the password is typed anew.
    fn leave(&mut self) {
        self.word.zeroize();
        self.go(Page::Choose);
    }

    fn press(&mut self, h: Hit) {
        if self.busy() {
            return;
        }
        let n = match h {
            Hit::Item(i) => {
                self.focus = i;
                let it = &mut self.found.items[i];
                it.on ^= !it.done;
                return;
            }
            Hit::Button(n) => n,
        };
        self.focus = self.first() + n;
        match (self.page, n) {
            (_, 0) if self.stop => self.stop = false,
            (_, _) if self.stop => {
                self.stop = false;
                if let Some(r) = &mut self.run {
                    r.stop();
                }
            }
            (Page::Choose, 0) => self.go(Page::Check),
            (Page::Choose, _) => self.quit = Some(1),
            (Page::Check, 0) if self.free => self.begin(),
            (Page::Check, 0) if self.word.is_empty() => self.say = Some(self.t(("Type the password first.", "Сначала введите пароль.")).into()),
            (Page::Check, 0) => {
                self.say = None;
                self.checking = Some(run::right(self.word.clone()));
            }
            (Page::Check, _) => self.leave(),
            (Page::Work, _) => {}
            // (The password is still here: it was right.)
            (Page::Failed, 0) => self.begin(),
            (Page::Failed, 1) => self.leave(),
            (Page::Failed, _) => self.quit = Some(1),
            (Page::Done, 0) => {
                let ok = std::process::Command::new("systemctl").arg("reboot").status().is_ok_and(|s| s.success());
                self.quit = Some(!ok as i32);
            }
            (Page::Done, _) => self.quit = Some(0),
        }
    }

    fn begin(&mut self) {
        let word = (!self.free).then(|| self.word.clone());
        match Run::start(&self.program, &items::args(&self.found), self.ru, word, self.unsure) {
            Ok(r) => {
                self.run = Some(r);
                self.began = Instant::now();
                self.go(Page::Work);
            }
            Err(e) => self.say = Some(format!("{e:#}")),
        }
    }

    /// Between keys. Is there something new to show?
    fn turn(&mut self) -> bool {
        if let Some(c) = self.checking.as_ref().and_then(|c| c.try_recv().ok()) {
            self.checking = None;
            if c != Checked::Wrong {
                self.unsure = c == Checked::Unknown;
                self.begin();
            } else {
                self.word.zeroize();
                self.say = Some(self.t(("Wrong password.", "Неверный пароль.")).into());
            }
            return true;
        }
        if self.page != Page::Work {
            return self.busy();
        }
        let Some(r) = &mut self.run else { return false };
        r.look();
        if let Some(ok) = r.ended() {
            self.took = self.began.elapsed();
            if ok {
                self.word.zeroize();
            }
            self.go(if ok { Page::Done } else { Page::Failed });
        }
        true
    }
}

fn main() {
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.join("install.sh")));
    let Some(program) = here.filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()) else {
        eprintln!("install.sh is not beside this program");
        std::process::exit(1);
    };
    // As install.sh has it: the bare console has no Cyrillic letters.
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    let ru = lang.starts_with("ru") && std::env::var("TERM").as_deref() != Ok("linux");
    let fits = ratatui::crossterm::terminal::size().is_ok_and(|(w, h)| w >= LEAST.0 && h >= LEAST.1);
    if !fits || std::env::var("TERM").is_ok_and(|t| t == "dumb") {
        std::process::exit(NOT_HERE);
    }
    println!("{}", if ru { "Смотрю, что есть в системе…" } else { "Looking at the system…" });
    let list = std::process::Command::new(&program).arg("--list").output();
    let found = match &list {
        Ok(o) if o.status.success() => items::read(&String::from_utf8_lossy(&o.stdout)),
        // The questions say what is wrong.
        _ => std::process::exit(NOT_HERE),
    };
    if let Some(why) = found.die {
        eprintln!("{why}");
        std::process::exit(1);
    }
    let mut app = App::new(ru, found, run::free(), program);
    let mut term = ratatui::init();
    let mouse = ratatui::crossterm::execute!(std::io::stdout(), event::EnableMouseCapture, event::EnableFocusChange).is_ok();
    let code = show(&mut term, &mut app);
    if mouse {
        let _ = ratatui::crossterm::execute!(std::io::stdout(), event::DisableMouseCapture, event::DisableFocusChange);
    }
    ratatui::restore();
    match code {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    }
}

fn show(term: &mut ratatui::DefaultTerminal, app: &mut App) -> anyhow::Result<i32> {
    let (tx, pads) = channel();
    pad::watch(tx);
    let mut focused = true;
    let mut dirty = true;
    loop {
        if dirty {
            term.draw(|f| ui::draw(f, app))?;
        }
        dirty = false;
        if event::poll(Duration::from_millis(60))? {
            dirty = true;
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => app.key(k.code, k.modifiers.contains(KeyModifiers::CONTROL)),
                Event::Paste(_) => {}
                Event::FocusGained => focused = true,
                Event::FocusLost => focused = false,
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let at = ratatui::layout::Position::new(m.column, m.row);
                        if let Some(h) = app.hits.iter().find(|h| h.0.contains(at)).map(|h| h.1) {
                            app.press(h);
                        }
                    }
                    MouseEventKind::ScrollUp => app.key(Key::Up, false),
                    MouseEventKind::ScrollDown => app.key(Key::Down, false),
                    _ => dirty = false,
                },
                _ => {}
            }
        }
        while let Ok(k) = pads.try_recv() {
            if focused {
                app.key(k, false);
                dirty = true;
            }
        }
        dirty |= app.turn();
        if let Some(c) = app.quit {
            return Ok(c);
        }
    }
}
