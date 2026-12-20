// Runs inside Steam's interface (SharedJSContext), put there by
// pad-shell-steam. Steam draws each notification into a small window of its
// own; here it is read as drawn (so in the user's language), handed over and
// taken away. Anything not understood is left for Steam to show.
(() => {
  const N = window.NotificationStore, P = window.g_PopupManager;
  if (!N || !P?.AddPopupCreatedCallback) return "unknown";
  if (window.__padShell) window.__padShell.stop();
  let last = Date.now(), gone = false, count = 0;
  const acts = new Map();
  // Nobody asks any more (the helper died): Steam shows them again.
  const alive = () => !gone && Date.now() - last < 12000;
  const wait = ms => new Promise(f => setTimeout(f, ms));
  // The notification a window draws, and what puts it away. By then Steam
  // has crossed it off its lists, but the component still holds both.
  const held = doc => {
    for (const el of doc.querySelectorAll("*")) {
      const k = Object.keys(el).find(k => k.startsWith("__reactFiber$"));
      if (!k) continue;
      let note, away;
      for (let f = el[k], i = 0; f && i < 80; f = f.return, i++) {
        const q = f.memoizedProps;
        if (q?.notification?.eType !== undefined) note ??= q.notification;
        if (note && typeof q?.onDismiss === "function") { away = q.onDismiss; break; }
      }
      return { note, away };
    }
    return {};
  };

  const lines = text => {
    const out = [];
    let join = false;
    for (const l of text.split("\n")) {
      const t = l.trim();
      if (t) join ? out.push(out.pop() + " " + t) : out.push(t);
      // "is playing " and the game's name below it are one line.
      join = !!t && /[ \u00a0]$/.test(l) && out.length > 1;
    }
    return out;
  };

  const picture = async doc => {
    const img = [...doc.images].find(i => i.src);
    if (!img) return "";
    try {
      const b = await createImageBitmap(await (await fetch(img.src)).blob());
      const c = document.createElement("canvas"), s = Math.min(b.width, b.height);
      c.width = c.height = 96;
      c.getContext("2d").drawImage(b, (b.width - s) / 2, (b.height - s) / 2, s, s, 0, 0, 96, 96);
      return c.toDataURL("image/png").split(",")[1] || "";
    } catch { return ""; }
  };

  // What a click on it does, to be done later when the window is gone.
  const action = doc => {
    for (const el of doc.querySelectorAll("[role=button], .Focusable")) {
      const k = Object.keys(el).find(k => k.startsWith("__reactProps$"));
      const f = k && (el[k].onClick || el[k].onActivate);
      if (f) return () => f({ preventDefault() {}, stopPropagation() {}, currentTarget: el, target: el, nativeEvent: {}, button: 0, detail: 1 });
    }
  };

  const came = async p => {
    const m = /^notificationtoasts_(?:uid(\d+)-)?(.+?)(?:_desktop)?$/.exec(p?.m_strName ?? "");
    if (!m || !alive()) return;
    let root;
    const back = () => { if (root) root.style.opacity = ""; };
    try {
      let text = "", doc;
      for (let i = 0; i < 100; i++) {
        doc = p.m_popup?.document;
        if (doc?.documentElement) {
          root = doc.documentElement;
          root.style.opacity = "0";
          if (!doc.getElementById("pad-shell")) {
            // Headings shouted by the style, not by the words.
            const css = doc.createElement("style");
            css.id = "pad-shell";
            css.textContent = "* { text-transform: none !important }";
            doc.head?.append(css);
          }
          const now = doc.body?.innerText ?? "";
          if (now.trim() && now === text) break;
          text = now;
        }
        await wait(30);
      }
      const [title, ...body] = lines(text), { note, away } = doc ? held(doc) : {};
      // 33: the overlay's own "press Shift+Tab", of no use outside the game.
      if (!title || !note || note.eType === 33 || !alive()) return back();
      const pic = await Promise.race([picture(doc), wait(1500).then(() => "")]);
      const id = ++count, act = action(doc);
      if (act) acts.set(id, act);
      acts.delete(id - 50);
      let minor = false;
      // Only a step towards an achievement.
      try { minor = note.eType === 5 && !note.data.achieved(); } catch {}
      window.__padShellSend(JSON.stringify({ id, kind: note.eType, game: !!m[1], minor, title, body: body.join("\n"), pic, opens: !!act }));
      // Else it goes by itself, unseen.
      try { away?.(note); } catch {}
    } catch (e) { back(); }
  };

  const reg = P.AddPopupCreatedCallback(p => { came(p); });
  window.__padShell = {
    beat() { last = Date.now(); },
    open(id) { const a = acts.get(id); acts.delete(id); if (a) a(); },
    stop() {
      gone = true;
      try { typeof reg === "function" ? reg() : (reg?.Unregister ?? reg?.unregister)?.call(reg); } catch {}
      delete window.__padShell;
    },
  };
  return "ok";
})()
