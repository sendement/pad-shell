//! How it looks. Only the sixteen colours and the simplest lines: the bare
//! console has no more.

use crate::items::Group;
use crate::{App, Hit, Page, run};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Gauge, Paragraph, Wrap};

const LIT: Color = Color::LightBlue;
const DIM: Color = Color::DarkGray;

fn bold(c: Color) -> Style {
    Style::new().fg(c).add_modifier(Modifier::BOLD)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    let [head, body, foot] = Layout::vertical([Constraint::Length(2), Constraint::Min(8), Constraint::Length(4)]).horizontal_margin(1).areas(f.area());
    header(f, app, head);
    match app.page {
        Page::Choose => choose(f, app, body),
        Page::Check => check(f, app, body),
        Page::Work => work(f, app, body),
        Page::Failed => failed(f, app, body),
        Page::Done => done(f, app, body),
    }
    if !app.stop {
        buttons(f, app, foot);
    }
    hints(f, app, foot);
    if app.stop {
        stop(f, app);
    }
}

fn header(f: &mut Frame, app: &App, r: Rect) {
    let at = match app.page {
        Page::Choose => 0,
        Page::Check => 1,
        Page::Work | Page::Failed => 2,
        Page::Done => 3,
    };
    let steps = [("Choice", "Выбор"), ("Check", "Проверка"), ("Installation", "Установка"), ("Done", "Готово")];
    let mut l = vec![Span::styled("pad-shell", bold(LIT)), Span::raw("   ")];
    for (i, s) in steps.into_iter().enumerate() {
        if i > 0 {
            l.push(Span::styled(" > ", Style::new().fg(DIM)));
        }
        l.push(Span::styled(app.t(s), if i == at { bold(Color::White) } else { Style::new().fg(DIM) }));
    }
    let l = Line::from(l);
    let wide = l.width() as u16;
    f.render_widget(l, r);
    let what = [&app.found.system, &app.found.device].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(", ");
    let what = Line::styled(what, Style::new().fg(DIM));
    if wide + 2 + what.width() as u16 <= r.width {
        f.render_widget(what.alignment(Alignment::Right), Rect { height: 1, ..r });
    }
}

fn boxed(title: &str) -> Block<'_> {
    Block::bordered().border_style(Style::new().fg(DIM)).title(Span::styled(format!(" {title} "), bold(Color::White)))
}

fn choose(f: &mut Frame, app: &mut App, r: Rect) {
    // The words beside the list, or under it where it is narrow.
    let [list, about] = if r.width >= 90 {
        Layout::horizontal([Constraint::Length(42), Constraint::Min(30)]).areas(r)
    } else {
        Layout::vertical([Constraint::Min(6), Constraint::Length(8)]).areas(r)
    };
    let b = boxed(app.t(("What to install", "Что поставить")));
    let inner = b.inner(list);
    f.render_widget(b, list);
    let mut lines: Vec<(Line, Option<usize>)> = Vec::new();
    let mut group: Option<Group> = None;
    for (i, it) in app.found.items.iter().enumerate() {
        if group != Some(it.kind.group) {
            // The gap only where there is height for it.
            if group.is_some() && inner.height as usize >= app.found.items.len() + 5 {
                lines.push((Line::default(), None));
            }
            group = Some(it.kind.group);
            lines.push((Line::styled(app.t(it.kind.group.name()), Style::new().fg(DIM)), None));
        }
        let on = i == app.focus;
        let mark = if it.done { " ok " } else if it.on { "[x] " } else { "[ ] " };
        let c = if it.done { Color::Green } else if it.on { LIT } else { DIM };
        let name = app.t(it.kind.name);
        let tail = if it.done { app.t((" (there already)", " (уже есть)")) } else { "" };
        let style = if on { Style::new().fg(Color::Black).bg(LIT) } else if it.done { Style::new().fg(DIM) } else { Style::new() };
        let text = format!("{name}{tail}");
        let fill = (inner.width as usize).saturating_sub(5 + text.chars().count());
        lines.push((Line::from(vec![Span::styled(format!(" {mark}"), if on { style } else { Style::new().fg(c) }), Span::styled(format!("{text}{}", " ".repeat(fill)), style)]), Some(i)));
    }
    // The chosen line stays in sight.
    let high = inner.height as usize;
    let at = lines.iter().position(|l| l.1 == Some(app.focus.min(app.found.items.len().saturating_sub(1)))).unwrap_or(0);
    let from = if app.focus == 0 { 0 } else { (at + 2).saturating_sub(high) };
    for (n, (l, i)) in lines.into_iter().skip(from).take(high).enumerate() {
        let r = Rect { y: inner.y + n as u16, height: 1, ..inner };
        f.render_widget(l, r);
        if let Some(i) = i {
            app.hits.push((r, Hit::Item(i)));
        }
    }

    let (title, text) = match app.found.items.get(app.focus) {
        Some(it) => {
            let mut t = vec![Line::raw(app.t(it.about())), Line::default()];
            t.push(Line::styled(format!("{} {}", app.t(("Changes:", "Меняет:")), app.t(it.kind.does)), Style::new().fg(DIM)));
            (app.t(it.kind.name), t)
        }
        None => {
            let mut t = vec![Line::raw(app.t((
                "The shell itself and what it stands on, Hyprland, sound, Bluetooth and drivers, are always installed. The rest is yours to choose. Nothing is changed before the next page.",
                "Сам шелл и то, на чём он стоит (Hyprland, звук, Bluetooth, драйверы), ставятся всегда. Остальное на выбор. До следующего экрана ничего не меняется.",
            )))];
            for w in &app.found.warn {
                t.extend([Line::default(), Line::styled(format!("! {w}"), Style::new().fg(Color::Yellow))]);
            }
            ("pad-shell", t)
        }
    };
    let b = boxed(title);
    f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }).block(b), about);
}

