//! Layouts kept under names, the ready ones and one's own, for any game; and
//! the layout there was before one took its place.

use super::*;

pub(super) const KEPT: &str = "buttons:presets";
/// "buttons:preset:0", "buttons:preset:keyboard".
const ONE_KEPT: &str = "buttons:preset:";
/// The common layout's key among `Store::before`.
const COMMON: &str = "*";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Kept {
    name: String,
    layout: Layout,
}

/// What a layout was; `own`: the game had one of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Before {
    own: bool,
    layout: Layout,
}

/// Id, name, a few words, the layout as in buttons.toml.
type Ready = (&'static str, (&'static str, &'static str), (&'static str, &'static str), &'static str);

const READY: [Ready; 4] = [
    ("keyboard", ("Keyboard and mouse", "Клавиатура и мышь"), ("for games that know no pad", "для игр без поддержки геймпада"), r#"
        [buttons]
        a = "key:KEY_SPACE"
        b = "key:KEY_C"
        x = "key:KEY_R"
        y = "key:KEY_E"
        lb = "key:KEY_Q"
        rb = "key:KEY_F"
        lt = "mouse:right"
        rt = "mouse:left"
        l3 = "key:KEY_LEFTSHIFT"
        r3 = "mouse:middle"
        up = "key:KEY_1"
        right = "key:KEY_2"
        down = "key:KEY_3"
        left = "key:KEY_4"
        view = "key:KEY_TAB"
        menu = "key:KEY_ESC"
        [sticks.l3]
        mode = "wasd"
        [sticks.r3]
        mode = "mouse"
    "#),
    ("gyro", ("Shooter with a gyro", "Шутер с гироскопом"), ("aim by turning the pad while LT is held", "прицел поворотом геймпада, пока зажат LT"), r#"
        [gyro]
        when = "lt"
        stick = true
    "#),
    ("pointer", ("Pointer on the stick", "Курсор на стике"), ("for strategies and quests", "для стратегий и квестов"), r#"
        [buttons]
        a = "mouse:left"
        b = "mouse:right"
        x = "key:KEY_SPACE"
        y = "key:KEY_TAB"
        lb = "key:KEY_Q"
        rb = "key:KEY_E"
        lt = "mouse:right"
        rt = "mouse:left"
        l3 = "key:KEY_LEFTSHIFT"
        r3 = "mouse:middle"
        up = "key:KEY_1"
        right = "key:KEY_2"
        down = "key:KEY_3"
        left = "key:KEY_4"
        view = "key:KEY_ENTER"
        menu = "key:KEY_ESC"
        [sticks.l3]
        mode = "wasd"
        [sticks.r3]
        mode = "mouse"
        sens = 80.0
    "#),
    ("arrows", ("Arrows and Z, X, C", "Стрелки и Z, X, C"), ("for old and 2D games on a keyboard", "для старых и 2D-игр с клавиатурой"), r#"
        [buttons]
        a = "key:KEY_Z"
        b = "key:KEY_X"
        x = "key:KEY_C"
        y = "key:KEY_V"
        lb = "key:KEY_A"
        rb = "key:KEY_S"
        lt = "key:KEY_LEFTCTRL"
        rt = "key:KEY_LEFTSHIFT"
        up = "key:KEY_UP"
        right = "key:KEY_RIGHT"
        down = "key:KEY_DOWN"
        left = "key:KEY_LEFT"
        view = "key:KEY_SPACE"
        menu = "key:KEY_ENTER"
        r3 = "key:KEY_ESC"
        [sticks.l3]
        mode = "arrows"
    "#),
];

fn ready(r: &Ready) -> Layout {
    toml::from_str(r.3).expect("a ready layout")
}

pub(super) fn ours(page: &str) -> bool {
    page == KEPT || page.starts_with(ONE_KEPT)
}

impl Layout {
    /// Without whose it is: that is the game's matter.
    pub(super) fn bare(&self) -> Layout {
        Layout { who: String::new(), ..self.clone() }
    }
}

/// The game a preset goes to; none: the common layout.
fn whom<'a>(store: &Store, front: Option<&'a Front>) -> Option<&'a Front> {
    front.filter(|f| f.game || store.apps.contains_key(&f.class))
}

/// What holds for it.
fn held<'a>(store: &'a Store, front: Option<&Front>) -> &'a Layout {
    front.and_then(|f| store.apps.get(&f.class)).map_or(&store.all, |a| &a.layout)
}

/// Keeps what there is, to come back to.
pub(super) fn remember(store: &mut Store, class: Option<&str>) {
    let own = class.and_then(|c| store.apps.get(c));
    let before = Before { own: own.is_some(), layout: own.map_or(&store.all, |a| &a.layout).clone() };
    store.before.insert(class.unwrap_or(COMMON).to_owned(), before);
}