fn check(f: &mut Frame, app: &mut App, r: Rect) {
    let [text, word] = Layout::vertical([Constraint::Min(5), Constraint::Length(if app.free && app.say.is_none() { 0 } else { 3 })]).areas(r);
    let head = |t: (&'static str, &'static str)| Line::styled(app.t(t), bold(Color::White));
    let mut l = vec![head(("First the system is brought up to date", "Сначала обновится вся система"))];
    l.push(Line::raw(app.t(("pacman -Syu: a system updated by halves breaks.", "pacman -Syu: наполовину обновлённая система ломается."))));
    l.extend([Line::default(), head(("Will be installed", "Поставится"))]);
    if !app.found.need.is_empty() {
        l.push(Line::raw(format!("{} {}", app.t(("From the distribution:", "Из репозитория:")), app.found.need.join(" "))));
    }
    l.push(Line::raw(app.t(("From this folder: pad-shell", "Из этой папки: pad-shell"))));
    let picked = |it: &&crate::items::Item| it.on && !it.done;
    let of = |programs: bool| app.found.items.iter().filter(picked).filter(move |i| i.kind.does.0.starts_with("package") == programs);
    l.extend(of(true).map(|i| Line::raw(format!("  - {}", app.t(i.kind.does)))));
    if of(false).next().is_some() {
        l.extend([Line::default(), head(("Will be changed", "Изменится"))]);
        l.extend(of(false).map(|i| Line::raw(format!("  - {}: {}", app.t(i.kind.name), app.t(i.kind.does)))));
    }
    for w in &app.found.warn {
        l.extend([Line::default(), Line::styled(format!("! {w}"), Style::new().fg(Color::Yellow))]);
    }
    l.extend([Line::default(), head(("To take it back", "Как вернуть")), Line::raw(app.t((
        "pad-shell-setup --remove, then sudo pacman -Rs pad-shell",
        "pad-shell-setup --remove, затем sudo pacman -Rs pad-shell",
    )))]);
    let b = boxed(app.t(("What will be done", "Что будет сделано")));
    let p = Paragraph::new(l).wrap(Wrap { trim: false });
    let inner = b.inner(text);
    // As words are wrapped, a little more than by their width.
    let tall = lines_of(&p, inner);
    let most = tall.saturating_sub(inner.height as usize);
    app.scroll = app.scroll.min(most);
    let more = if app.scroll < most { app.t((" more below: Down ", " ниже ещё: стрелка вниз ")) } else { "" };
    f.render_widget(p.scroll((app.scroll as u16, 0)).block(b.title_bottom(more)), text);
    if word.height == 0 {
        return;
    }
    let (inside, c) = if app.busy() {
        (Line::raw(app.t(("Checking…", "Проверяю…"))), LIT)
    } else if let Some(s) = &app.say {
        (Line::styled(s.clone(), Style::new().fg(Color::LightRed)), Color::LightRed)
    } else {
        let n = app.word.chars().count();
        if n == 0 {
            (Line::styled(app.t(("type it on a keyboard", "введите с клавиатуры")), Style::new().fg(DIM)), LIT)
        } else {
            (Line::raw(format!("{}_", "*".repeat(n.min(word.width as usize - 4)))), LIT)
        }
    };
    f.render_widget(Paragraph::new(inside).block(boxed(app.t(("Your password, for sudo", "Ваш пароль, для sudo"))).border_style(Style::new().fg(c))), word);
}

/// How many lines it takes so wide.
fn lines_of(p: &Paragraph, r: Rect) -> usize {
    let area = Rect::new(0, 0, r.width.max(1), 200);
    let mut b = ratatui::buffer::Buffer::empty(area);
    ratatui::widgets::Widget::render(p.clone(), area, &mut b);
    (0..area.height).rev().find(|y| (0..area.width).any(|x| b[(x, *y)].symbol() != " ")).map_or(0, |y| y as usize + 1)
}

const STEPS: [(&str, (&str, &str)); 3] = [
    ("system", ("The system and packages", "Система и пакеты")),
    ("programs", ("pad-shell and programs", "pad-shell и программы")),
    ("setup", ("Settings", "Настройка")),
];

fn work(f: &mut Frame, app: &mut App, r: Rect) {
    let [steps, bar, log] = Layout::vertical([Constraint::Length(4), Constraint::Length(3), Constraint::Min(3)]).areas(r);
    let Some(out) = app.run.as_ref().map(|r| &r.out) else { return };
    let at = STEPS.iter().position(|s| Some(s.0) == out.step.as_deref()).unwrap_or(0);
    let secs = app.began.elapsed().as_secs();
    let spin = ["|", "/", "-", "\\"][(app.began.elapsed().as_millis() / 150 % 4) as usize];
    let l: Vec<Line> = STEPS
        .iter()
        .enumerate()
        .map(|(i, s)| match i.cmp(&at) {
            std::cmp::Ordering::Less => Line::styled(format!(" ok  {}", app.t(s.1)), Style::new().fg(Color::Green)),
            std::cmp::Ordering::Equal => Line::styled(format!("  {spin}  {}   {}:{:02}", app.t(s.1), secs / 60, secs % 60), bold(Color::White)),
            std::cmp::Ordering::Greater => Line::styled(format!("     {}", app.t(s.1)), Style::new().fg(DIM)),
        })
        .collect();
    f.render_widget(Paragraph::new(l), steps);
    let g = Gauge::default().block(Block::bordered().border_style(Style::new().fg(DIM))).gauge_style(Style::new().fg(LIT).bg(Color::Black));
    let g = match out.count {
        Some(c) => g.ratio(c.done.clamp(0.0, 1.0)).label(format!("{}{} / {}", if c.total { app.t(("downloading ", "загрузка ")) } else { "" }, c.n, c.of)),
        None => g.ratio(0.0).label(""),
    };
    f.render_widget(g, bar);
    journal(f, app, log, app.t(("What it says", "Ход работы")), DIM);
}

/// The end of what was said, or `scroll` lines above it.
fn journal(f: &mut Frame, app: &App, r: Rect, title: &str, c: Color) {
    let b = boxed(title).border_style(Style::new().fg(c));
    let inner = b.inner(r);
    f.render_widget(b, r);
    let Some(out) = app.run.as_ref().map(|r| &r.out) else { return };
    let all: Vec<&String> = out.lines.iter().chain((!out.now.is_empty()).then_some(&out.now)).collect();
    let high = inner.height as usize;
    let end = all.len() - app.scroll.min(all.len().saturating_sub(high));
    let cut = |s: &str| s.chars().take(inner.width as usize).collect::<String>();
    let l: Vec<Line> = all[end.saturating_sub(high)..end].iter().map(|s| Line::raw(cut(s))).collect();
    f.render_widget(Paragraph::new(l), inner);
}