/// Where the layout before this one is kept.
fn last<'a>(store: &Store, front: Option<&'a Front>) -> Option<&'a str> {
    let f = whom(store, front);
    f.map(|f| f.class.as_str())
        .filter(|c| store.before.contains_key(*c))
        .or_else(|| (f.is_none_or(|f| !store.apps.contains_key(&f.class)) && store.before.contains_key(COMMON)).then_some(COMMON))
}

/// Another layout for the game in front, its own from now on.
fn put(store: &mut Store, front: Option<&Front>, new: Layout) {
    let f = whom(store, front);
    remember(store, f.map(|f| f.class.as_str()));
    let layout = Layout { who: held(store, f).who.clone(), ..new };
    match f {
        Some(f) => store.apps.entry(f.class.clone()).or_insert_with(|| App { name: f.name.clone(), ..App::default() }).layout = layout,
        None => store.all = layout,
    }
}

/// The one before, in exchange for this one.
fn back(store: &mut Store, front: Option<&Front>) -> Result<()> {
    let key = last(store, front).context("nothing to bring back")?.to_owned();
    let old = store.before.remove(&key).context("nothing to bring back")?;
    if key == COMMON {
        remember(store, None);
        store.all = old.layout;
        return Ok(());
    }
    remember(store, Some(&key));
    if old.own {
        let name = front.map(|f| f.name.clone()).unwrap_or_default();
        store.apps.entry(key).or_insert_with(|| App { name, ..App::default() }).layout = old.layout;
    } else {
        store.apps.remove(&key);
    }
    Ok(())
}

/// One's own by its number, or a ready one.
fn find(store: &Store, page: &str) -> Option<(Option<usize>, Layout)> {
    let id = page.strip_prefix(ONE_KEPT)?;
    if let Some(r) = READY.iter().find(|r| r.0 == id) {
        return Some((None, ready(r)));
    }
    let i: usize = id.parse().ok()?;
    store.presets.get(i).map(|k| (Some(i), k.layout.clone()))
}

pub(super) fn change(store: &mut Store, front: Option<&Front>, page: &str, id: &str, v: &Value) -> Result<()> {
    let now = held(store, whom(store, front)).bare();
    if page == KEPT {
        match id {
            "save" => {
                anyhow::ensure!(now != Layout::default(), "nothing is changed in it");
                // A number no other has.
                let name = (1..).map(|n| format!("Пресет {n}")).find(|n| store.presets.iter().all(|k| k.name != *n)).unwrap_or_default();
                store.presets.push(Kept { name, layout: now });
            }
            "undo" => back(store, front)?,
            _ => anyhow::bail!("no such line"),
        }
        return Ok(());
    }
    let (own, layout) = find(store, page).context("no such preset")?;
    match (id, own) {
        ("apply", _) => put(store, front, layout),
        ("name", Some(i)) => {
            let name: String = v.as_str().unwrap_or_default().trim().chars().take(40).collect();
            if !name.is_empty() {
                store.presets[i].name = name;
            }
        }
        ("over", Some(i)) => store.presets[i].layout = now,
        ("delete", Some(i)) => _ = store.presets.remove(i),
        _ => anyhow::bail!("no such line"),
    }
    Ok(())
}

/// What is said instead of the page, after a change.
pub(super) fn answer(l: &Lang, page: &str, id: &str, store: &Store) -> Option<Value> {
    Some(match id {
        "save" if page == KEPT => json!({ "toast": l.t("Saved", "Сохранено"), "open": format!("{ONE_KEPT}{}", store.presets.len() - 1) }),
        "apply" if ours(page) => json!({ "toast": l.t("The layout is in place", "Раскладка применена"), "back": true }),
        "delete" if ours(page) => json!({ "toast": l.t("Deleted", "Удалено"), "back": true }),
        _ => return None,
    })
}

/// Everything a layout changes.
fn lines(l: &Say, layout: &Layout) -> Vec<Value> {
    let info = |label: String, value: String| json!({ "type": "info", "label": label, "value": value });
    let mut all: Vec<Value> = BUTTONS.iter().filter_map(|b| Some(info(l.place(b.0), does(l, layout, b.0, b.1)?))).collect();
    all.extend(PADS.iter().rev().filter_map(|id| layout.pads.get(*id).map(|r| info(pad_name(l, id).to_owned(), l.t(r.of().2, r.of().3).to_owned()))));
    if layout.gyro.when() != When::Never {
        all.push(info(l.t("Aiming by turning the pad", "Прицел поворотом геймпада").to_owned(), layout.gyro.words(l)));
    }
    if !layout.ring.items.is_empty() {
        all.push(info(l.t("Hotkeys in a ring", "Меню хоткеев").to_owned(), layout.ring.items.iter().map(|h| h.title(l)).collect::<Vec<_>>().join(", ")));
    }
    all
}