fn failed(f: &mut Frame, app: &mut App, r: Rect) {
    let [say, log] = Layout::vertical([Constraint::Length(4), Constraint::Min(4)]).areas(r);
    let step = app.run.as_ref().and_then(|r| r.out.step.clone());
    let step = STEPS.iter().find(|s| Some(s.0) == step.as_deref()).map_or("", |s| app.t(s.1));
    let l = vec![
        Line::styled(format!("{} {step}", app.t(("It stopped at the step:", "Остановилось на шаге:"))), bold(Color::LightRed)),
        Line::raw(app.t(("Trying again is safe: what is done stays done. The reason is usually in the last lines.", "Повторить можно спокойно: сделанное останется. Причина обычно в последних строках."))),
        Line::styled(format!("{} {}", app.t(("The whole journal:", "Весь журнал:")), run::journal().display()), Style::new().fg(DIM)),
    ];
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: true }), say);
    journal(f, app, log, app.t(("The end of the journal", "Конец журнала")), Color::LightRed);
}

fn done(f: &mut Frame, app: &mut App, r: Rect) {
    let s = app.took.as_secs();
    let mut l = vec![
        Line::styled(app.t(("pad-shell is installed.", "pad-shell установлен.")), bold(Color::LightGreen)),
        Line::styled(format!("{} {}:{:02}", app.t(("It took", "Заняло")), s / 60, s % 60), Style::new().fg(DIM)),
        Line::default(),
        Line::raw(app.t(("Restart the computer: the new session, drivers and rights work after it.", "Перезагрузите компьютер: новый сеанс, драйверы и права заработают после этого."))),
    ];
    let has = |id: &str| app.found.items.iter().any(|i| i.kind.id == id && i.on);
    if !has("login") {
        l.push(Line::raw(app.t(("At the login choose the session pad-shell.", "При входе выберите сеанс pad-shell."))));
    }
    l.push(Line::raw(app.t(("The Xbox (PS, Steam) button opens the menu of windows; everything else is in the settings.", "Кнопка Xbox (PS, Steam) открывает меню окон, остальное есть в настройках."))));
    if has("code") {
        l.push(Line::raw(app.t(("The gamepad code is set there too.", "Код с геймпада задаётся там же."))));
    }
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: true }).block(boxed(app.t(("Done", "Готово")))), r);
}

fn buttons(f: &mut Frame, app: &mut App, r: Rect) {
    let mut x = r.x;
    let first = app.first();
    for (i, b) in app.buttons().iter().enumerate() {
        let text = format!("  {}  ", app.t(*b));
        let at = Rect { x, y: r.y + 1, width: (text.chars().count() as u16).min(r.right().saturating_sub(x)), height: 1 };
        let on = app.focus == first + i;
        f.render_widget(Line::styled(text, if on { Style::new().fg(Color::Black).bg(LIT) } else { Style::new().fg(Color::White).bg(DIM) }), at);
        app.hits.push((at, Hit::Button(i)));
        x += at.width + 2;
    }
}

fn hints(f: &mut Frame, app: &App, r: Rect) {
    let t = match app.page {
        _ if app.stop => "",
        Page::Choose => app.t(("Enter/A: tick   Tab: buttons   F10/Menu: next   Esc/B: quit", "Enter/A: отметить  Tab: кнопки  F10/Menu: далее  Esc/B: выйти")),
        Page::Check => app.t(("Enter: install   Up/Down: the text   Esc or B: back", "Enter: установить   Стрелки: текст   Esc или B: назад")),
        Page::Work => app.t(("Up/Down: the journal   Esc: break off", "Стрелки: журнал   Esc: прервать")),
        Page::Failed => app.t(("Left/Right: buttons   Up/Down: the journal", "Влево/вправо: кнопки   Вверх/вниз: журнал")),
        Page::Done => app.t(("Left/Right, Enter or A", "Влево/вправо, Enter или A")),
    };
    f.render_widget(Line::styled(t, Style::new().fg(DIM)), Rect { y: r.y + 3, height: 1, ..r });
}

fn stop(f: &mut Frame, app: &mut App) {
    let a = f.area();
    let (w, h) = (58.min(a.width), 9.min(a.height));
    let r = Rect { x: (a.width - w) / 2, y: (a.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, r);
    let b = boxed(app.t(("Break it off?", "Прервать установку?"))).border_style(Style::new().fg(Color::Yellow));
    let inner = b.inner(r);
    f.render_widget(b, r);
    let t = app.t((
        "Stopped in the middle of an update the system may stay updated by halves. Then run the installer again before a restart.",
        "Если остановиться посреди обновления, система может остаться обновлённой наполовину. Тогда до перезагрузки запустите установщик снова.",
    ));
    f.render_widget(Paragraph::new(t).wrap(Wrap { trim: true }), Rect { x: inner.x + 1, width: inner.width - 2, height: 4, ..inner });
    buttons(f, app, Rect { x: inner.x + 1, y: inner.y + 4, width: inner.width - 2, height: 3 });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items;
    use ratatui::{Terminal, backend::TestBackend};

    fn app(ru: bool) -> App {
        let all = ["kadr|y", "lenta|y", "polka|n", "steam|y", "kernel|y", "hypr|y|add", "login|y", "code|y", "nofinger|y", "power|y", "pads|y", "fprint|y", "steamfix|y", "network|n|iwd"];
        let list = format!("system|CachyOS\ndevice|ROG Xbox Ally X RC73XA\nneed|hyprland sddm\nwarn|Something to know\n{}\n", all.map(|a| format!("ask|{a}")).join("\n"));
        App::new(ru, items::read(&list), false, "true".into())
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let b = t.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect::<String>().trim_end().to_owned() + "\n").collect()
    }

    #[test]
    fn every_page_on_every_size() {
        for ru in [true, false] {
            for (w, h) in [(64, 20), (80, 24), (100, 30), (160, 50)] {
                for page in [Page::Choose, Page::Check, Page::Failed, Page::Done, Page::Work] {
                    let mut a = app(ru);
                    a.go(page);
                    let s = screen(&mut a, w, h);
                    if std::env::var_os("SHOW").is_some() {
                        println!("{page:?} {w}x{h}\n{s}");
                    }
                    for b in a.buttons() {
                        assert!(s.contains(a.t(*b)), "{page:?} {w}x{h}: {}\n{s}", a.t(*b));
                    }
                }
                // Each item can be come to, and is seen when it is.
                let mut a = app(ru);
                for i in 0..a.found.items.len() {
                    a.focus = i;
                    let s = screen(&mut a, w, h);
                    assert!(a.hits.iter().any(|h| h.1 == Hit::Item(i)), "{i} at {w}x{h}\n{s}");
                    // Its words are all there: to the last one.
                    let last = a.t(a.found.items[i].kind.does).split_whitespace().next_back().unwrap();
                    assert!(s.contains(last), "{last} at {w}x{h}\n{s}");
                }
            }
        }
    }

    #[test]
    fn no_password_on_the_screen() {
        let mut a = app(true);
        a.go(Page::Check);
        for c in "qwErty7".chars() {
            a.key(ratatui::crossterm::event::KeyCode::Char(c), false);
        }
        let s = screen(&mut a, 80, 24);
        assert!(s.contains("*******_") && !s.contains("qwE"), "{s}");
        a.key(ratatui::crossterm::event::KeyCode::Esc, false);
        assert!(a.word.is_empty() && a.page == Page::Choose);
    }

    #[test]
    fn ticks_and_buttons_by_keys() {
        use ratatui::crossterm::event::KeyCode as Key;
        let mut a = app(true);
        a.key(Key::Enter, false);
        assert!(!a.found.items[0].on && a.focus == 0);
        a.key(Key::Up, false);
        assert_eq!(a.focus, a.found.items.len());
        a.key(Key::Up, false);
        assert_eq!(a.focus, a.found.items.len() - 1);
        a.key(Key::Tab, false);
        a.key(Key::Enter, false);
        assert_eq!(a.page, Page::Check);
        // Without a password it goes nowhere.
        a.key(Key::Enter, false);
        assert!(a.page == Page::Check && a.say.is_some() && a.run.is_none());
    }
}