pub(super) fn page(l: &Say, page: &str, store: &Store, front: Option<&Front>) -> Value {
    let f = whom(store, front);
    let whose = f.map_or_else(|| l.t("All games", "Все игры").to_owned(), |f| f.name.clone());
    let layout = held(store, f);
    let now = layout.bare();
    let same = |x: &Layout| if *x == now { l.t("In use", "Сейчас") } else { "" };
    let title = l.t("Layout presets", "Пресеты раскладок");
    if page != KEPT {
        let Some((own, kept)) = find(store, page) else {
            return json!({ "title": title, "items": [{ "type": "text", "text": l.t("Deleted.", "Удалён.") }] });
        };
        let r = READY.iter().find(|r| page.strip_prefix(ONE_KEPT) == Some(r.0));
        let name = r.map_or_else(|| own.map(|i| store.presets[i].name.clone()).unwrap_or_default(), |r| l.t(r.1.0, r.1.1).to_owned());
        let mut items = vec![json!({ "type": "button", "id": "apply", "label": format!("{}: {whose}", l.t("Use for", "Применить к")), "text": l.t("Use", "Применить"), "disabled": kept == now,
            "hint": if kept == now { l.t("It is the layout now", "Эта раскладка уже стоит") } else { l.t("The layout there is now can be brought back", "Нынешнюю раскладку потом можно вернуть") } })];
        if f.is_some_and(|f| layout.who == "steam" || (f.steam && layout.who != "shell")) {
            items.push(json!({ "type": "text", "text": l.t(
                "Steam rules this game's layout: to have a preset hold, choose the shell in \"Who rules the layout\".",
                "Раскладкой этой игры управляет Steam. Чтобы пресет действовал, выбери «Оболочка» в пункте «Кто управляет раскладкой».") }));
        }
        if own.is_some() {
            items.push(json!({ "type": "input", "id": "name", "label": l.t("Name", "Название"), "value": name }));
        }
        items.push(json!({ "type": "header", "text": l.t("What is in it", "Что в нём") }));
        items.extend(lines(l, &kept));
        if own.is_some() {
            items.push(json!({ "type": "header", "text": l.t("The preset", "Пресет") }));
            items.push(json!({ "type": "button", "id": "over", "label": l.t("Write the current layout here", "Записать сюда текущую раскладку"), "hint": whose, "text": l.t("Write", "Записать"), "disabled": kept == now || now == Layout::default() }));
            items.push(json!({ "type": "button", "id": "delete", "label": l.t("Delete the preset", "Удалить пресет"), "hint": l.t("Games that use it keep their layouts", "В играх, где он применён, раскладка останется"), "text": l.t("Delete", "Удалить"), "danger": true }));
        }
        return json!({ "title": name, "items": items });
    }
    let mut items = vec![json!({ "type": "button", "id": "save", "label": l.t("Keep the current layout", "Сохранить текущую раскладку"), "text": l.t("Keep", "Сохранить"), "disabled": now == Layout::default(),
        "hint": if now == Layout::default() { l.t("Nothing is changed in it yet", "В ней пока ничего не изменено").to_owned() } else { whose.clone() } })];
    if let Some(key) = last(store, front) {
        let of = if key == COMMON { l.t("All games", "Все игры").to_owned() } else { whose.clone() };
        items.push(json!({ "type": "button", "id": "undo", "label": l.t("Bring the previous layout back", "Вернуть прежнюю раскладку"), "hint": of, "text": l.t("Bring back", "Вернуть") }));
    }
    if !store.presets.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Yours", "Свои") }));
        items.extend(store.presets.iter().enumerate().map(|(i, k)| json!({ "type": "link", "page": format!("{ONE_KEPT}{i}"), "label": k.name, "value": same(&k.layout) })));
    }
    items.push(json!({ "type": "header", "text": l.t("Ready ones", "Готовые") }));
    items.extend(READY.iter().map(|r| json!({ "type": "link", "page": format!("{ONE_KEPT}{}", r.0), "label": l.t(r.1.0, r.1.1), "hint": l.t(r.2.0, r.2.1), "value": same(&ready(r)) })));
    json!({ "title": format!("{title}: {whose}"), "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say() -> Say {
        Say { lang: Lang(true), style: Style::Xbox, auto: false }
    }

    fn game(class: &str) -> Front {
        Front { class: class.into(), name: class.to_uppercase(), game: true, steam: false, sony: false }
    }

    #[test]
    fn ready_ones_are_whole() {
        for r in &READY {
            let x = ready(r);
            assert_eq!(x.map().len(), x.buttons.len(), "{}", r.0);
            assert!(x.sticks.iter().all(|(id, t)| button(id).is_some_and(stick) && t.mode().0 == t.mode), "{}", r.0);
            assert!(x != Layout::default() && x.bare() == x && !lines(&say(), &x).is_empty());
            // Every game has its menu and its way out.
            assert!(x.buttons.is_empty() || x.buttons.values().any(|t| t == "key:KEY_ESC"), "{}", r.0);
        }
    }

    #[test]
    fn used_and_taken_back() {
        let mut s = Store::default();
        s.all.buttons.insert("a".into(), "pad:b".into());
        s.all.who = "shell".into();
        let common = s.all.clone();
        let (g, h) = (game("g"), game("h"));
        let one = format!("{ONE_KEPT}keyboard");
        super::super::change(&mut s, Some(g.clone()), &one, "apply", &Value::Null).unwrap();
        // The game's own now; the common one is as it was.
        assert_eq!((&s.all, s.apps["g"].name.as_str(), s.apps["g"].layout.who.as_str()), (&common, "G", "shell"));
        assert_eq!(s.apps["g"].layout.bare(), ready(&READY[0]));
        assert!(page(&say(), KEPT, &s, Some(&g)).to_string().contains("Сейчас"));
        assert!(!page(&say(), KEPT, &s, Some(&h)).to_string().contains("\"undo\""));
        // Back: it had none; and there again.
        change(&mut s, Some(&g), KEPT, "undo", &Value::Null).unwrap();
        assert!(s.apps.is_empty());
        change(&mut s, Some(&g), KEPT, "undo", &Value::Null).unwrap();
        assert_eq!(s.apps["g"].layout.bare(), ready(&READY[0]));
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        // What was reset or let go of comes back too.
        for (id, v) in [("clear", Value::Null), ("pin", json!(false))] {
            super::super::change(&mut s, Some(g.clone()), PAGE, id, &v).unwrap();
            assert_ne!(held(&s, Some(&g)).bare(), ready(&READY[0]));
            change(&mut s, Some(&g), KEPT, "undo", &Value::Null).unwrap();
            assert_eq!(held(&s, Some(&g)).bare(), ready(&READY[0]), "{id}");
        }
        // With no game in front: the common one.
        change(&mut s, None, &format!("{ONE_KEPT}gyro"), "apply", &Value::Null).unwrap();
        assert_eq!((s.all.bare(), s.all.who.as_str()), (ready(&READY[1]), "shell"));
        // A game that goes by it can take that back as well.
        change(&mut s, Some(&h), KEPT, "undo", &Value::Null).unwrap();
        assert_eq!((&s.all, s.apps.len()), (&common, 1));
        assert!(change(&mut Store::default(), None, KEPT, "undo", &Value::Null).is_err());
    }

    #[test]
    fn ones_own() {
        let l = say();
        let mut s = Store::default();
        let (g, h) = (game("g"), game("h"));
        assert!(change(&mut s, Some(&g), KEPT, "save", &Value::Null).is_err());
        s.all.buttons.insert("x".into(), "key:KEY_M".into());
        s.all.who = "both".into();
        change(&mut s, Some(&g), KEPT, "save", &Value::Null).unwrap();
        change(&mut s, Some(&g), KEPT, "save", &Value::Null).unwrap();
        assert_eq!(answer(&l, KEPT, "save", &s).unwrap()["open"], "buttons:preset:1");
        assert_eq!((s.presets[1].name.as_str(), s.presets[1].layout.who.as_str()), ("Пресет 2", ""));
        let one = "buttons:preset:0";
        change(&mut s, None, one, "name", &json!("  Мой ")).unwrap();
        change(&mut s, None, one, "name", &json!(" ")).unwrap();
        s.all.buttons.clear();
        change(&mut s, Some(&h), one, "apply", &Value::Null).unwrap();
        assert_eq!(s.apps["h"].layout.buttons["x"], "key:KEY_M");
        let p = page(&l, one, &s, Some(&h));
        assert!(p["title"] == "Мой" && p.to_string().contains("→ Клавиша M"), "{p}");
        s.apps.get_mut("h").unwrap().layout.buttons.insert("y".into(), "none".into());
        change(&mut s, Some(&h), one, "over", &Value::Null).unwrap();
        assert_eq!(s.presets[0].layout.buttons.len(), 2);
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        change(&mut s, None, one, "delete", &Value::Null).unwrap();
        assert_eq!((s.presets.len(), s.apps.len()), (1, 1));
        // The ready ones stay as they are.
        assert!(change(&mut s, None, "buttons:preset:gyro", "delete", &Value::Null).is_err());
        assert!(change(&mut s, None, "buttons:preset:7", "apply", &Value::Null).is_err());
    }
}
