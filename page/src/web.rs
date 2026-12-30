//! The browser glue: app.js's DOM, socket, storage, timer and event code, wired to the page
//! modules. Everything that decides lives in those modules; this file only moves values
//! between them and the browser.
//!
//! One [`App`] holds the connection, the input state and the [`Page`] (the host both of them
//! drive). Every browser callback borrows it with `try_borrow_mut` and drops the event when it
//! is already borrowed: that only happens when the browser runs a handler synchronously inside
//! another one (the text box's `blur` while `close_editor` hides it, which has nothing left to
//! do by then). The name and colour `change` events, which a panel closing inside another
//! handler fires the same way, are not dropped: [`with_soon`] runs them once it returns. While `conn.handle` runs the page cannot read `conn`, so the page keeps copies
//! of the fields it needs ([`App::sync`]) and the panels that read `conn` are drawn after the
//! dispatch ([`App::after`]). A private board's frames go to an outbox that
//! [`App::pump`] answers once the dispatch is over, so `conn.handle` never recurses.
//!
//! Names and other text from people only ever reach the page through `textContent`, inside a
//! `<bdi>` where they sit in a sentence. Positions are set one style property at a time: a
//! strict `style-src` refuses `cssText`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexSet;
use js_sys::{Array, Function, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    AddEventListenerOptions, Blob, BlobPropertyBag, CanvasRenderingContext2d, Document, Element,
    Event, EventTarget, HtmlAnchorElement, HtmlButtonElement, HtmlCanvasElement, HtmlElement,
    HtmlInputElement, HtmlTextAreaElement, KeyboardEvent, MessageEvent, MouseEvent, PointerEvent,
    RequestInit, Response, Storage, StorageEvent, Url, WebSocket, WheelEvent, Window,
};

use crate::ask::{ask_key, Answer, AskKey, ShareGate};
use crate::colour;
use crate::fx::{Fx, Paper};
use crate::geom::{self, FONT, LINE_HEIGHT, PING_COLOR, PING_MS};
use crate::hold::{self, Hold};
use crate::input::{self, Editor, Input, Key, Kind, Net, Overlay, Pen, Ptr, Tool, Wheel};
use crate::lag::{self, Meter};
use crate::local::{self, Local, Route, Save, LOCAL_KEY, SHARING_KEY};
use crate::model::{Board, Live};
use crate::names;
use crate::net::{self, Conn, Made, Then, Timer};
use crate::proto::{In, Item, Layer, LayerInfo, Out, ShelfEntry};
use crate::render::{self, Bounds, Redraw, Step, BUDGET_MS, MOVE_BUDGET_MS};
use crate::shape::{BoxKind, Dash, Heads, Scene, Shape, Style};
use crate::unsent;
use crate::view::{Grid, View, V, WW, WX, WY};

/// How long a ping from someone else lights the people button.
const NUDGE_MS: i32 = 20_000;
/// Glows drawn at once: quick strokes for the whole life of a glow fit; past it the oldest goes.
const MAX_PINGS: usize = 24;
/// How long another person's pointer stays after it last moved.
const CURSOR_MS: f64 = 3000.0;
/// A-250: where a chosen diagram waits (as board JSON) for the board made for it to open.
const IMPORT_KEY: &str = "wb.import.";

/// How often a private board is written to storage.
const SAVE_MS: i32 = 1500;
/// The Web Lock that makes one tab the private board's writer.
const LOCK: &str = "wb.local";
/// A sheet preview's size.
const PV_W: u32 = 256;
const PV_H: u32 = 144;

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
    /// The pen lag meter (A-185), there only when the page was opened with `?lag=1`. It lives
    /// outside the app so that a clock reading never waits on the app: see [`meter`].
    static LAG: RefCell<Option<Meter>> = const { RefCell::new(None) };
    /// A finger held down on the board (iOS fires no `contextmenu`): timer, pointer id, x, y.
    static HOLD: Cell<(i32, i32, f64, f64)> = const { Cell::new((0, -1, 0.0, 0.0)) };
}

/// A still finger this long opens the same menu as a right-click.
const LONG_PRESS_MS: i32 = 500;
/// A finger that moves this many CSS px is not holding.
const LONG_PRESS_SLOP: f64 = 10.0;

fn long_press_cancel() {
    let (t, ..) = HOLD.with(Cell::get);
    clear_timeout(t);
    HOLD.with(|h| h.set((0, -1, 0.0, 0.0)));
}

/// Run `f` on the app, then [`App::after`]. `None` (the event is dropped) when the app is
/// busy: a handler the browser ran inside another one.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let app = APP.with(|a| a.borrow().clone())?;
    let mut a = app.try_borrow_mut().ok()?;
    a.sync();
    let r = f(&mut a);
    a.after();
    Some(r)
}

/// [`with`] for an event that must not be lost, such as a `change` that the browser fires
/// inside another handler when that handler hides a panel and blurs its input. When the app
/// is busy it runs once the current handler has returned.
fn with_soon(f: impl FnOnce(&mut App) + 'static) {
    let busy = APP.with(|a| {
        a.borrow()
            .as_ref()
            .is_some_and(|app| app.try_borrow_mut().is_err())
    });
    if busy {
        timeout(0, move || {
            with(f);
        });
    } else {
        with(f);
    }
}

/// Run `f` on the pen lag meter. `None`, and nothing happens, unless the page was opened with
/// `?lag=1`: the meter's hooks sit on the drawing path, and with the meter off each of them is
/// this one check. `f` only tells the meter something: it never reaches for the app.
fn meter<R>(f: impl FnOnce(&mut Meter) -> R) -> Option<R> {
    LAG.with(|m| m.try_borrow_mut().ok()?.as_mut().map(f))
}

// ---- small browser helpers ----------------------------------------------------

fn win() -> Window {
    web_sys::window().expect("a window")
}

fn doc() -> Document {
    win().document().expect("a document")
}

fn by_id<T: JsCast>(id: &str) -> Option<T> {
    doc().get_element_by_id(id)?.dyn_into::<T>().ok()
}

fn html(id: &str) -> Option<HtmlElement> {
    by_id::<HtmlElement>(id)
}

fn set_hidden(id: &str, hidden: bool) {
    if let Some(e) = html(id) {
        e.set_hidden(hidden);
    }
}

fn is_hidden(id: &str) -> bool {
    html(id).is_none_or(|e| e.hidden())
}

fn set_text(id: &str, text: &str) {
    if let Some(e) = doc().get_element_by_id(id) {
        e.set_text_content(Some(text));
    }
}

fn css(e: &HtmlElement, prop: &str, value: &str) {
    let _ = e.style().set_property(prop, value);
}

/// The hand's cursor: grab while Space is held, grabbing while a pan drag is live.
/// The eraser's outline (`#eraserRing`): at the pointer, the eraser's size, while the eraser is
/// the tool; hidden otherwise. `None` hides it.
fn eraser_ring(page: &Page, p: Option<&Ptr>) {
    let Some(r) = by_id::<HtmlElement>("eraserRing") else {
        return;
    };
    let d = p.and_then(|p| {
        input::eraser_ring(&input::Host::pen(page), &page.view, p).map(|d| (p.x, p.y, d))
    });
    match d {
        Some((x, y, d)) => {
            let st = r.style();
            let _ = st.set_property("left", &format!("{x}px"));
            let _ = st.set_property("top", &format!("{y}px"));
            let _ = st.set_property("width", &format!("{d}px"));
            let _ = st.set_property("height", &format!("{d}px"));
            r.set_hidden(false);
        }
        None => r.set_hidden(true),
    }
}

fn mark_pan(inp: &Input, page: &Page) {
    toggle(&page.d.body, "space", inp.space_down);
    toggle(&page.d.body, "panning", inp.drag.is_some());
}

/// The room kept above the page for the toolbar on a narrow window.
const TOP_INSET_PX: f64 = 56.0;

fn toggle(e: &Element, class: &str, on: bool) {
    let _ = e.class_list().toggle_with_force(class, on);
}

/// A-249 v0.5.13: on a narrow screen the `...` button opens and closes the folded tools
/// (CSS: `#bar.open .more`).
fn toggle_more_tools() {
    if let (Some(bar), Some(btn)) = (html("bar"), html("moreBtn")) {
        let open = !bar.class_list().contains("open");
        toggle(&bar, "open", open);
        attr(&btn, "aria-expanded", if open { "true" } else { "false" });
    }
}

/// A-142: the tools are drawn dimmed for a viewer and before the hello. `pointer-events: none`
/// does not stop Tab or Enter, so they are also `inert` (no focus, no activation) until edit.
fn lock_tools(edit: bool) {
    if let Ok(all) = doc().query_selector_all("#bar .tools") {
        for i in 0..all.length() {
            if let Some(e) = all.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                if edit {
                    let _ = e.remove_attribute("inert");
                } else {
                    attr(&e, "inert", "");
                }
            }
        }
    }
}

fn attr(e: &Element, name: &str, value: &str) {
    let _ = e.set_attribute(name, value);
}

/// `el(tag, cls, text)`.
fn el(tag: &str, class: Option<&str>, text: Option<&str>) -> HtmlElement {
    let e: HtmlElement = doc()
        .create_element(tag)
        .expect("an element")
        .unchecked_into();
    if let Some(c) = class {
        e.set_class_name(c);
    }
    if let Some(t) = text {
        e.set_text_content(Some(t));
    }
    e
}

/// A name, isolated so a right-to-left name cannot reorder the text round it.
fn bdi(name: &str) -> HtmlElement {
    el("bdi", None, Some(name))
}

fn button(text: &str) -> HtmlElement {
    let b = el("button", None, Some(text));
    attr(&b, "type", "button");
    b
}

fn clear(e: &Element) {
    e.set_text_content(None);
}

/// How long after the first press of the bin a second press crumples the board.
const CRUMPLE_CONFIRM_MS: f64 = 5000.0;

fn now() -> f64 {
    win().performance().map_or(0.0, |p| p.now())
}

fn random() -> f64 {
    js_sys::Math::random()
}

/// A number field of a JavaScript object (`clientX` is fractional, unlike web-sys's `i32`).
fn num(o: &JsValue, k: &str) -> f64 {
    Reflect::get(o, &JsValue::from_str(k))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

/// `Number(s)`.
fn js_number(s: &str) -> f64 {
    JsValue::from_str(s).unchecked_into_f64()
}

fn timeout(ms: i32, f: impl FnOnce() + 'static) -> i32 {
    let cb = Closure::once_into_js(f);
    win()
        .set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms)
        .unwrap_or(0)
}

fn clear_timeout(id: i32) {
    if id != 0 {
        win().clear_timeout_with_handle(id);
    }
}

fn raf(f: impl FnOnce() + 'static) {
    let cb = Closure::once_into_js(f);
    let _ = win().request_animation_frame(cb.unchecked_ref());
}

/// `p.then(ok, err)`. The callback that never runs is leaked with its closure.
fn then(p: &JsValue, ok: impl FnOnce(JsValue) + 'static, err: impl FnOnce(JsValue) + 'static) {
    let Ok(t) = Reflect::get(p, &JsValue::from_str("then")) else {
        return;
    };
    let Some(t) = t.dyn_ref::<Function>() else {
        return;
    };
    let _ = t.call2(p, &Closure::once_into_js(ok), &Closure::once_into_js(err));
}

fn listen(t: &EventTarget, ev: &str, f: impl FnMut(Event) + 'static) {
    let c = Closure::<dyn FnMut(Event)>::new(f);
    let _ = t.add_event_listener_with_callback(ev, c.as_ref().unchecked_ref());
    c.forget();
}

/// A listener that may call `preventDefault` on a scroll-like event.
fn listen_active(t: &EventTarget, ev: &str, f: impl FnMut(Event) + 'static) {
    let c = Closure::<dyn FnMut(Event)>::new(f);
    let o = AddEventListenerOptions::new();
    o.set_passive(false);
    let _ = t.add_event_listener_with_callback_and_add_event_listener_options(
        ev,
        c.as_ref().unchecked_ref(),
        &o,
    );
    c.forget();
}

fn listen_id(id: &str, ev: &str, f: impl FnMut(Event) + 'static) {
    if let Some(e) = doc().get_element_by_id(id) {
        listen(&e, ev, f);
    }
}

/// The closest element to the event's target matching `sel`.
fn closest(e: &Event, sel: &str) -> Option<Element> {
    e.target()?.dyn_into::<Element>().ok()?.closest(sel).ok()?
}

/// Offer `text` as a file to keep.
fn download(name: &str, mime: &str, text: &str) {
    let parts = Array::of1(&JsValue::from_str(text));
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let Ok(blob) = Blob::new_with_str_sequence_and_options(&parts, &bag) else {
        return;
    };
    let Ok(url) = Url::create_object_url_with_blob(&blob) else {
        return;
    };
    let a = el("a", None, None);
    if let Some(a) = a.dyn_ref::<HtmlAnchorElement>() {
        a.set_href(&url);
        a.set_download(name);
        a.click();
    }
    let _ = Url::revoke_object_url(&url);
}

fn ctx2d(c: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    c.get_context("2d").ok()??.dyn_into().ok()
}

fn canvas() -> HtmlCanvasElement {
    doc()
        .create_element("canvas")
        .expect("a canvas")
        .unchecked_into()
}

fn storage() -> Option<Storage> {
    win().local_storage().ok().flatten()
}

/// `recall`: localStorage only.
fn recall(k: &str) -> Option<String> {
    storage()?.get_item(k).ok().flatten()
}

/// `remember`: localStorage only; a full or blocked storage is ignored.
fn remember(k: &str, v: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(k, v);
    }
}

fn origin() -> String {
    win().location().origin().unwrap_or_default()
}

/// Put `path` in the address bar. The pen lag meter's flag stays on it: see [`lag::keep`].
fn replace_path(path: &str) {
    let path = lag::keep(path, &win().location().search().unwrap_or_default());
    if let Ok(h) = win().history() {
        let _ = h.replace_state_with_url(&JsValue::NULL, "", Some(&path));
    }
}

/// `random().toString(36).slice(2, 12) + Date.now().toString(36)`.
fn new_id() -> String {
    let r: String = js_sys::Number::from(random())
        .to_string(36)
        .map(String::from)
        .unwrap_or_default();
    let t: String = js_sys::Number::from(js_sys::Date::now())
        .to_string(36)
        .map(String::from)
        .unwrap_or_default();
    let head: String = r.chars().skip(2).take(10).collect();
    head + &t
}

fn ptr_of(e: &PointerEvent) -> Ptr {
    Ptr {
        id: e.pointer_id(),
        kind: match e.pointer_type().as_str() {
            "pen" => Kind::Pen,
            "touch" => Kind::Touch,
            _ => Kind::Mouse,
        },
        button: e.button(),
        buttons: e.buttons(),
        pressure: e.pressure() as f64,
        x: num(e, "clientX"),
        y: num(e, "clientY"),
        primary: e.is_primary(),
        shift: e.shift_key(),
    }
}

/// `e.getCoalescedEvents()`, where the browser has it.
fn coalesced(e: &PointerEvent) -> Vec<Ptr> {
    let Ok(f) = Reflect::get(e, &JsValue::from_str("getCoalescedEvents")) else {
        return vec![];
    };
    let Some(f) = f.dyn_ref::<Function>() else {
        return vec![];
    };
    let Ok(a) = f.call0(e) else { return vec![] };
    let Ok(a) = a.dyn_into::<Array>() else {
        return vec![];
    };
    a.iter()
        .filter_map(|v| v.dyn_into::<PointerEvent>().ok())
        .map(|p| ptr_of(&p))
        .collect()
}

// ---- the page -----------------------------------------------------------------

/// A ping on screen. Shared between `pings`, `lastPing` and the nudge, as app.js shared the
/// object: a jump restarts its glow everywhere.
struct Ping {
    l: Option<Layer>,
    k: String,
    pts: Vec<f64>,
    t0: Cell<f64>,
    bb: [f64; 4],
}

/// One ping's glow on the page, and what it was drawn from.
struct Glow {
    of: Rc<Ping>,
    t0: f64,
    c: String,
    /// Where it is, in screen pixels: left, top, width, height.
    at: [f64; 4],
    /// Canvas pixels to a screen pixel.
    s: f64,
    /// The view its line was drawn in: left, top, screen pixels to a board unit. A line that runs
    /// past both sides of the screen keeps its box when the view moves along it.
    view: [f64; 3],
    el: HtmlElement,
}

/// A ping's glow as two canvases, the light that pulses under the line that does not, in a box that fades.
fn build_glow(
    p: &Rc<Ping>,
    c: String,
    at: [f64; 4],
    s: f64,
    corner: (f64, f64),
    k: f64,
) -> Option<Glow> {
    let el: HtmlElement = doc().create_element("div").ok()?.dyn_into().ok()?;
    let _ = el.set_attribute("class", "glow");
    // the light has no sharp edge: one canvas pixel to a screen pixel is enough for it
    let layer = |s: f64| -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
        let cv = canvas();
        cv.set_width((at[2] * s).ceil() as u32);
        cv.set_height((at[3] * s).ceil() as u32);
        let ctx = ctx2d(&cv)?;
        let _ = ctx.set_transform(s, 0.0, 0.0, s, -at[0] * s, -at[1] * s);
        ctx.set_line_cap("round");
        ctx.set_line_join("round");
        ctx.set_stroke_style_str(&c);
        ctx.set_fill_style_str(&c);
        ctx.begin_path();
        ctx.move_to((p.pts[0] - corner.0) * k, (p.pts[1] - corner.1) * k);
        let mut i = 3;
        while i + 1 < p.pts.len() {
            ctx.line_to((p.pts[i] - corner.0) * k, (p.pts[i + 1] - corner.1) * k);
            i += 3;
        }
        Some((cv, ctx))
    };
    let (under, ctx) = layer(s.min(1.0))?;
    // drawn at the top of the pulse; app.css takes it down and up again
    for (width, share) in geom::PING_HALO {
        ctx.set_global_alpha(share);
        ctx.set_line_width(width);
        ctx.stroke();
    }
    ctx.set_global_alpha(0.35);
    ctx.set_line_width(14.0);
    ctx.stroke();
    let (over, ctx) = layer(s)?;
    ctx.set_line_width(4.0);
    ctx.stroke();
    // the letter, on a disc at the shape's top left
    let (x, y, r) = ((p.bb[0] - corner.0) * k, (p.bb[1] - corner.1) * k, 13.0);
    for (more, share) in geom::PING_DISC_HALO {
        ctx.set_global_alpha(share);
        ctx.begin_path();
        let _ = ctx.arc(x, y, r + more, 0.0, std::f64::consts::PI * 2.0);
        ctx.fill();
    }
    ctx.set_global_alpha(1.0);
    ctx.begin_path();
    let _ = ctx.arc(x, y, r, 0.0, std::f64::consts::PI * 2.0);
    ctx.fill();
    ctx.set_fill_style_str("#fff");
    ctx.set_font(&format!("700 15px {FONT}"));
    ctx.set_text_align("center");
    ctx.set_text_baseline("middle");
    let _ = ctx.fill_text(&p.k, x, y + 1.0);

    // both run from when the ping came, so a glow drawn anew carries on where it was
    let age = now() - p.t0.get();
    let beat = 170.0 * std::f64::consts::PI;
    css(&el, "animation-delay", &format!("{:.0}ms", -age));
    css(&el, "left", &format!("{}px", at[0]));
    css(&el, "top", &format!("{}px", at[1]));
    css(&el, "width", &format!("{}px", at[2]));
    css(&el, "height", &format!("{}px", at[3]));
    let _ = under.style().set_property(
        "animation-delay",
        &format!("{:.0}ms", -((age + beat / 2.0) % (beat * 2.0))),
    );
    el.append_child(&under).ok()?;
    el.append_child(&over).ok()?;
    Some(Glow {
        of: p.clone(),
        t0: p.t0.get(),
        c,
        at,
        s,
        view: [corner.0, corner.1, k],
        el,
    })
}

/// The elements the page keeps at hand.
struct Dom {
    body: HtmlElement,
    /// The diagram: shapes, arrows and text.
    base: HtmlCanvasElement,
    /// The handwriting, above the diagram. The eraser erases here and paints nowhere, so the
    /// paper and its grid, which are under both canvases, are out of its reach.
    ink: HtmlCanvasElement,
    live: HtmlCanvasElement,
    /// Where a sliced redraw is drawn before it is shown: one buffer for each finished canvas.
    spare: HtmlCanvasElement,
    spare_ink: HtmlCanvasElement,
    bctx: CanvasRenderingContext2d,
    ictx: CanvasRenderingContext2d,
    lctx: CanvasRenderingContext2d,
    sctx: CanvasRenderingContext2d,
    sictx: CanvasRenderingContext2d,
    board: HtmlElement,
    paper: HtmlElement,
    ta: HtmlTextAreaElement,
    toast: HtmlElement,
    msg: HtmlElement,
    status: HtmlElement,
    who: HtmlElement,
    /// The socket handlers, made once; each socket carries its number as `wbSock`.
    on_open: Function,
    on_message: Function,
    on_close: Function,
}

/// The host: the board, the view and everything on screen.
pub struct Page {
    board: Board,
    view: View,
    redraw: Redraw,
    bounds: Bounds,
    local: Local,
    mine: Vec<String>,
    hidden: IndexSet<Layer>,
    /// A frame is asked for to draw the board at the view it has moved to (A-278).
    move_frame: bool,
    /// The canvases were redrawn while the view moved, on the scene as it stood: `settle`
    /// draws them once more from the board.
    view_drawn: bool,
    /// Where the shapes are, rebuilt from the board when `scene_dirty`.
    scene: Scene,
    scene_dirty: bool,
    /// The shape tool's ghost and anchor dots, drawn on the live canvas.
    over: Option<Overlay>,

    // copies of the connection's fields ([`App::sync`])
    edit: bool,
    me: Option<Layer>,
    is_local: bool,
    online: bool,
    ready: bool,
    key: String,
    people: i64,
    on: Vec<Layer>,

    tool: Tool,
    color: Option<String>,
    my_color: Option<String>,
    /// The colour menu is picking the fill (the back circle) rather than the line colour.
    fill_slot: bool,
    /// What the selected item looks like: the toolbar circles show it, not the tool colours.
    sel_look: Option<input::SelLook>,
    /// With a gradient set, the colour menu edits its second colour (else its first).
    grad_to: bool,
    /// Colours picked, newest first, at most [`colour::RECENT`] (not mine, which leads the row).
    recent: Vec<String>,
    picker: colour::Picker,
    width: f64,
    fill: bool,
    /// "Also erase into shapes": the eraser reaches shapes, arrows and text too. Off in every
    /// new session, because the eraser is for handwriting (the grid it never reaches).
    erase_all: bool,
    /// Lines ripple where they cross: this viewer's choice, remembered, off until asked for.
    hop: bool,
    /// Select a box or line when it is drawn (just for this viewer; localStorage).
    auto_select: bool,
    /// The eraser strokes in progress that have erased from the canvases. One that ends
    /// without becoming an item (dropped, undone, cut off) gives back what it erased.
    erasing: HashSet<String>,
    /// The toolbar's press and hold, and the timer of the press that is waiting.
    hold: Hold,
    hold_timer: i32,
    heads: Heads,
    /// New lines are bent (A-251).
    bent: bool,
    grid: Grid,
    /// The style new items get (line style, fill colour, bold/italic).
    style: Style,
    /// The shape menu's last pick, which the shape button shows and returns to.
    shape_pick: Tool,
    /// What the Group button does now (from the selection).
    can_group: bool,
    can_ungroup: bool,
    /// The share question; nothing reaches the relay until it is answered Share.
    ask: ShareGate,
    my_name: String,
    my_hue: Option<f64>,

    /// A private board's frames, for [`App::pump`].
    outbox: Vec<Out>,
    /// A-250: the items of an imported diagram, waiting for the new board to be ready.
    import: Vec<Item>,
    /// The storage key the waiting diagram is kept under until it is drawn (v0.5.7: not removed
    /// before the board is ready, so a reload in between does not lose it).
    import_key: Option<String>,
    // panels drawn by [`App::after`]
    who_dirty: bool,
    share_dirty: bool,
    shelf_dirty: bool,
    label_dirty: bool,

    shelf: Vec<ShelfEntry>,
    previews: HashMap<i64, HtmlCanvasElement>,
    pings: Vec<Rc<Ping>>,
    /// Other people's pointers: layer, board point, when it came. Never stored; one is
    /// shown for `CURSOR_MS` after its last move.
    cursors: Vec<(Layer, f64, f64, f64)>,
    /// When my own pointer was last sent.
    cursor_sent: f64,
    last_ping: HashMap<Option<Layer>, Rc<Ping>>,
    nudge: Option<Rc<Ping>>,
    nudge_timer: i32,
    ping_loop: bool,
    glows: Vec<Glow>,
    /// The view the glows were drawn at.
    glow_view: Option<V>,

    toast_undo: Option<Out>,
    /// The relay lets every editor edit every item (local mode).
    open_edit: bool,
    /// Where the right-click menu was opened, in board units.
    ctx_at: (f64, f64),
    /// When the bin was first pressed (`now()` ms): a second press within [`CRUMPLE_CONFIRM_MS`]
    /// crumples the board.
    crumple_armed: Option<f64>,
    toast_timer: i32,
    view_timer: i32,
    layers_queued: bool,
    flush_queued: bool,

    /// This tab holds the private board's lock and may write it.
    writer: bool,
    /// Resolves the never-ending lock callback, which lets the lock go.
    lock_release: Option<Function>,
    damaged_shown: bool,
    /// Where this shared board's unsent strokes are kept; `None` on the private board.
    unsent_key: Option<String>,
    /// The kept strokes this tab answers for ([`unsent::keep`]).
    unsent_held: HashSet<String>,
    unsent_warned: bool,

    ws: Option<WebSocket>,
    /// When the current socket was made, and whether the board has arrived once: until it
    /// has, each phase of joining is one console line with its time.
    sock_at: f64,
    join_done: bool,
    /// Storage for when localStorage refuses (`lsGet`/`lsSet`'s map).
    mem: HashMap<String, String>,
    /// The open text box, as `input` opened it, for `placeEditor` while `input` is busy.
    editor: Option<Editor>,
    fx: Fx,
    d: Dom,
}

impl Page {
    fn new() -> Option<Page> {
        let base: HtmlCanvasElement = by_id("base")?;
        let ink: HtmlCanvasElement = by_id("ink")?;
        let live: HtmlCanvasElement = by_id("live")?;
        let (spare, spare_ink) = (canvas(), canvas());
        lock_tools(false);
        let d = Dom {
            body: doc().body()?,
            bctx: ctx2d(&base)?,
            ictx: ctx2d(&ink)?,
            lctx: ctx2d(&live)?,
            sctx: ctx2d(&spare)?,
            sictx: ctx2d(&spare_ink)?,
            base,
            ink,
            live,
            spare,
            spare_ink,
            board: html("board")?,
            paper: html("paper")?,
            ta: by_id("textEdit")?,
            toast: html("toast")?,
            msg: html("msg")?,
            status: html("status")?,
            who: html("who")?,
            on_open: sock_handler(|a, n, _| a.sock_open(n)),
            on_message: sock_handler(|a, n, e| {
                if let Some(text) = e
                    .dyn_ref::<MessageEvent>()
                    .and_then(|m| m.data().as_string())
                {
                    // The owner's Agent access menu lives in boot.js: its frames go there.
                    if (text.starts_with(r#"{"t":"adm""#) || text.starts_with(r#"{"t":"ag"#))
                        && agent_in(&text)
                    {
                        return;
                    }
                    // a board-wide setting: every browser's switch follows the board
                    if text.starts_with(r#"{"t":"set","k":"open_edit""#) {
                        a.page.open_edit = text.contains(r#""v":true"#);
                        return;
                    }
                    if text.starts_with(r#"{"t":"set","k":"auto_contrast""#) {
                        a.inp.auto_contrast = text.contains(r#""v":true"#);
                        if let Some(b) = html("autoContrastBtn") {
                            let on = if a.inp.auto_contrast { "true" } else { "false" };
                            let _ = b.set_attribute("aria-checked", on);
                        }
                        if let Some(b) = html("tcAutoBtn") {
                            let on = if a.inp.auto_contrast { "true" } else { "false" };
                            let _ = b.set_attribute("aria-checked", on);
                        }
                        return;
                    }
                    if text.starts_with(r#"{"t":"cu""#) {
                        a.page.cursor_in(&text);
                        return;
                    }
                    let App { conn, inp, page } = a;
                    conn.frame(page, inp, n, &text);
                    if !page.join_done {
                        let ms = now() - page.sock_at;
                        if text.starts_with(r#"{"t":"hello""#) {
                            page.join_log(&format!("hello {ms:.0} ms after opening"));
                        }
                        if conn.connected() {
                            page.join_log(&format!(
                                "first snapshot at {:.0} ms, {ms:.0} ms after opening",
                                now()
                            ));
                            page.join_done = true;
                        }
                    }
                    inp.sel_check(page);
                }
            }),
            on_close: sock_handler(|a, n, e| {
                let App { conn, inp, page } = a;
                page.join_log(&format!(
                    "socket {n} closed, code {:.0}, {:.0} ms after opening",
                    num(e, "code"),
                    now() - page.sock_at
                ));
                conn.closed(page, inp, n);
            }),
        };
        let fx = Fx::new(by_id("fx")?);
        let my_name = names::clean_name(&recall("wb.name").unwrap_or_default());
        let my_name = if my_name.is_empty() {
            names::roll_name(random(), random())
        } else {
            my_name
        };
        let my_hue = recall("wb.hue").map(|v| hue_of(&v));
        Some(Page {
            board: Board::default(),
            view: View::default(),
            redraw: Redraw::default(),
            bounds: Bounds::default(),
            local: Local::default(),
            mine: vec![],
            import: vec![],
            import_key: None,
            hidden: IndexSet::new(),
            scene: Scene::default(),
            scene_dirty: false,
            move_frame: false,
            view_drawn: false,
            over: None,
            edit: false,
            me: None,
            is_local: false,
            online: false,
            ready: false,
            key: String::new(),
            people: 0,
            on: vec![],
            tool: Tool::Pen,
            color: None,
            my_color: None,
            fill_slot: false,
            sel_look: None,
            grad_to: false,
            recent: vec![],
            picker: colour::Picker::default(),
            width: 0.004,
            fill: false,
            erase_all: false,
            hop: recall("wb.hop").as_deref() == Some("1"),
            auto_select: recall("wb.autosel").as_deref() == Some("1"),
            erasing: HashSet::new(),
            hold: Hold::default(),
            hold_timer: 0,
            heads: Heads::default(),
            bent: false,
            grid: Grid::Board,
            style: Style::default(),
            shape_pick: Tool::Shape(BoxKind::Rect),
            can_group: false,
            can_ungroup: false,
            ask: ShareGate::default(),
            my_name,
            my_hue,
            outbox: vec![],
            who_dirty: false,
            share_dirty: false,
            shelf_dirty: false,
            label_dirty: false,
            shelf: vec![],
            previews: HashMap::new(),
            pings: vec![],
            cursors: vec![],
            cursor_sent: 0.0,
            last_ping: HashMap::new(),
            nudge: None,
            nudge_timer: 0,
            ping_loop: false,
            glows: Vec::new(),
            glow_view: None,
            toast_undo: None,
            open_edit: false,
            ctx_at: (0.0, 0.0),
            crumple_armed: None,
            toast_timer: 0,
            view_timer: 0,
            layers_queued: false,
            flush_queued: false,
            writer: false,
            lock_release: None,
            damaged_shown: false,
            unsent_key: None,
            unsent_held: HashSet::new(),
            unsent_warned: false,
            ws: None,
            sock_at: 0.0,
            join_done: false,
            mem: HashMap::new(),
            editor: None,
            fx,
            d,
        })
    }

    // ---- storage ----

    /// `lsGet`: localStorage, else what was kept here when it refused.
    fn ls_get(&self, k: &str) -> Option<String> {
        storage()
            .and_then(|s| s.get_item(k).ok().flatten())
            .or_else(|| self.mem.get(k).cloned())
    }

    /// `lsSet`.
    fn ls_set(&mut self, k: &str, v: &str) -> bool {
        self.mem.insert(k.into(), v.into());
        storage().is_some_and(|s| s.set_item(k, v).is_ok())
    }

    fn ls_remove(&mut self, k: &str) {
        self.mem.remove(k);
        if let Some(s) = storage() {
            let _ = s.remove_item(k);
        }
    }

    // ---- sending ----

    /// `send`: to the private board's outbox, or to the current socket when it is open.
    fn out(&mut self, o: Out) {
        if self.is_local {
            self.outbox.push(o);
        } else if let Some(ws) = &self.ws {
            if ws.ready_state() == WebSocket::OPEN {
                let _ = ws.send_with_str(&o.frame());
            }
        }
    }

    fn open_socket(&mut self, n: u64) {
        let loc = win().location();
        let proto = if loc.protocol().as_deref() == Ok("https:") {
            "wss:"
        } else {
            "ws:"
        };
        let url = format!("{}//{}/ws", proto, loc.host().unwrap_or_default());
        self.sock_at = now();
        self.join_log(&format!(
            "socket {n} opening {url} at {:.0} ms",
            self.sock_at
        ));
        let Ok(ws) = WebSocket::new(&url) else {
            self.join_log(&format!("socket {n} refused by the browser"));
            return;
        };
        let _ = Reflect::set(
            &ws,
            &JsValue::from_str("wbSock"),
            &JsValue::from_f64(n as f64),
        );
        let _ = Reflect::set(&win(), &JsValue::from_str("wbAgentWs"), &ws);
        ws.set_onopen(Some(&self.d.on_open));
        ws.set_onmessage(Some(&self.d.on_message));
        ws.set_onclose(Some(&self.d.on_close));
        self.ws = Some(ws);
    }

    /// A line about joining. `url` carries no key, and no caller may add one.
    fn join_log(&self, line: &str) {
        if !self.join_done {
            web_sys::console::log_1(&JsValue::from_str(&format!("join: {line}")));
        }
    }

    // ---- names ----

    /// `nameOf`.
    fn name_of(&self, l: Option<Layer>) -> String {
        let n = l
            .and_then(|l| self.board.layers.get(&l))
            .and_then(|x| x.n.clone())
            .filter(|n| !n.is_empty());
        match (n, l) {
            (Some(n), _) => n,
            (None, Some(l)) => format!("Guest {l}"),
            (None, None) => "Guest".into(),
        }
    }

    fn layer_c(&self, l: Option<Layer>) -> Option<String> {
        l.and_then(|l| self.board.layers.get(&l))
            .map(|x| x.c.clone())
            .filter(|c| !c.is_empty())
    }

    fn is_hidden_layer(&self, l: Option<Layer>) -> bool {
        l.is_some_and(|l| self.hidden.contains(&l))
    }

    // ---- the base canvas ----

    /// `redrawBase(direct)`.
    fn base_redraw(&mut self, direct: bool) {
        self.scene_dirty = true;
        self.view_drawn = false;
        self.redraw_at(direct);
    }

    /// Draws the canvases at the view as it is now, from the scene: rebuilt only if something
    /// marked it out of date, so a move of the view alone works out no route and no label.
    fn redraw_at(&mut self, direct: bool) {
        self.fresh_scene();
        let gen = self.redraw.start(direct, self.view.cur());
        // the diagram and the handwriting are redrawn together, each on its own canvas
        let (m, ctxs) = if direct {
            (
                self.view.ctx_transform(self.redraw.rv),
                [&self.d.bctx, &self.d.ictx],
            )
        } else {
            (
                self.view.ctx_transform(self.redraw.target),
                [&self.d.sctx, &self.d.sictx],
            )
        };
        for ctx in ctxs {
            let _ = ctx.set_transform_m(m);
            render::Surface::wipe(&mut ctx.clone());
        }
        if direct {
            self.stretch_base();
        }
        self.step(gen);
    }

    /// `step(gen)`: one frame's slice of the redraw.
    fn step(&mut self, gen: u64) {
        let (mut bctx, mut ictx) = (self.d.bctx.clone(), self.d.ictx.clone());
        let (mut sctx, mut sictx) = (self.d.sctx.clone(), self.d.sictx.clone());
        let target = self.redraw.target;
        self.fresh_scene();
        // a moving view gets a longer slice: the picture it replaces is already out of date
        let budget = if self.view_timer != 0 {
            MOVE_BUDGET_MS
        } else {
            BUDGET_MS
        };
        let Page {
            redraw,
            board,
            view,
            bounds,
            hidden,
            scene,
            ..
        } = self;
        let strokes = &board.strokes;
        let r = redraw.step(gen, strokes.len(), budget, now, |i, buf| {
            let s = &strokes[i];
            if s.l.is_some_and(|l| hidden.contains(&l)) {
                return;
            }
            let (diagram, ink) = if buf {
                (&mut sctx, &mut sictx)
            } else {
                (&mut bctx, &mut ictx)
            };
            render::draw_item(diagram, ink, s, view, Some(target), bounds, scene);
        });
        match r {
            Step::More => raf(move || {
                with(|a| a.page.step(gen));
            }),
            Step::Swap => {
                let m = self.view.ctx_transform(self.redraw.rv);
                for (ctx, spare) in [
                    (&self.d.bctx, &self.d.spare),
                    (&self.d.ictx, &self.d.spare_ink),
                ] {
                    render::blit(ctx, spare);
                    let _ = ctx.set_transform_m(m);
                }
                self.stretch_base();
                self.erase_live_again();
                self.ask_move_frame();
            }
            Step::Done => {
                self.erase_live_again();
                self.ask_move_frame();
            }
            Step::Stale => {}
        }
    }

    /// While the view is moving, asks for one frame that draws the board at the view it has by
    /// then (A-278). Until that drawing is complete the last one is stretched into place.
    fn ask_move_frame(&mut self) {
        if self.view_timer == 0 || self.move_frame || self.redraw.rv == self.view.cur() {
            return;
        }
        self.move_frame = true;
        raf(|| {
            with(|a| a.page.move_step());
        });
    }

    fn move_step(&mut self) {
        self.move_frame = false;
        // A redraw under way is left to finish, so that a long one is not begun again at every
        // move and never shown; its last slice asks for the next.
        if self.redraw.scheduled || self.redraw.rv == self.view.cur() {
            return;
        }
        self.view_drawn = true;
        self.redraw_at(false);
    }

    /// An eraser stroke in progress has erased from the canvases themselves, and a redraw, which
    /// replays the finished items alone, gives that back: erase it again, from its first point.
    fn erase_live_again(&mut self) {
        let (mut bctx, mut ictx) = (self.d.bctx.clone(), self.d.ictx.clone());
        let bw = self.view.bw;
        let Page {
            board,
            hidden,
            erasing,
            ..
        } = self;
        let is_hidden = |s: &Live| s.l.is_some_and(|l| hidden.contains(&l));
        for s in board.live.values() {
            if geom::eraser(&s.c).is_some() && !is_hidden(s) {
                erasing.insert(s.id.clone());
            }
        }
        render::erase_live_again(&mut bctx, &mut ictx, board.live.values_mut(), bw, is_hidden);
    }

    fn kick(&mut self) {
        if let Some(g) = self.redraw.kick() {
            raf(move || {
                with(|a| a.page.step(g));
            });
        }
    }

    /// `insertStroke(s, defer)`.
    fn insert(&mut self, s: Item, defer: bool) {
        let hidden = self.is_hidden_layer(s.l);
        let id = s.id.clone();
        // A box with lines on it moves them; a line drawn under others may hop under theirs:
        // either repaints more than the one item, so the whole base redraws.
        let wide = match &s.sh {
            // an automatic route (S2-5) goes round every shape, so a box that appears, such as
            // the new copy of one that was restyled, can change any routed line
            Some(Shape::Box { n, .. }) => self.board.strokes.iter().any(|o| {
                o.sh.as_ref()
                    .is_some_and(|x| x.is_line() && (x.touches(n) || o.st.rt.is_some()))
            }),
            Some(Shape::Line { .. }) => true,
            None => false,
        };
        if s.sh.is_some() {
            self.scene_dirty = true;
        }
        if let Some(placed) = self.board.insert(s) {
            // an eraser stroke in progress has become this item: what it erased stays erased
            self.erasing.remove(&id);
            let plan = self
                .board
                .plan(placed, self.redraw.cursor, self.redraw.buffered, defer);
            if wide && !hidden {
                self.base_redraw(false);
                self.changed_layers();
                return;
            }
            if plan.draw && !hidden {
                if let Some(item) = self.board.get(&id).cloned() {
                    let rv = self.redraw.rv;
                    self.fresh_scene();
                    let (mut bctx, mut ictx) = (self.d.bctx.clone(), self.d.ictx.clone());
                    render::draw_item(
                        &mut bctx,
                        &mut ictx,
                        &item,
                        &self.view,
                        Some(rv),
                        &mut self.bounds,
                        &self.scene,
                    );
                }
            }
            if plan.advance {
                self.redraw.cursor += 1;
            }
            if plan.kick {
                self.kick();
            }
            if plan.redraw {
                self.base_redraw(false);
            }
            self.changed_layers();
        }
    }

    /// `removeStroke(id)`.
    fn remove(&mut self, id: &str) -> bool {
        if !self.board.remove(id) {
            return false;
        }
        self.bounds.forget(id);
        self.base_redraw(false);
        self.changed_layers();
        true
    }

    /// Rebuilds the scene if the board or the hidden layers changed since.
    fn fresh_scene(&mut self) {
        if !self.scene_dirty {
            return;
        }
        let hidden = &self.hidden;
        self.scene = Scene::build(self.board.strokes.iter(), |s| {
            s.l.is_some_and(|l| hidden.contains(&l))
        });
        self.scene.hop = self.hop;
        // labels are placed with the canvas's own text widths, as the drawing measures them
        let ctx = self.d.bctx.clone();
        self.scene
            .set_measure(crate::label::Measurer::new(move |b, i, s| {
                render::Surface::measure(&mut ctx.clone(), &geom::measure_font(b, i), s)
            }));
        self.scene_dirty = false;
    }

    fn stretch_base(&self) {
        let t = self.view.stretch(self.redraw.rv);
        for c in [&self.d.base, &self.d.ink] {
            let st = c.style();
            if t.is_empty() {
                let _ = st.remove_property("transform");
            } else {
                let _ = st.set_property("transform", &t);
            }
        }
    }

    // ---- the view ----

    fn place_paper(&self) {
        let r = self.view.paper();
        let p = &self.d.paper;
        css(p, "left", &format!("{}px", r.left));
        css(p, "top", &format!("{}px", r.top));
        css(p, "width", &format!("{}px", r.width));
        css(p, "height", &format!("{}px", r.height));
        toggle(&self.d.body, "grid", self.grid != Grid::Board);
        if self.grid != Grid::Board {
            let (g, x, y) = self.view.grid_css();
            let _ = p.style().set_property("--gs", &format!("{g}px"));
            let _ = p.style().set_property("--gp", &format!("{x}px {y}px"));
        }
    }

    fn show_zoom(&self) {
        let c = self.view.chrome();
        set_text("zoomReset", &format!("{}%", c.percent));
        set_hidden("pgL", c.hide_l);
        set_hidden("pgR", c.hide_r);
        set_hidden("pgU", c.hide_u);
        set_hidden("pgD", c.hide_d);
        set_hidden("nav", c.nav.is_none());
        if let (Some(r), Some(b)) = (c.nav, html("navBox")) {
            css(&b, "left", &format!("{}%", r.left));
            css(&b, "top", &format!("{}%", r.top));
            css(&b, "width", &format!("{}%", r.width));
            css(&b, "height", &format!("{}%", r.height));
        }
    }

    /// `setView`'s and `zoomAt`'s ending: redraw what moved, then settle now or soon.
    fn view_moved(&mut self, changed: bool, settle: bool) {
        if changed {
            self.place_paper();
            self.stretch_base();
            self.live_redraw();
            self.place_editor();
            self.show_zoom();
        }
        clear_timeout(self.view_timer);
        if settle {
            self.settle();
        } else {
            self.view_timer = timeout(140, || {
                with(|a| a.page.settle());
            });
            self.ask_move_frame();
        }
    }

    /// `settleView`.
    fn settle(&mut self) {
        clear_timeout(self.view_timer);
        self.view_timer = 0;
        if self.view_drawn || self.redraw.rv != self.view.cur() {
            self.base_redraw(false);
        }
        if self.glow_view.is_some_and(|v| v != self.view.cur()) {
            self.glow_view = None;
            self.sync_glows();
        }
    }

    fn layout(&mut self) {
        let w = win();
        let iw = w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1.0);
        let ih = w
            .inner_height()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        self.view.inset = crate::view::TOP_INSET_PX;
        let (cw, ch) = self.view.layout(iw, ih, w.device_pixel_ratio());
        for c in [
            &self.d.base,
            &self.d.ink,
            &self.d.live,
            &self.d.spare,
            &self.d.spare_ink,
        ] {
            c.set_width(cw);
            c.set_height(ch);
        }
        self.place_paper();
        self.show_zoom();
        self.base_redraw(true);
        self.live_redraw();
        self.place_editor();
    }

    // ---- the live canvas ----

    /// `redrawLive`, with the pings.
    fn live_redraw(&mut self) {
        // An eraser stroke that erased from the canvases and is gone without becoming an item
        // (dropped, undone, cut off) erased nothing after all: the board is drawn again.
        let before = self.erasing.len();
        let live = &self.board.live;
        self.erasing.retain(|id| live.contains_key(id));
        if self.erasing.len() != before {
            self.base_redraw(false);
        }
        let mut lctx = self.d.lctx.clone();
        let hidden = &self.hidden;
        render::redraw_live(&mut lctx, &self.view, self.board.live.values_mut(), |s| {
            s.l.is_some_and(|l| hidden.contains(&l))
        });
        self.sync_glows();
        self.draw_cursors();
        self.draw_overlay();
    }

    /// The shape tool's ghost at half opacity, then the anchor dots.
    fn draw_overlay(&self) {
        let Some(o) = &self.over else { return };
        let mut ctx = self.d.lctx.clone();
        ctx.save();
        let _ = ctx.set_global_composite_operation("source-over");
        if !o.hover.is_empty() {
            render::Surface::prep(&mut ctx, "#2b7cff");
            ctx.set_global_alpha(0.35);
            for op in &o.hover {
                render::Surface::op(&mut ctx, op);
            }
        }
        for (c, ops) in &o.ghosts {
            render::Surface::prep(&mut ctx, c);
            ctx.set_global_alpha(0.5);
            for op in ops {
                render::Surface::op(&mut ctx, op);
            }
        }
        ctx.set_global_alpha(1.0);
        let (u, bw) = (1.0 / self.view.zoom, self.view.bw);
        let px = |r: &[f64; 4]| (r[0] * bw, r[1] * bw, (r[2] - r[0]) * bw, (r[3] - r[1]) * bw);
        if let Some(r) = &o.marquee {
            let (x, y, w, h) = px(r);
            ctx.set_fill_style_str("rgba(43,124,255,0.08)");
            ctx.fill_rect(x, y, w, h);
            ctx.set_line_width(1.0 * u);
            ctx.set_stroke_style_str("#2b7cff");
            ctx.stroke_rect(x, y, w, h);
        }
        if let Some(r) = &o.sel {
            let (x, y, w, h) = px(r);
            // A-247: a clearly visible selected state: a tinted wash, a solid blue border with a
            // white halo (so it reads on light and dark boards), and a square at each corner.
            let pad = 5.0 * u;
            let (bx, by, bw2, bh2) = (x - pad, y - pad, w + 2.0 * pad, h + 2.0 * pad);
            ctx.set_fill_style_str("rgba(43,124,255,0.10)");
            ctx.fill_rect(bx, by, bw2, bh2);
            ctx.set_line_width(4.0 * u);
            ctx.set_stroke_style_str("rgba(255,255,255,0.9)");
            ctx.stroke_rect(bx, by, bw2, bh2);
            ctx.set_line_width(2.0 * u);
            ctx.set_stroke_style_str("#2b7cff");
            ctx.stroke_rect(bx, by, bw2, bh2);
            let k = 4.0 * u;
            ctx.set_fill_style_str("#2b7cff");
            for (cx, cy) in [
                (bx, by),
                (bx + bw2, by),
                (bx, by + bh2),
                (bx + bw2, by + bh2),
            ] {
                ctx.fill_rect(cx - k, cy - k, 2.0 * k, 2.0 * k);
            }
        }
        // A-247: alignment guides, a thin magenta line; equal sizes and gaps in orange
        for g in &o.guides {
            ctx.begin_path();
            ctx.move_to(g.x0 * bw, g.y0 * bw);
            ctx.line_to(g.x1 * bw, g.y1 * bw);
            ctx.set_line_width(1.5 * u);
            ctx.set_stroke_style_str(if g.gap { "#ff9500" } else { "#ff2e93" });
            ctx.stroke();
        }
        // S2-4: a selected line's handles: a solid blue disc at each end, a hollow one in the
        // middle, each with a white halo
        for &(x, y, kind) in &o.handles {
            ctx.begin_path();
            let _ = ctx.arc(x * bw, y * bw, 7.0 * u, 0.0, std::f64::consts::TAU);
            ctx.set_fill_style_str(if kind == 0 { "#2b7cff" } else { "#fff" });
            ctx.fill();
            ctx.set_line_width(2.0 * u);
            ctx.set_stroke_style_str(if kind == 0 { "#fff" } else { "#2b7cff" });
            ctx.stroke();
        }
        for &(x, y, hot) in &o.dots {
            ctx.begin_path();
            let _ = ctx.arc(
                x * bw,
                y * bw,
                if hot { 6.0 } else { 4.0 } * u,
                0.0,
                std::f64::consts::TAU,
            );
            ctx.set_fill_style_str(if hot { "#2b7cff" } else { "#fff" });
            ctx.fill();
            ctx.set_line_width(1.5 * u);
            ctx.set_stroke_style_str("#2b7cff");
            ctx.stroke();
        }
        ctx.restore();
    }

    fn new_draw(&mut self, id: &str) {
        let (mut lctx, mut bctx, mut ictx) = (
            self.d.lctx.clone(),
            self.d.bctx.clone(),
            self.d.ictx.clone(),
        );
        let bw = self.view.bw;
        let Page {
            board,
            hidden,
            erasing,
            ..
        } = self;
        if let Some(s) = board.live.get_mut(id) {
            let h = s.l.is_some_and(|l| hidden.contains(&l));
            // ink in progress is on the live canvas; an eraser erases from the finished ones
            if render::draw_live(&mut lctx, &mut bctx, &mut ictx, s, bw, h) {
                erasing.insert(id.to_string());
            }
        }
    }

    /// A `cu` frame: remember the pointer and draw it, then draw again when it is stale.
    fn cursor_in(&mut self, text: &str) {
        let Ok(m) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        let (Some(l), Some(x), Some(y)) = (m["l"].as_i64(), m["x"].as_f64(), m["y"].as_f64())
        else {
            return;
        };
        if Some(l) == self.me || !x.is_finite() || !y.is_finite() {
            return;
        }
        let t = now();
        self.cursors.retain(|c| c.0 != l && t - c.3 <= CURSOR_MS);
        self.cursors.push((l, x, y, t));
        self.cursors.truncate(32);
        self.live_redraw();
        timeout(CURSOR_MS as i32 + 50, || {
            with(|a| {
                let t = now();
                let p = &mut a.page;
                let n = p.cursors.len();
                p.cursors.retain(|c| t - c.3 <= CURSOR_MS);
                if p.cursors.len() != n {
                    p.live_redraw();
                }
            });
        });
    }

    /// Send my pointer as a `cu`, at most every 60 ms.
    fn cursor_out(&mut self, cx: f64, cy: f64) {
        let t = now();
        if t - self.cursor_sent < 60.0 {
            return;
        }
        self.cursor_sent = t;
        let (rx, ry) = input::Host::rect(self);
        let (x, y) = self.view.board_point(cx - rx, cy - ry);
        net::Host::sock_send(self, format!(r#"{{"t":"cu","x":{x:.4},"y":{y:.4}}}"#));
    }

    fn draw_cursors(&self) {
        if self.cursors.is_empty() {
            return;
        }
        let t = now();
        let ctx = &self.d.lctx;
        let u = 1.0 / self.view.zoom;
        let bw = self.view.bw;
        for &(l, x, y, t0) in &self.cursors {
            if t - t0 > CURSOR_MS || self.is_hidden_layer(Some(l)) {
                continue;
            }
            let c = self.layer_c(Some(l)).unwrap_or_else(|| PING_COLOR.into());
            let (px, py) = (x * bw, y * bw);
            ctx.save();
            let _ = ctx.set_global_composite_operation("source-over");
            ctx.set_global_alpha(if t - t0 > CURSOR_MS - 600.0 {
                0.45
            } else {
                1.0
            });
            ctx.set_fill_style_str(&c);
            ctx.set_stroke_style_str("#fff");
            ctx.set_line_width(1.5 * u);
            ctx.begin_path();
            ctx.move_to(px, py);
            ctx.line_to(px + 4.0 * u, py + 16.0 * u);
            ctx.line_to(px + 8.5 * u, py + 11.5 * u);
            ctx.line_to(px + 15.0 * u, py + 11.0 * u);
            ctx.close_path();
            ctx.fill();
            ctx.stroke();
            let name = self.name_of(Some(l));
            ctx.set_font(&format!("600 {}px {}", 12.0 * u, FONT));
            ctx.set_text_align("left");
            ctx.set_text_baseline("top");
            let w = ctx.measure_text(&name).map_or(40.0 * u, |m| m.width());
            ctx.fill_rect(px + 14.0 * u, py + 14.0 * u, w + 8.0 * u, 17.0 * u);
            ctx.set_fill_style_str("#fff");
            let _ = ctx.fill_text(&name, px + 18.0 * u, py + 16.0 * u);
            ctx.restore();
        }
    }

    /// The glows, each on layers of its own that are drawn once and then faded and pulsed by the browser (app.css
    /// `.glow`): a canvas shadow, or a canvas drawn again in every picture, is far too slow in Safari's engine for a
    /// screen full of pings (A-323).
    fn sync_glows(&mut self) {
        let Some(holder) = html("glows") else {
            return;
        };
        let v = match self.glow_view {
            Some(v) if !self.glows.is_empty() => v,
            _ => self.view.cur(),
        };
        self.glow_view = Some(v);
        let k = self.view.bw * v.z;
        // the window in screen pixels (`vis_w` counts board units)
        let screen = (self.view.vis_w(v.z) * k, self.view.vis_h(v.z) * k);
        let mut old = std::mem::take(&mut self.glows);
        for p in &self.pings {
            if self.is_hidden_layer(p.l) || p.pts.len() < 2 {
                continue;
            }
            let Some(at) = geom::glow_box(p.bb, (v.x, v.y), k, screen) else {
                continue;
            };
            let s = geom::glow_scale(at[2] * at[3], self.view.dpr, self.pings.len());
            let c = self.layer_c(p.l).unwrap_or_else(|| PING_COLOR.into());
            let t0 = p.t0.get();
            let kept = old.iter().position(|g| {
                let same = g.at == at && g.s == s && g.view == [v.x, v.y, k] && g.c == c;
                Rc::ptr_eq(&g.of, p) && g.t0 == t0 && same
            });
            if let Some(i) = kept {
                self.glows.push(old.swap_remove(i));
            } else if let Some(g) = build_glow(p, c, at, s, (v.x, v.y), k) {
                let _ = holder.append_child(&g.el);
                self.glows.push(g);
            }
        }
        for g in old {
            g.el.remove();
        }
        // while the view moves the glows are stretched like the canvases below, and drawn anew when it settles
        let t = self.view.stretch(v);
        if t.is_empty() {
            let _ = holder.style().remove_property("transform");
        } else {
            css(&holder, "transform", &t);
        }
    }

    /// `showPings`: the glows go up, and are watched until the last one has faded.
    fn show_pings(&mut self) {
        self.sync_glows();
        if self.ping_loop {
            return;
        }
        self.ping_loop = true;
        raf(ping_tick);
    }

    fn add_ping(&mut self, l: Option<Layer>, k: String, pts: Vec<f64>) {
        let k: String = {
            let first: String = k.chars().take(1).collect();
            if first.is_empty() {
                "?".into()
            } else {
                first
            }
        };
        let bb = geom::ping_box(&pts);
        let p = Rc::new(Ping {
            l,
            k,
            pts,
            t0: Cell::new(now()),
            bb,
        });
        self.pings.push(p.clone());
        if self.pings.len() > MAX_PINGS {
            self.pings.remove(0);
        }
        self.last_ping.insert(l, p.clone());
        if l != self.me {
            // a nudge, never a forced move
            self.nudge = Some(p);
            clear_timeout(self.nudge_timer);
            self.nudge_timer = timeout(NUDGE_MS, || {
                with(|a| {
                    a.page.nudge = None;
                    a.page.who_dirty = true;
                });
            });
        }
        self.who_dirty = true;
        self.show_pings();
    }

    /// `jumpToPing`.
    fn jump_to_ping(&mut self, p: Rc<Ping>) {
        let cx = (p.bb[0] + p.bb[2]) / 2.0;
        let cy = (p.bb[1] + p.bb[3]) / 2.0;
        let z = self.view.zoom;
        let (vw, vh) = (self.view.vis_w(z), self.view.vis_h(z));
        self.move_view(z, cx - vw / 2.0, cy - vh / 2.0, true);
        p.t0.set(now());
        if !self.pings.iter().any(|q| Rc::ptr_eq(q, &p)) {
            self.pings.push(p);
        }
        self.show_pings();
    }

    fn move_view(&mut self, z: f64, x: f64, y: f64, settle: bool) {
        let changed = self.view.set(z, x, y);
        self.view_moved(changed, settle);
    }

    fn zoom_by(&mut self, f: f64, sx: f64, sy: f64, settle: bool) {
        let changed = self.view.zoom_at(f, sx, sy);
        self.view_moved(changed, settle);
    }

    // ---- the text box ----

    fn text_menu_open(&self) -> bool {
        html("textMenu").is_some_and(|m| !m.has_attribute("hidden"))
    }

    fn place_editor(&self) {
        let Some(ed) = &self.editor else { return };
        let ta: &HtmlElement = &self.d.ta;
        if let Some(le) = &ed.label {
            // S2-2: held to the shape's inner text box; wraps there; shrinks to fit, never spills
            let (left, top, width, height) = input::label_editor_box(le, &self.view);
            let k = self.view.bw * self.view.zoom;
            css(ta, "left", &format!("{left}px"));
            css(ta, "top", &format!("{top}px"));
            css(ta, "width", &format!("{width}px"));
            css(ta, "white-space", "pre-wrap");
            css(ta, "overflow-wrap", "anywhere");
            css(ta, "text-align", le.align.css());
            css(ta, "color", &ed.c);
            css(ta, "font-weight", if ed.b { "700" } else { "400" });
            css(ta, "font-style", if ed.i { "italic" } else { "normal" });
            css(ta, "padding-top", "0px");
            css(ta, "height", "auto");
            let mut size = ed.w * k;
            let floor = (le.floor * k).min(size);
            loop {
                css(ta, "font-size", &format!("{size}px"));
                css(ta, "height", "auto");
                if self.d.ta.scroll_height() as f64 <= height + 0.5 || size <= floor + 1e-9 {
                    break;
                }
                size = (size * 0.9).max(floor);
            }
            let content = (self.d.ta.scroll_height() as f64).min(height);
            css(ta, "height", &format!("{}px", content.max(1.0)));
            css(
                ta,
                "padding-top",
                &format!("{}px", ((height - content) / 2.0).max(0.0)),
            );
            return;
        }
        css(ta, "white-space", "pre");
        css(ta, "overflow-wrap", "normal");
        css(ta, "text-align", "left");
        css(ta, "padding-top", "0px");
        let (left, top, px, width) = input::editor_box(ed, &self.view);
        css(ta, "left", &format!("{left}px"));
        css(ta, "top", &format!("{top}px"));
        css(ta, "font-size", &format!("{px}px"));
        css(ta, "color", &ed.c);
        css(ta, "font-weight", if ed.b { "700" } else { "400" });
        css(ta, "font-style", if ed.i { "italic" } else { "normal" });
        css(ta, "width", &format!("{width}px"));
        css(ta, "height", "auto");
        let h = (self.d.ta.scroll_height() as f64).max(px * LINE_HEIGHT);
        css(ta, "height", &format!("{h}px"));
    }

    // ---- the private board ----

    /// `saveLocal`.
    fn save_now(&mut self) {
        if !self.is_local || !self.writer {
            return;
        }
        match self
            .local
            .save(&self.board, self.ls_get(LOCAL_KEY).as_deref())
        {
            Save::Unchanged => {}
            Save::Write { sig, text } => {
                let ok = storage().is_some_and(|s| s.set_item(LOCAL_KEY, &text).is_ok());
                if ok {
                    self.mem.remove(LOCAL_KEY);
                }
                if self.local.saved(sig, &text, ok) {
                    self.show_toast(
                        "This board is too big to keep in this browser. Share it or it will be lost on reload.",
                        None,
                        8000,
                    );
                }
            }
            Save::Elsewhere => self.reload_local(),
            Save::Damaged => self.show_damaged(),
        }
    }

    /// Another tab wrote the private board: show what it wrote.
    fn reload_local(&mut self) {
        self.board.drop_all();
        self.board.pending.clear();
        self.bounds.clear();
        let layer = self.board.layers.get(&1).cloned();
        let stored = self.ls_get(LOCAL_KEY);
        let (local, mine) = Local::load(stored.as_deref(), &mut self.board);
        if let Some(l1) = layer {
            self.board.layers.insert(1, l1);
        }
        self.local = local;
        self.mine = mine;
        self.shelf = self.local.shelf_list();
        self.base_redraw(true);
        self.live_redraw();
        self.changed_layers();
        self.changed_shelf();
    }

    /// The stored private board could not be read: offer it as a file, or a fresh start.
    fn show_damaged(&mut self) {
        if self.damaged_shown {
            return;
        }
        self.damaged_shown = true;
        let m = &self.d.msg;
        clear(m);
        let _ = m.append_child(&el(
            "p",
            None,
            Some("This private board could not be read."),
        ));
        let a = el("a", None, Some("Download it"));
        if let Some(text) = self.ls_get(LOCAL_KEY) {
            let parts = Array::of1(&JsValue::from_str(&text));
            let bag = BlobPropertyBag::new();
            bag.set_type("application/json");
            if let Ok(blob) = Blob::new_with_str_sequence_and_options(&parts, &bag) {
                if let Ok(url) = Url::create_object_url_with_blob(&blob) {
                    if let Some(a) = a.dyn_ref::<HtmlAnchorElement>() {
                        a.set_href(&url);
                        a.set_download("whiteboard-private.json");
                    }
                }
            }
        }
        let _ = m.append_child(&a);
        let b = button("Start over");
        listen(&b, "click", |_| {
            with(|a| {
                a.page.local.discard_damaged();
                a.page.damaged_shown = false;
                a.page.save_now();
                a.page.d.msg.set_hidden(true);
            });
        });
        let _ = m.append_child(&b);
        m.set_hidden(false);
    }

    /// "Save as SVG" (A-250): the visible board as one file, built here and offered as a download.
    fn save_svg(&self) {
        let svg = crate::svg::export(&self.shown(), Some("#ffffff"));
        download("whiteboard.svg", "image/svg+xml", &svg);
    }

    /// "Save as Mermaid" (ADR 0006): the same for the board as a Mermaid diagram.
    fn save_mermaid(&self) {
        let text = crate::mermaid::export(&self.shown());
        download("whiteboard.mmd", "text/plain;charset=utf-8", &text);
    }

    /// The items of the layers that are not hidden here.
    fn shown(&self) -> Vec<Item> {
        self.board
            .strokes
            .iter()
            .filter(|s| !s.l.is_some_and(|l| self.hidden.contains(&l)))
            .cloned()
            .collect()
    }

    // ---- toasts and messages ----

    fn show_toast(&mut self, text: &str, undo: Option<Out>, ms: u32) {
        clear_timeout(self.toast_timer);
        let t = &self.d.toast;
        clear(t);
        let _ = t.append_child(&el("span", None, Some(text)));
        toggle(t, "plain", undo.is_none());
        if undo.is_some() {
            let _ = t.append_child(&button("Undo"));
        }
        self.toast_undo = undo;
        t.set_hidden(false);
        let ms = if ms == 0 { 4000 } else { ms as i32 };
        self.toast_timer = timeout(ms, || {
            with(|a| a.page.d.toast.set_hidden(true));
        });
    }

    fn show_message(&mut self, text: &str, then: Then) {
        let m = &self.d.msg;
        clear(m);
        let _ = m.append_child(&el("p", None, Some(text)));
        match then {
            Then::NewBoard => {
                let a = el("a", None, Some("New board"));
                attr(&a, "href", "/");
                let _ = m.append_child(&a);
            }
            Then::Retry => {
                let b = button("Retry");
                listen(&b, "click", |_| create_board());
                let _ = m.append_child(&b);
            }
            Then::Stay => {}
            Then::Private => {
                let a = el("a", None, Some("Back to your board"));
                attr(&a, "href", "/");
                let _ = m.append_child(&a);
            }
        }
        m.set_hidden(false);
    }

    // ---- panels ----

    fn open_panel(&mut self, p: Option<&str>) {
        self.open_menu(None);
        for id in ["layersPanel", "sharePanel", "shelfPanel", "whoPanel"] {
            set_hidden(id, p != Some(id));
        }
        attr(
            &self.d.who,
            "aria-expanded",
            if p == Some("whoPanel") {
                "true"
            } else {
                "false"
            },
        );
        for (btn, panel) in [
            ("shelfBtn", "shelfPanel"),
            ("layersBtn", "layersPanel"),
            ("shareBtn", "sharePanel"),
        ] {
            if let Some(b) = html(btn) {
                attr(
                    &b,
                    "aria-expanded",
                    if p == Some(panel) { "true" } else { "false" },
                );
            }
        }
        match p {
            Some("whoPanel") => self.who_dirty = true,
            Some("shelfPanel") => self.shelf_dirty = true,
            Some("layersPanel") => self.render_layers(),
            Some("sharePanel") => self.share_dirty = true,
            _ => {}
        }
    }

    /// Shows one of the toolbar's menus under its button, or none.
    fn open_menu(&mut self, m: Option<&str>) {
        // A-249: an open dropdown hides the page-turn buttons (CSS: `body.menu-open .pg`).
        toggle(&self.d.body, "menu-open", m.is_some());
        if m == Some("colorMenu") {
            // the dropdown opens on its list: the picker waits behind "New colour"
            set_hidden("colorPicker", true);
            if let Some(b) = html("newColour") {
                attr(&b, "aria-expanded", "false");
            }
        }
        for (btn, menu) in hold::MENUS {
            let on = m == Some(menu);
            if let Some(b) = html(btn) {
                attr(&b, "aria-expanded", if on { "true" } else { "false" });
                if let (true, Some(el)) = (on, html(menu)) {
                    el.set_hidden(false);
                    let r = b.get_bounding_client_rect();
                    let vw = win()
                        .inner_width()
                        .ok()
                        .and_then(|v| v.as_f64())
                        .unwrap_or(r.right());
                    let left = r.left().min(vw - el.offset_width() as f64 - 8.0).max(8.0);
                    css(&el, "left", &format!("{left}px"));
                    css(&el, "top", &format!("{}px", r.bottom() + 6.0));
                    continue;
                }
            }
            set_hidden(menu, !on);
        }
    }

    fn toggle_menu(&mut self, id: &str) {
        self.open_menu(if is_hidden(id) { Some(id) } else { None });
    }

    /// The share question, opened by "Share this board". Cancel is focused, so Enter is safe.
    fn ask_share(&mut self) {
        if self.ask.ask() {
            set_hidden("shareAsk", false);
        }
        if let Some(b) = html("shareCancel") {
            let _ = b.focus();
        }
    }

    /// Closes the share question; `true` only for Share, the one answer that contacts the relay.
    fn answer_share(&mut self, a: Answer) -> bool {
        set_hidden("shareAsk", true);
        let go = self.ask.answer(a);
        if let Some(b) = html("shareNow") {
            let _ = b.focus();
        }
        go
    }

    fn toggle_panel(&mut self, id: &str) {
        self.open_panel(if is_hidden(id) { Some(id) } else { None });
    }

    /// `layersChanged`: the layers panel, next frame, if it is open.
    fn changed_layers(&mut self) {
        if self.layers_queued || is_hidden("layersPanel") {
            return;
        }
        self.layers_queued = true;
        raf(|| {
            with(|a| {
                a.page.layers_queued = false;
                a.page.render_layers();
            });
        });
    }

    fn render_layers(&mut self) {
        if is_hidden("layersPanel") {
            return;
        }
        let Some(list) = html("layerList") else {
            return;
        };
        let me = self.me;
        let mut rows: Vec<&LayerInfo> = self.board.layers.values().collect();
        rows.sort_by(|a, b| {
            if Some(a.l) == me {
                std::cmp::Ordering::Less
            } else if Some(b.l) == me {
                std::cmp::Ordering::Greater
            } else {
                a.l.cmp(&b.l)
            }
        });
        clear(&list);
        for li_of in &rows {
            let l = li_of.l;
            let n = self.board.count(l);
            let off = self.hidden.contains(&l);
            let li = el("li", None, None);
            if n == 0 && !li_of.del && Some(l) != me {
                toggle(&li, "dim", true);
            }
            if off {
                toggle(&li, "off", true);
            }
            let d = el("span", Some("dot"), None);
            css(&d, "background", &li_of.c);
            let who = el("span", Some("who"), None);
            let _ = who.append_child(&bdi(&self.name_of(Some(l))));
            if Some(l) == me {
                let _ = who.append_with_str_1(" (you)");
            }
            let items = format!(
                "{n} item{}{}",
                if n == 1 { "" } else { "s" },
                if li_of.del { " · deleted" } else { "" }
            );
            let _ = who.append_child(&el("small", None, Some(&items)));
            let _ = li.append_child(&d);
            let _ = li.append_child(&who);
            let name = net::Host::layer_name(self, l);
            let show = if off { "Show" } else { "Hide" };
            let _ = li.append_child(&layer_button(
                show,
                "eye",
                l,
                &format!("{show} {name} layer (only for me)"),
            ));
            if self.edit {
                if li_of.del {
                    let _ = li.append_child(&layer_button(
                        "Restore",
                        "lr",
                        l,
                        &format!("Restore {name} layer for everyone"),
                    ));
                }
                if n > 0 {
                    let b = layer_button(
                        "Delete",
                        "ld",
                        l,
                        &format!("Delete {name} layer for everyone"),
                    );
                    toggle(&b, "danger", true);
                    let _ = li.append_child(&b);
                }
            }
            let _ = list.append_child(&li);
        }
        if rows.is_empty() {
            let _ = list.append_child(&el("li", Some("dim"), Some("No layers yet.")));
        }
    }

    /// `shelfChanged`.
    fn changed_shelf(&mut self) {
        let n = self.shelf.len();
        set_text("shelfN", &if n > 0 { n.to_string() } else { String::new() });
        let shelf = &self.shelf;
        self.previews.retain(|k, _| shelf.iter().any(|s| s.k == *k));
        self.shelf_dirty = true;
    }

    /// `renderShelf`. A missing preview is asked for (once per socket, by `conn`).
    fn render_shelf(&mut self, conn: &mut Conn) {
        if is_hidden("shelfPanel") {
            return;
        }
        let len = self.shelf.len();
        set_text(
            "shelfHint",
            &if len > 0 {
                format!(
                    "{len} of 5 crumpled boards kept. Bringing one back crumples the board in use in its place.{}",
                    if len >= 5 { " Crumpling another throws the oldest away." } else { "" }
                )
            } else {
                "No crumpled boards yet. Crumple wipes the board for everyone and keeps it here."
                    .into()
            },
        );
        let Some(list) = html("shelfList") else {
            return;
        };
        clear(&list);
        let mut asks = vec![];
        for i in (0..len).rev() {
            let ShelfEntry { k, n } = self.shelf[i].clone();
            let li = el("li", None, None);
            let pv = match self.previews.get(&k) {
                Some(c) => c.clone(),
                None => {
                    let c = canvas();
                    c.set_width(PV_W);
                    c.set_height(PV_H);
                    if let Some(o) = conn.ask(k) {
                        asks.push(o);
                    }
                    c
                }
            };
            let label = if i == len - 1 {
                "Latest".to_string()
            } else {
                format!("{} before", len - 1 - i)
            };
            let who = el("span", Some("who"), Some(&label));
            let _ = who.append_child(&el(
                "small",
                None,
                Some(&format!("{n} item{}", if n == 1 { "" } else { "s" })),
            ));
            let b = button("Bring back");
            attr(&b, "data-k", &k.to_string());
            attr(
                &b,
                "aria-label",
                &format!("Bring back crumpled board with {n} items"),
            );
            let _ = li.append_child(&pv);
            let _ = li.append_child(&who);
            let _ = li.append_child(&b);
            let _ = list.append_child(&li);
        }
        for o in asks {
            self.out(o);
        }
    }

    /// `onSheetView`'s drawing: all nine pages, small.
    fn draw_sheet(&mut self, k: i64, a: Vec<Item>) {
        if !self.shelf.iter().any(|s| s.k == k) {
            return;
        }
        let c = canvas();
        c.set_width(PV_W);
        c.set_height(PV_H);
        let Some(ctx) = ctx2d(&c) else { return };
        let bw = self.view.bw;
        let k2 = PV_W as f64 / (WW * bw);
        let mut sc = Scene::build(a.iter(), |_| false);
        sc.hop = self.hop;
        Page::draw_flat(
            &ctx,
            [k2, 0.0, 0.0, k2, -WX * bw * k2, -WY * bw * k2],
            a.iter(),
            &self.view,
            None,
            &sc,
        );
        self.previews.insert(k, c);
        self.shelf_dirty = true;
    }

    /// One flat picture of `items`, laid onto `out` under the transform `m`. The eraser erases,
    /// so the items cannot be drawn straight onto a picture: an eraser stroke would rub the
    /// paper out of it. The diagram and the handwriting are drawn on clear canvases of their
    /// own, as they are on the board, and laid on in that order.
    fn draw_flat<'a>(
        out: &CanvasRenderingContext2d,
        m: [f64; 6],
        items: impl Iterator<Item = &'a Item>,
        view: &View,
        cull: Option<V>,
        scene: &Scene,
    ) {
        let Some(target) = out.canvas() else { return };
        let layer = || {
            let c = canvas();
            c.set_width(target.width());
            c.set_height(target.height());
            let ctx = ctx2d(&c)?;
            let _ = ctx.set_transform_m(m);
            Some((c, ctx))
        };
        let (Some((dc, mut dctx)), Some((ic, mut ictx))) = (layer(), layer()) else {
            return;
        };
        let mut scratch = Bounds::default();
        for s in items {
            render::draw_item(&mut dctx, &mut ictx, s, view, cull, &mut scratch, scene);
        }
        out.save();
        let _ = out.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        for c in [&dc, &ic] {
            let _ = out.draw_image_with_html_canvas_element(c, 0.0, 0.0);
            // give the pixels back at once: a tablet counts every canvas against a small budget
            c.set_width(0);
            c.set_height(0);
        }
        out.restore();
    }

    /// `fillShare`.
    fn fill_share(&self, conn: &Conn) {
        let local = self.is_local;
        set_hidden("privRow", !local);
        set_hidden("viewRow", local);
        if let Some(p) = html("newBoard")
            .and_then(|e| e.parent_element())
            .and_then(|e| e.dyn_into::<HtmlElement>().ok())
        {
            p.set_hidden(local);
        }
        if local {
            set_hidden("editRow", true);
            return;
        }
        set_hidden("editRow", !self.edit);
        let at = |k: &str| format!("{}/b/{}", origin(), k);
        let (e, v) = conn.share_keys();
        if let Some(i) = by_id::<HtmlInputElement>("editLink") {
            i.set_value(&e.map(at).unwrap_or_default());
        }
        if let Some(i) = by_id::<HtmlInputElement>("viewLink") {
            i.set_value(&v.map(at).unwrap_or_default());
        }
    }

    /// `renderWho`: the people button, and the panel when it is open.
    fn render_who(&self) {
        let who = &self.d.who;
        toggle(who, "ping", self.nudge.is_some());
        let dot = who
            .query_selector(".dot")
            .ok()
            .flatten()
            .and_then(|d| d.dyn_into::<HtmlElement>().ok());
        let text = html("whoText");
        if let Some(n) = &self.nudge {
            let c = self.layer_c(n.l).unwrap_or_else(|| "#e67e22".into());
            if let Some(d) = &dot {
                css(d, "background", &c);
            }
            let _ = who.style().remove_property("color");
            if let Some(t) = &text {
                clear(t);
                let _ = t.append_with_str_1(&format!("{} · ", n.k));
                let _ = t.append_child(&bdi(&self.name_of(n.l)));
                let _ = t.append_with_str_1(" is pointing");
            }
        } else {
            if let Some(d) = &dot {
                css(d, "background", self.my_color.as_deref().unwrap_or("#888"));
            }
            if let Some(t) = &text {
                clear(t);
                if self.is_local {
                    let _ = t.append_child(&bdi(&self.my_name));
                    let _ = t.append_with_str_1(" · private");
                } else {
                    if self.edit && self.me.is_some() {
                        let _ = t.append_child(&bdi(&self.my_name));
                    } else {
                        let _ = t.append_with_str_1("Watching");
                    }
                    let _ = t.append_with_str_1(&format!(" · {} here", self.people.max(1)));
                }
            }
        }
        if is_hidden("whoPanel") {
            return;
        }
        let active = doc().active_element();
        if let Some(i) = by_id::<HtmlInputElement>("nameIn") {
            if active.as_ref() != Some(i.as_ref()) {
                i.set_value(&self.my_name);
            }
        }
        if let (Some(h), Some(i)) = (self.my_hue, by_id::<HtmlInputElement>("hueIn")) {
            if active.as_ref() != Some(i.as_ref()) {
                i.set_value(&h.to_string());
            }
        }
        let me = self.me;
        let mut rows: Vec<&LayerInfo> = self
            .board
            .layers
            .values()
            .filter(|x| {
                self.on.contains(&x.l) || self.last_ping.contains_key(&Some(x.l)) || Some(x.l) == me
            })
            .collect();
        let when = |x: &LayerInfo| self.last_ping.get(&Some(x.l)).map_or(0.0, |p| p.t0.get());
        rows.sort_by(|a, b| {
            when(b)
                .partial_cmp(&when(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    if Some(a.l) == me {
                        std::cmp::Ordering::Less
                    } else if Some(b.l) == me {
                        std::cmp::Ordering::Greater
                    } else {
                        a.l.cmp(&b.l)
                    }
                })
        });
        let Some(list) = html("whoList") else { return };
        clear(&list);
        for x in rows {
            let online = self.on.contains(&x.l);
            let li = el("li", if online { None } else { Some("away") }, None);
            let d = el("span", Some("dot"), None);
            css(&d, "background", &x.c);
            let w = el("span", Some("who"), None);
            let name = self.name_of(Some(x.l));
            let _ = w.append_child(&bdi(&name));
            if Some(x.l) == me {
                let _ = w.append_with_str_1(" (you)");
            }
            if !online {
                let _ = w.append_child(&el("small", None, Some("left")));
            }
            let _ = li.append_child(&d);
            let _ = li.append_child(&w);
            if let Some(p) = self.last_ping.get(&Some(x.l)) {
                let b = button(&format!("Go to {}", p.k));
                attr(
                    &b,
                    "aria-label",
                    &format!("Go to ping {} from {}", p.k, name),
                );
                attr(&b, "data-l", &x.l.to_string());
                let _ = li.append_child(&b);
            }
            let _ = list.append_child(&li);
        }
        let watching = self.people - self.on.len() as i64;
        if watching > 0 {
            let _ = list.append_child(&el(
                "li",
                Some("away"),
                Some(&format!("{watching} more watching or in another tab")),
            ));
        }
    }

    // ---- the toolbar ----

    fn build_swatches(&mut self) {
        let Some(sw) = html("swatches") else { return };
        clear(&sw);
        let Some(mine) = self.my_color.clone() else {
            return;
        };
        // the colours used, the latest first; my own colour sits below them until it is used
        let mut list: Vec<String> = self.recent.clone();
        if !list.contains(&mine) {
            list.push(mine.clone());
        }
        for c in &list {
            let b = el("button", Some("sw"), None);
            attr(&b, "type", "button");
            attr(&b, "data-c", c);
            let label = if *c == mine {
                "My colour".to_string()
            } else {
                colour::name(c).map_or_else(|| format!("Recent colour {c}"), str::to_string)
            };
            attr(&b, "aria-label", &label);
            attr(&b, "title", &label);
            let dot = el("span", Some("dot"), None);
            css(&dot, "background", c);
            let _ = b.append_child(&dot);
            let name = el("span", None, Some(&label));
            let _ = b.append_child(&name);
            let _ = sw.append_child(&b);
        }
        if self.color.is_none() {
            self.color = Some(mine);
        }
        self.mark_tools();
    }

    /// The colour menu's shade area and hue strip, drawn for the picker's hue, with markers.
    fn paint_picker(&self) {
        let p = self.picker;
        if let Some(a) = html("shadeArea") {
            css(&a, "background", &format!("linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, hsl({:.0} 100% 50%))", p.h));
        }
        if let Some(m) = html("shadeMark") {
            css(&m, "left", &format!("{:.1}%", p.s * 100.0));
            css(&m, "top", &format!("{:.1}%", (1.0 - p.v) * 100.0));
            css(&m, "background", &p.hex());
        }
        if let Some(m) = html("hueMark") {
            css(&m, "left", &format!("{:.1}%", p.h / 3.6));
        }
    }

    /// A pointer at (`x`, `y`) on the shade area or hue strip: the pen takes the colour at once.
    fn pick_at(&mut self, id: &str, x: f64, y: f64) {
        let Some(a) = html(id) else { return };
        let r = a.get_bounding_client_rect();
        let fx = if r.width() > 0.0 {
            (x - r.left()) / r.width()
        } else {
            0.0
        };
        let fy = if r.height() > 0.0 {
            (y - r.top()) / r.height()
        } else {
            0.0
        };
        let c = if id == "hueStrip" {
            self.picker.hue_at(fx)
        } else {
            self.picker.shade_at(fx, fy)
        };
        self.set_slot(Some(c));
        self.paint_picker();
        self.mark_tools();
    }

    /// The colour the open menu is picking: the line colour, or the fill (`None` is no fill).
    fn slot_colour(&self) -> Option<String> {
        if self.fill_slot {
            if let Some(g) = self.style.gr {
                return Some(format!("#{:06x}", if self.grad_to { g.to } else { g.from }));
            }
            match &self.sel_look {
                Some(l) => l.fill.clone(),
                None => self.style.fc.clone(),
            }
        } else {
            match &self.sel_look {
                Some(l) => Some(l.stroke.clone()),
                None => self.color.clone(),
            }
        }
    }

    /// Sets the colour of the slot being picked. It is the default for what is drawn next; a
    /// selection is recoloured by `App::colour_selection`. The tool stays as it is, except
    /// that a tool that cannot draw (erase, ping, move) gives way to the pen.
    fn set_slot(&mut self, c: Option<String>) {
        if self.fill_slot {
            if let Some(g) = self.style.gr.as_mut() {
                if let Some(x) = c.as_deref().and_then(crate::shape::rgb) {
                    if self.grad_to {
                        g.to = x;
                    } else {
                        g.from = x;
                    }
                    self.style.fc = Some(g.mid());
                }
                return;
            }
            self.style.fc = c;
        } else {
            self.color = c;
            if matches!(self.tool, Tool::Erase | Tool::Ping | Tool::Move) {
                self.tool = Tool::Pen;
            }
        }
    }

    /// The swatches of the colour menu: two rows, strong then light, and no fill for the back
    /// circle.
    fn build_palette(&self) {
        let Some(p) = html("palette") else { return };
        clear(&p);
        let cur = self.slot_colour();
        let mut all: Vec<(&str, &str)> = CTX_COLOURS.to_vec();
        all.extend(CTX_FILLS);
        if self.fill_slot && self.style.gr.is_none() {
            all.push(("none", "no fill"));
        }
        for (c, n) in all {
            let b = el("button", Some("sw"), None);
            attr(&b, "type", "button");
            attr(&b, "data-c", c);
            attr(&b, "title", n);
            attr(&b, "aria-label", n);
            if c != "none" {
                css(&b, "--sw", c);
            }
            let on = match &cur {
                Some(x) => x == c,
                None => c == "none",
            };
            toggle(&b, "on", on);
            let _ = p.append_child(&b);
        }
        for (id, on) in [
            ("slotPrimary", !self.fill_slot),
            ("slotSecondary", self.fill_slot),
        ] {
            if let Some(b) = html(id) {
                attr(&b, "aria-pressed", if on { "true" } else { "false" });
            }
        }
    }

    /// The pointer let go of the picker: keep the colour among the recent ones.
    fn pick_done(&mut self) {
        if let Some(c) = self.slot_colour() {
            colour::remember(&mut self.recent, &c, None);
            self.build_swatches();
        }
        // the menu stays open after a pick
        self.mark_tools();
    }

    /// The gradient editor of the colour menu: only under the fill circle, and its body only
    /// while the fill is a gradient.
    fn sync_grad(&self) {
        set_hidden("gradPanel", !self.fill_slot);
        let g = self.style.gr;
        set_hidden("gradBody", g.is_none());
        let pressed = |id: &str, on: bool| {
            if let Some(b) = html(id) {
                attr(&b, "aria-pressed", if on { "true" } else { "false" });
            }
        };
        pressed("gradFlat", g.is_none());
        pressed("gradOn", g.is_some());
        pressed("gradFrom", !self.grad_to);
        pressed("gradTo", self.grad_to);
        let Some(g) = g else { return };
        for (id, c) in [("gradFromChip", g.from), ("gradToChip", g.to)] {
            if let Some(e) = html(id) {
                css(&e, "background", &format!("#{c:06x}"));
            }
        }
        if let Some(h) = html("gradHand") {
            css(&h, "--a", &format!("{}deg", g.angle));
        }
        if let Some(d) = html("gradDial") {
            attr(&d, "aria-valuenow", &format!("{}", g.angle.round()));
        }
        set_text("gradDeg", &format!("{}\u{b0}", g.angle.round()));
        if let Some(i) = by_id::<HtmlInputElement>("gradHard") {
            i.set_value(&format!("{}", (g.hard * 100.0).round()));
        }
    }

    fn mark_tools(&self) {
        // a tool change takes the eraser's outline away; the next pointer move brings it back
        eraser_ring(self, None);
        let pressed = |b: &Element, on: bool| {
            toggle(b, "on", on);
            attr(b, "aria-pressed", if on { "true" } else { "false" });
        };
        if let Some(d) = html("colorDot") {
            let shown = match &self.sel_look {
                Some(l) => Some(&l.stroke),
                None => self.color.as_ref().or(self.my_color.as_ref()),
            };
            if let Some(c) = shown {
                css(&d, "background", c);
            }
        }
        self.sync_grad();
        if let Some(d) = html("fillDot") {
            // a selection shows its own fill (and gradient); with none, the tool's. The fill
            // circle is the fill colour (a gradient's first colour); no fill is the checkerboard,
            // and a gradient's second colour has its own circle.
            let (fc, gr) = match &self.sel_look {
                Some(l) => (l.fill.clone(), l.grad),
                None => (self.style.fc.clone(), self.style.gr),
            };
            let from = gr
                .map(|g| format!("#{:06x}", g.from))
                .or_else(|| fc.clone());
            match &from {
                Some(c) => {
                    toggle(&d, "none", false);
                    css(&d, "background", c);
                }
                None => {
                    toggle(&d, "none", true);
                    let _ = d.style().remove_property("background");
                }
            }
            if let Some(t) = html("gradDot") {
                set_hidden("gradDot", gr.is_none());
                if let Some(g) = gr {
                    css(&t, "background", &format!("#{:06x}", g.to));
                }
                toggle(&t, "act", gr.is_some() && self.fill_slot && self.grad_to);
            }
            toggle(&d, "act", self.fill_slot && !(gr.is_some() && self.grad_to));
            if let Some(l) = html("colorDot") {
                toggle(&l, "act", !self.fill_slot);
            }
        }
        self.build_palette();
        if let Ok(all) = doc().query_selector_all("#swatches [data-c]") {
            for i in 0..all.length() {
                if let Some(b) = all.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                    let on = b
                        .get_attribute("data-c")
                        .is_some_and(|c| Some(&c) == self.slot_colour().as_ref());
                    pressed(&b, on);
                }
            }
        }
        for (id, t) in [
            ("penBtn", Tool::Pen),
            ("eraser", Tool::Erase),
            ("textBtn", Tool::Text),
            ("pingBtn", Tool::Ping),
            ("moveBtn", Tool::Move),
            ("selectBtn", Tool::Select),
            ("bucketBtn", Tool::Bucket),
        ] {
            if let Some(b) = html(id) {
                pressed(&b, self.tool == t);
            }
        }
        let on_shape = matches!(self.tool, Tool::Shape(_) | Tool::Line);
        if let Some(b) = html("shapeBtn") {
            pressed(&b, on_shape);
            let pick = shape_key(if on_shape { self.tool } else { self.shape_pick });
            if let Some(svg) = doc()
                .query_selector(&format!("#shapeMenu [data-shape={pick}] svg"))
                .ok()
                .flatten()
            {
                b.set_inner_html(&svg.outer_html());
            }
        }
        let checked =
            |b: &Element, on: bool| attr(b, "aria-checked", if on { "true" } else { "false" });
        for (sel, key, cur) in [
            (
                "#shapeMenu [data-shape]",
                "data-shape",
                if on_shape { shape_key(self.tool) } else { "" },
            ),
            ("#headMenu [data-head]", "data-head", self.heads.key()),
            (
                "#routeMenu [data-route]",
                "data-route",
                self.style.rt.map_or("straight", |k| k.key()),
            ),
            ("#gridMenu [data-grid]", "data-grid", self.grid.key()),
            (
                "#dashMenu [data-dash]",
                "data-dash",
                self.style.d.menu_key(),
            ),
        ] {
            if let Ok(all) = doc().query_selector_all(sel) {
                for i in 0..all.length() {
                    if let Some(b) = all.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                        checked(&b, b.get_attribute(key).as_deref() == Some(cur));
                    }
                }
            }
        }
        if let Some(b) = html("fillBtn") {
            checked(&b, self.fill);
        }
        // the switches behind a held tool: the open text box's bold/italic, else the next new
        // text's; whether the eraser also rubs out shapes; whether crossing lines ripple
        let (tb, ti) = self
            .editor
            .as_ref()
            .map_or((self.style.b, self.style.i), |e| (e.b, e.i));
        for (id, on) in [
            ("boldBtn", tb),
            ("italicBtn", ti),
            ("eraseAllBtn", self.erase_all),
            ("hopBtn", self.hop),
            ("avoidBtn", !self.style.no_av),
            ("autoSelBtn", self.auto_select),
        ] {
            if let Some(b) = html(id) {
                checked(&b, on);
            }
        }
        if let Some(b) = html("eraser") {
            toggle(&b, "all", self.erase_all);
        }
        if let (Some(b), Some(svg)) = (
            html("headBtn"),
            doc()
                .query_selector(&format!("#headMenu [data-head={}] svg", self.heads.key()))
                .ok()
                .flatten(),
        ) {
            b.set_inner_html(&svg.outer_html());
        }
        if let (Some(b), Some(svg)) = (
            html("routeBtn"),
            doc()
                .query_selector(&format!(
                    "#routeMenu [data-route={}] svg",
                    self.style.rt.map_or("straight", |k| k.key())
                ))
                .ok()
                .flatten(),
        ) {
            b.set_inner_html(&svg.outer_html());
        }
        if let (Some(b), Some(svg)) = (
            html("gridBtn"),
            doc()
                .query_selector(&format!("#gridMenu [data-grid={}] svg", self.grid.key()))
                .ok()
                .flatten(),
        ) {
            b.set_inner_html(&svg.outer_html());
        }
        toggle(&self.d.body, "text", self.tool == Tool::Text);
        toggle(&self.d.body, "move", self.tool == Tool::Move);
        toggle(&self.d.body, "select", self.tool == Tool::Select);
        toggle(&self.d.body, "bucket", self.tool == Tool::Bucket);
        // Group and Delete act on a selection, so they show with the select tool only
        for id in ["groupBtn", "delBtn"] {
            if let Some(b) = html(id) {
                attr(&b, "hidden", "");
                if self.tool == Tool::Select {
                    let _ = b.remove_attribute("hidden");
                }
            }
        }
        if let Ok(all) = doc().query_selector_all("#dashMenu [data-lw]") {
            for i in 0..all.length() {
                if let Some(b) = all.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                    let on = b
                        .get_attribute("data-lw")
                        .is_some_and(|w: String| js_number(&w) == self.width);
                    checked(&b, on);
                }
            }
        }
    }

    fn not_connected(&mut self) -> bool {
        if !(self.is_local || self.online && self.ready) {
            self.show_toast("Not connected. Try again in a moment.", None, 0);
            return true;
        }
        false
    }

    /// `paperOfStrokes`: the window's view of the board, drawn in one go.
    fn paper_of_strokes(&mut self) -> Paper {
        self.fresh_scene();
        let view = &self.view;
        let strokes = &self.board.strokes;
        let hidden = &self.hidden;
        let scene = &self.scene;
        self.fx.paper_of_strokes(&self.d.base, |ctx, w| {
            if strokes.len() > 1500 {
                return;
            }
            let k = w / view.vw * view.zoom;
            let m = [
                k,
                0.0,
                0.0,
                k,
                -view.pan_x * view.bw * k,
                -view.pan_y * view.bw * k,
            ];
            let shown = strokes
                .iter()
                .filter(|s| !s.l.is_some_and(|l| hidden.contains(&l)));
            Page::draw_flat(ctx, m, shown, view, Some(view.cur()), scene);
        })
    }
}

/// `setTransform` from a matrix.
trait SetM {
    fn set_transform_m(&self, m: [f64; 6]) -> Result<(), JsValue>;
}

impl SetM for CanvasRenderingContext2d {
    fn set_transform_m(&self, m: [f64; 6]) -> Result<(), JsValue> {
        self.set_transform(m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

fn layer_button(text: &str, act: &str, l: Layer, label: &str) -> HtmlElement {
    let b = button(text);
    attr(&b, "data-act", act);
    attr(&b, "data-l", &l.to_string());
    attr(&b, "aria-label", label);
    b
}

/// `clamp(Number(v) || 0, 0, 359)`.
fn hue_of(v: &str) -> f64 {
    let n = js_number(v);
    let n = if n.is_nan() { 0.0 } else { n };
    n.clamp(0.0, 359.0)
}

/// A socket handler: the socket's number comes from the event's target.
/// Hand an owner-menu frame to `window.wbAgentIn` (boot.js); false when it is not there.
fn agent_in(text: &str) -> bool {
    Reflect::get(&win(), &JsValue::from_str("wbAgentIn"))
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
        .is_some_and(|f| f.call1(&JsValue::NULL, &JsValue::from_str(text)).is_ok())
}

fn sock_handler(f: impl Fn(&mut App, u64, &Event) + 'static) -> Function {
    let c = Closure::<dyn FnMut(Event)>::new(move |e: Event| {
        let n = e.target().map_or(0.0, |t| num(&t, "wbSock")) as u64;
        with(|a| f(a, n, &e));
    });
    c.into_js_value().unchecked_into()
}

fn ping_tick() {
    let more = with(|a| {
        let p = &mut a.page;
        let t = now();
        p.pings.retain(|q| t - q.t0.get() <= PING_MS);
        p.sync_glows();
        if p.pings.is_empty() {
            p.ping_loop = false;
            false
        } else {
            true
        }
    });
    if more == Some(true) {
        raf(ping_tick);
    } else if more.is_none() {
        // busy: try again next frame
        raf(ping_tick);
    }
}

// ---- the hosts ------------------------------------------------------------------

impl net::Host for Page {
    type Paper = Paper;

    fn unsent(&mut self) -> Vec<Item> {
        let Some(key) = self.unsent_key.clone() else {
            return Vec::new();
        };
        let items = unsent::take(self.ls_get(&key).as_deref(), &mut self.unsent_held);
        for s in &items {
            if !self.mine.contains(&s.id) {
                self.mine.push(s.id.clone()); // drawn here, so undo takes it
            }
        }
        items
    }

    fn forget_import(&mut self) {
        if let Some(key) = self.import_key.take() {
            self.ls_remove(&key);
        }
    }

    fn release_unsent(&mut self) {
        self.unsent_held.clear();
    }

    fn keep_unsent(&mut self) -> bool {
        let Some(key) = self.unsent_key.clone() else {
            return true;
        };
        if self.board.pending.is_empty() && self.unsent_held.is_empty() {
            return true;
        }
        let stored = storage().and_then(|s| s.get_item(&key).ok().flatten());
        match unsent::keep(
            stored.as_deref(),
            &self.board.pending,
            &mut self.unsent_held,
        ) {
            None => self.ls_remove(&key),
            Some(text) if Some(&text) == stored.as_ref() => {}
            Some(text) => {
                let ok = storage().is_some_and(|s| s.set_item(&key, &text).is_ok());
                if !ok && !(self.online && self.ready) && !self.unsent_warned {
                    self.unsent_warned = true;
                    self.show_toast(
                        "This browser cannot keep unsent strokes: leave the page open until it is connected.",
                        None,
                        8000,
                    );
                }
                return ok;
            }
        }
        true
    }

    fn board(&mut self) -> &mut Board {
        &mut self.board
    }

    fn send(&mut self, o: Out) {
        self.out(o);
    }

    fn sock_send(&mut self, frame: String) {
        if let Some(ws) = &self.ws {
            if ws.ready_state() == WebSocket::OPEN {
                let _ = ws.send_with_str(&frame);
            }
        }
    }

    fn schedule(&mut self, ms: u32, t: Timer) {
        timeout(ms as i32, move || {
            with(|a| a.timer(t));
        });
    }

    fn insert_stroke(&mut self, s: Item, defer: bool) {
        self.insert(s, defer);
    }

    fn gone(&mut self, ids: &[String]) {
        for id in ids {
            self.bounds.forget(id);
        }
    }

    fn dropped(&mut self) {
        self.bounds.clear();
    }

    fn redraw_base(&mut self, full: bool) {
        self.base_redraw(full);
    }

    fn redraw_live(&mut self) {
        self.live_redraw();
    }

    fn draw_new(&mut self, id: &str) {
        self.new_draw(id);
    }

    fn set_drawing(&mut self, on: bool) {
        toggle(&self.d.body, "drawing", on);
        if !on {
            lag_ended(); // the stroke being drawn went with the board's old state
        }
    }

    fn set_status(&mut self, text: String) {
        if let Ok(Some(s)) = self.d.status.query_selector("span") {
            s.set_text_content(Some(&text));
        }
    }

    fn set_connected(&mut self, ok: bool) {
        toggle(&self.d.status, "ok", ok);
    }

    fn set_edit(&mut self, on: bool) {
        self.edit = on;
        toggle(&self.d.body, "edit", on);
        toggle(&self.d.body, "ready", true);
        lock_tools(on);
    }

    fn my_color(&mut self, c: Option<String>) {
        if c.is_some() && (self.color.is_none() || self.color == self.my_color) {
            self.color = c.clone();
        }
        self.my_color = c;
        self.build_swatches();
    }

    fn set_shelf(&mut self, shelf: Vec<ShelfEntry>) {
        self.shelf = shelf;
        self.changed_shelf();
    }

    fn fill_share(&mut self) {
        self.share_dirty = true;
    }

    fn layers_changed(&mut self) {
        self.changed_layers();
    }

    fn render_who(&mut self) {
        self.who_dirty = true;
    }

    fn send_label(&mut self) {
        self.label_dirty = true;
    }

    fn layer_name(&self, l: Layer) -> String {
        if Some(l) == self.me {
            "Your".into()
        } else {
            format!("{}'s", self.name_of(Some(l)))
        }
    }

    fn toast(&mut self, text: &str, undo: Option<Out>, ms: u32) {
        self.show_toast(text, undo, ms);
    }

    fn message(&mut self, text: &str, then: Then) {
        self.show_message(text, then);
    }

    fn hide_message(&mut self) {
        self.d.msg.set_hidden(true);
    }

    fn forget_local(&mut self, kept: &[Item]) {
        let mut b = Board::default();
        for i in kept {
            b.insert(i.clone());
        }
        // through the save guards (H3): never over a damaged board or another tab's newer one
        if let Some(text) = self
            .local
            .after_share(&b, self.ls_get(LOCAL_KEY).as_deref())
        {
            self.ls_set(LOCAL_KEY, &text);
        }
        self.ls_remove(SHARING_KEY);
    }

    fn writer_done(&mut self) {
        if let Some(r) = self.lock_release.take() {
            let _ = r.call0(&JsValue::NULL);
        }
    }

    fn share_lost(&mut self) {
        // LOCAL_KEY still holds the whole private board: nothing was forgotten yet
        self.ls_remove(SHARING_KEY);
        let _ = win().location().replace("/");
    }

    fn share_refused(&mut self) {
        // LOCAL_KEY still holds the whole private board
        self.ls_remove(SHARING_KEY);
    }

    fn sheet_view(&mut self, k: i64, a: Vec<Item>) {
        self.draw_sheet(k, a);
    }

    fn ping(&mut self, l: Option<Layer>, k: String, pts: Vec<f64>) {
        self.add_ping(l, k, pts);
    }

    fn pings(&self) -> bool {
        !self.pings.is_empty()
    }

    fn paper_of_screen(&mut self) -> Paper {
        if self.redraw.rv == self.view.cur() && self.redraw.cursor >= self.board.strokes.len() {
            self.fx
                .paper_of_screen(&self.d.base, &self.d.ink, &self.d.live)
        } else {
            self.paper_of_strokes()
        }
    }

    fn crumple_fx(&mut self, tex: Paper) {
        self.fx.play(tex, false, 950.0, None);
    }

    fn hide_base(&mut self) {
        for c in [&self.d.base, &self.d.ink] {
            css(c, "visibility", "hidden");
        }
    }

    fn unfold_fx(&mut self, old: Option<Paper>) {
        if let Some(old) = old {
            self.fx.play(old, false, 450.0, None);
        }
        let paper = self.paper_of_strokes();
        // may run at once, inside this call: it must not borrow the app
        let shown = [self.d.base.clone(), self.d.ink.clone()];
        self.fx.play(
            paper,
            true,
            800.0,
            Some(Box::new(move || {
                shown.iter().for_each(|c| css(c, "visibility", ""))
            })),
        );
    }
}

impl input::Host for Page {
    fn board(&mut self) -> &mut Board {
        &mut self.board
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn mine(&mut self) -> &mut Vec<String> {
        &mut self.mine
    }

    fn pen(&self) -> Pen {
        Pen {
            edit: self.edit,
            me: self.me,
            tool: self.tool,
            color: self.color.clone(),
            my_color: self.my_color.clone(),
            width: self.width,
            fill: self.fill,
            heads: self.heads,
            bent: self.bent,
            style: self.style.clone(),
            snap: self.grid == Grid::Snap,
            erase_all: self.erase_all,
            auto_select: self.auto_select,
            open: self.open_edit,
        }
    }

    fn scene(&mut self) -> &Scene {
        self.fresh_scene();
        &self.scene
    }

    fn sel_look(&mut self, look: Option<input::SelLook>) {
        if self.sel_look != look {
            self.sel_look = look;
            self.mark_tools();
        }
    }

    fn sel_changed(&mut self, can_group: bool, can_ungroup: bool, any: bool) {
        (self.can_group, self.can_ungroup) = (can_group, can_ungroup);
        // a tablet has no Delete key, so the toolbar has one for the selection (A-185)
        if let Some(b) = html("delBtn") {
            let t = if any {
                "Delete the selection (Delete key)"
            } else {
                "Delete: select something first"
            };
            attr(&b, "title", t);
            attr(&b, "aria-label", t);
            attr(&b, "aria-disabled", if any { "false" } else { "true" });
        }
        if let Some(b) = html("groupBtn") {
            let (t, on) = match (can_group, can_ungroup) {
                (true, _) => ("Group the selection (Ctrl+G)", true),
                (false, true) => ("Ungroup (Shift+Ctrl+G)", true),
                _ => ("Group: select two or more things first", false),
            };
            attr(&b, "title", t);
            attr(&b, "aria-label", t);
            attr(&b, "aria-disabled", if on { "false" } else { "true" });
            attr(
                &b,
                "aria-pressed",
                if !can_group && can_ungroup {
                    "true"
                } else {
                    "false"
                },
            );
        }
    }

    fn overlay(&mut self, o: Option<Overlay>) {
        let had = self.over.is_some();
        self.over = o;
        if had || self.over.is_some() {
            self.live_redraw();
        }
    }

    fn net(&self) -> Net {
        Net {
            online: self.online,
            ready: self.ready,
            local: self.is_local,
        }
    }

    fn hidden(&self, l: Option<Layer>) -> bool {
        self.is_hidden_layer(l)
    }

    fn now(&self) -> f64 {
        now()
    }

    fn new_id(&mut self) -> String {
        new_id()
    }

    fn rect(&self) -> (f64, f64) {
        let r = self.d.board.get_bounding_client_rect();
        (r.left(), r.top())
    }

    fn bbox(&mut self, s: &Item) -> [f64; 4] {
        self.bounds.of(s, &mut self.d.bctx.clone())
    }

    fn send(&mut self, o: Out) {
        self.out(o);
    }

    fn set_view(&mut self, z: f64, x: f64, y: f64, settle: bool) {
        self.move_view(z, x, y, settle);
    }

    fn zoom_at(&mut self, f: f64, sx: f64, sy: f64, settle: bool) {
        self.zoom_by(f, sx, sy, settle);
    }

    fn settle_view(&mut self) {
        self.settle();
    }

    fn capture(&mut self, pointer: i32) {
        let _ = self.d.live.set_pointer_capture(pointer);
    }

    fn set_drawing(&mut self, on: bool) {
        toggle(&self.d.body, "drawing", on);
        // The pen lag meter: every freehand stroke begins here, and ends here unless the
        // network side drops it first.
        if on {
            // It measures the pen tool's stroke whose first draw is still to be asked for: its
            // own frame callback is then asked for first, and runs ahead of that draw.
            let ink = self.tool == Tool::Pen && !self.flush_queued;
            if meter(|m| m.began(ink)) == Some(true) {
                lag_frames();
            }
        } else {
            lag_ended();
        }
    }

    fn request_flush(&mut self) {
        if self.flush_queued {
            return;
        }
        self.flush_queued = true;
        raf(|| {
            with(|a| {
                a.page.flush_queued = false;
                let App { inp, page, .. } = a;
                inp.flush(page);
            });
        });
    }

    fn draw_new(&mut self, id: &str) {
        self.new_draw(id);
        meter(|m| m.inked(now()));
    }

    fn redraw_live(&mut self) {
        self.live_redraw();
    }

    fn insert_stroke(&mut self, s: Item) {
        self.insert(s, false);
    }

    fn remove_stroke(&mut self, id: &str) -> bool {
        self.remove(id)
    }

    fn send_ping(&mut self, pts: Vec<f64>, touch: bool) {
        match geom::ping_points(&pts, touch, self.view.bw * self.view.zoom) {
            None => self.show_toast("Circle something to ping it.", None, 2500),
            Some(pts) if self.online && self.ready => self.out(Out::Ping { pts }),
            Some(_) => self.show_toast("Not connected: the ping was not sent.", None, 2500),
        }
    }

    fn save_local(&mut self) {
        self.save_now();
    }

    fn editor_show(&mut self, ed: &Editor, text: &str) {
        self.editor = Some(ed.clone());
        self.d.ta.set_value(text);
        self.d.ta.set_hidden(false);
        self.place_editor();
        let _ = self.d.ta.focus();
    }

    fn editor_text(&self) -> String {
        self.d.ta.value()
    }

    fn editor_style(&mut self, ed: &Editor) {
        self.editor = Some(ed.clone());
        self.place_editor();
        self.mark_tools();
    }

    fn set_text_style(&mut self, b: bool, i: bool) {
        self.style.b = b;
        self.style.i = i;
        self.mark_tools();
    }

    fn editor_hide(&mut self) {
        self.editor = None;
        self.d.ta.set_hidden(true);
        self.d.ta.set_value("");
        // fires `blur` at once; its handler finds the app busy and drops it
        let _ = self.d.ta.blur();
    }
}

// ---- the app ----------------------------------------------------------------------

struct App {
    conn: Conn,
    inp: Input,
    page: Page,
}

impl App {
    /// The page's copies of the connection's fields.
    fn sync(&mut self) {
        let App { conn, page, .. } = self;
        page.edit = conn.edit;
        page.me = conn.me;
        page.is_local = conn.local;
        page.online = conn.online;
        page.ready = conn.ready;
        page.people = conn.people;
        if page.key != conn.key {
            page.key = conn.key.clone();
        }
        if page.on != conn.on {
            page.on = conn.on.clone();
        }
    }

    /// After each dispatch: answer the private board's frames, then draw the panels that read
    /// the connection and send the label.
    fn after(&mut self) {
        loop {
            self.pump();
            self.sync();
            if std::mem::take(&mut self.page.label_dirty) {
                self.send_label();
                continue;
            }
            if std::mem::take(&mut self.page.shelf_dirty) {
                let App { conn, page, .. } = self;
                page.render_shelf(conn);
                continue;
            }
            break;
        }
        self.drain_import();
        if std::mem::take(&mut self.page.who_dirty) {
            self.page.render_who();
        }
        if std::mem::take(&mut self.page.share_dirty) {
            self.page.fill_share(&self.conn);
        }
    }

    /// A-250: once the new board is ready and I have a seat, draw the imported diagram.
    fn drain_import(&mut self) {
        if self.page.import.is_empty() {
            return;
        }
        let n = input::Host::net(&self.page);
        if !(n.online && n.ready && input::Host::pen(&self.page).me.is_some()) {
            return;
        }
        let items = std::mem::take(&mut self.page.import);
        let App { conn, inp, page } = self;
        let ids = inp.add_items(page, items);
        conn.upload_import(page, ids);
    }

    /// `localSend` for each frame in the outbox.
    fn pump(&mut self) {
        let App { conn, inp, page } = self;
        while !page.outbox.is_empty() {
            for o in std::mem::take(&mut page.outbox) {
                match o {
                    Out::Crumple => {
                        if let Some(m) = page.local.crumple(&mut page.board) {
                            page.mine.clear();
                            conn.handle(page, inp, m);
                        }
                    }
                    Out::Uncrumple { k } => {
                        if let Some((m, repend)) = page.local.uncrumple(&mut page.board, k) {
                            page.mine.clear();
                            conn.handle(page, inp, m);
                            repend.apply(&mut page.board);
                        }
                    }
                    Out::SheetView { k } => {
                        if let Some(m) = page.local.sheet_view(k) {
                            conn.handle(page, inp, m);
                        }
                    }
                    _ => {}
                }
                page.save_now();
            }
        }
    }

    /// `sendLabel`.
    fn send_label(&mut self) {
        let App { conn, inp, page } = self;
        let Some(me) = page.me.filter(|_| page.edit) else {
            return;
        };
        let c = match page.my_hue {
            Some(h) => Some(geom::hue_hex(h)),
            None => page
                .board
                .layers
                .get(&me)
                .map(|x| x.c.clone())
                .filter(|c| !c.is_empty()),
        };
        let Some(c) = c else { return };
        if page.is_local {
            let m = In::Name {
                l: me,
                n: Some(page.my_name.clone()),
                c: Some(c),
            };
            conn.handle(page, inp, m);
        } else {
            page.out(Out::Name {
                n: page.my_name.clone(),
                c,
            });
        }
    }

    fn timer(&mut self, t: Timer) {
        let App { conn, page, .. } = self;
        match t {
            Timer::Reconnect => {
                if let Some(n) = conn.connect() {
                    page.open_socket(n);
                }
            }
            Timer::Bite(s) => conn.bite(page, s),
            Timer::Settled(s) => conn.settled(s),
        }
    }

    /// `onopen`: join with this browser's secret for the board.
    fn sock_open(&mut self, n: u64) {
        let current = self.page.ws.as_ref().map(|w| num(w, "wbSock") as u64);
        if current != Some(n) {
            return;
        }
        self.page.join_log(&format!(
            "socket {n} open after {:.0} ms",
            now() - self.page.sock_at
        ));
        let k = local::who_key(&self.conn.key);
        let who = match self.page.ls_get(&k) {
            Some(w) if local::valid_secret(&w) => w,
            _ => {
                let mut bytes = [0u8; 24];
                if let Ok(c) = win().crypto() {
                    let _ = c.get_random_values_with_u8_array(&mut bytes);
                }
                let w = local::secret_from(&bytes);
                self.page.ls_set(&k, &w);
                w
            }
        };
        let frame = self.conn.join(&who).frame();
        if let Some(ws) = &self.page.ws {
            let _ = ws.send_with_str(&frame);
        }
    }

    /// `start(k)`: a board on the relay.
    fn start(&mut self, k: &str) {
        let App { conn, page, .. } = self;
        // A-250: a diagram chosen on the landing page waits under this board's key
        let key = format!("{IMPORT_KEY}{k}");
        if let Some(text) = page.ls_get(&key) {
            match crate::import::parse(&text, "#111111", &mut new_id) {
                Ok(items) => {
                    page.import = items;
                    page.import_key = Some(key);
                }
                // a file that cannot be read now will not be later either
                Err(_) => page.ls_remove(&key),
            }
        }
        page.hidden = local::parse_hidden(page.ls_get(&local::hide_key(k)).as_deref());
        conn.loopback = matches!(
            win().location().hostname().as_deref(),
            Ok("127.0.0.1" | "localhost" | "[::1]")
        );
        page.join_log(&format!("page loaded, wasm running at {:.0} ms", now()));
        let first = page.unsent_key.replace(unsent::storage_key(k)).is_none();
        if first {
            keep_unsent_on_a_timer();
        }
        if let Some(n) = conn.start(page, k) {
            page.open_socket(n);
        }
    }

    /// `startLocal`'s loading: the private board from storage.
    fn load_local(&mut self, layer1: bool) {
        self.conn.start_local();
        self.sync();
        let page = &mut self.page;
        let c = page
            .my_hue
            .map(geom::hue_hex)
            .unwrap_or_else(|| "#111111".into());
        if layer1 {
            page.board.layers.insert(
                1,
                LayerInfo {
                    l: 1,
                    c: c.clone(),
                    del: false,
                    n: Some(page.my_name.clone()),
                },
            );
            page.my_color = Some(c.clone());
            page.color = Some(c);
        }
        let stored = page.ls_get(LOCAL_KEY);
        let (local, mine) = Local::load(stored.as_deref(), &mut page.board);
        page.local = local;
        page.mine = mine;
        page.shelf = page.local.shelf_list();
        if page.local.damaged() {
            // F1: say so at once, before the user draws on a board that cannot be saved.
            page.show_damaged();
        }
    }

    /// `startLocal`.
    fn start_local(&mut self) {
        self.load_local(true);
        let App { conn, page, .. } = self;
        toggle(&page.d.body, "edit", true);
        toggle(&page.d.body, "ready", true);
        lock_tools(true);
        toggle(&page.d.body, "local", true);
        toggle(&page.d.status, "priv", true);
        page.build_swatches();
        page.base_redraw(true);
        page.live_redraw();
        conn.show_status(page, "");
        page.share_dirty = true;
        page.changed_layers();
        page.changed_shelf();
        page.who_dirty = true;
        let _ = win().set_interval_with_callback_and_timeout_and_arguments_0(
            Closure::<dyn FnMut()>::new(|| {
                with(|a| a.page.save_now());
            })
            .into_js_value()
            .unchecked_ref(),
            SAVE_MS,
        );
        listen(&win(), "pagehide", |_| {
            with(|a| a.page.save_now());
        });
        listen(&win(), "storage", |e| {
            let Some(e) = e.dyn_ref::<StorageEvent>() else {
                return;
            };
            if e.key().as_deref() != Some(LOCAL_KEY) {
                return;
            }
            let v = e.new_value();
            with(|a| {
                if a.page.is_local && a.page.local.elsewhere(v.as_deref()) {
                    a.page.reload_local();
                }
            });
        });
        request_lock(page);
    }

    /// `boot`.
    fn boot(&mut self) {
        // the page's style-src refuses inline style attributes, so the menu swatches take their
        // colour from their data-val here
        if let Ok(all) = doc().query_selector_all("button.sw[data-val]") {
            for i in 0..all.length() {
                if let Some(b) = all.item(i).and_then(|n| n.dyn_into::<HtmlElement>().ok()) {
                    let v = b.get_attribute("data-val").unwrap_or_default();
                    if v.starts_with('#') {
                        css(&b, "--sw", &v);
                    }
                }
            }
        }
        self.page.layout();
        let path = win().location().pathname().unwrap_or_default();
        match local::route(&path) {
            Route::Board(k) => self.start(&k),
            Route::Local => {
                let target = local::sharing_target(self.page.ls_get(SHARING_KEY).as_deref())
                    .map(str::to_string);
                match target {
                    Some(k) => {
                        // a share was cut short: finish it
                        self.load_local(false);
                        self.conn.resume_share();
                        replace_path(&format!("/b/{k}"));
                        self.start(&k);
                    }
                    None => self.start_local(),
                }
            }
            Route::Missing => self
                .page
                .show_message("This board doesn't exist or has expired.", Then::NewBoard),
        }
    }

    /// `crumple`.
    fn crumple(&mut self) {
        let App { inp, page, .. } = self;
        if !page.edit || page.not_connected() {
            return;
        }
        if page.board.strokes.is_empty() {
            page.show_toast("Nothing to crumple: the board has no items yet.", None, 0);
            return;
        }
        // One press only asks: the bin wipes everyone's items, so a stray click must not.
        let t = now();
        if page
            .crumple_armed
            .is_none_or(|a| t - a > CRUMPLE_CONFIRM_MS)
        {
            page.crumple_armed = Some(t);
            let n = page.board.strokes.len();
            let msg = format!(
                "Crumple the whole board ({n} item{}, everyone's)? Press the bin again within 5 seconds.",
                if n == 1 { "" } else { "s" }
            );
            page.show_toast(&msg, None, CRUMPLE_CONFIRM_MS as u32);
            return;
        }
        page.crumple_armed = None;
        if inp.editor.is_some() {
            inp.close_editor(page, true);
        }
        page.out(Out::Crumple);
    }

    /// Open the right-click menu at window point `(cx, cy)`.
    fn ctx_show(&mut self, cx: f64, cy: f64) {
        let App { inp, page, .. } = self;
        if !page.edit || page.not_connected() {
            return;
        }
        if inp.editor.is_some() {
            return;
        }
        let (bx, by) = page.view.board_point(cx, cy);
        let kind = inp.ctx_show_kind(page, bx, by);
        page.ctx_at = (bx, by);
        let Some(m) = html("ctxMenu") else { return };
        clear(&m);
        let avoid = inp.sel_value(page, "avoid").map(|v| v == "on");
        let shadow = inp.sel_value(page, "shadow").map(|v| v == "on");
        let gradient = inp.sel_value(page, "gradient").map(|v| v == "on");
        let wrap = inp.sel_value(page, "wrap").map(|v| v == "on");
        for ent in ctx_entries(
            kind,
            page.grid != Grid::Board,
            page.view.sketch,
            avoid,
            shadow,
            gradient,
            wrap,
        ) {
            m.append_child(&ent.node()).ok();
        }
        // ring the current value of each colour row
        for key in ["fill", "stroke", "tc", "route"] {
            if let Some(v) = inp.sel_value(page, key) {
                let sel = format!(r#"button[data-act="{key}:{v}"]"#);
                if let Some(b) = m.query_selector(&sel).ok().flatten() {
                    let _ = b.class_list().add_1("cur");
                }
            }
        }
        page.open_menu(None);
        m.set_hidden(false);
        let (vw, vh) = (page.view.vw, page.view.vh);
        let (mw, mh) = (m.offset_width() as f64, m.offset_height() as f64);
        // flip to stay on screen
        let left = if cx + mw > vw - 4.0 {
            (cx - mw).max(4.0)
        } else {
            cx
        };
        let top = if cy + mh > vh - 4.0 {
            (cy - mh).max(4.0)
        } else {
            cy
        };
        css(&m, "left", &format!("{left}px"));
        css(&m, "top", &format!("{top}px"));
        if let Some(b) = m
            .query_selector("button")
            .ok()
            .flatten()
            .and_then(|b| b.dyn_into::<HtmlElement>().ok())
        {
            let _ = b.focus();
        }
    }

    /// A choice in the right-click menu.
    fn ctx_act(&mut self, act: &str) {
        let App { inp, page, .. } = self;
        let (key, val) = act.split_once(':').unwrap_or((act, ""));
        match key {
            "order" => {
                inp.order_sel(page, val);
            }
            "delete" => inp.delete_sel(page),
            "copy" => inp.copy_sel(page),
            "paste" => inp.paste(page),
            "dup" => inp.duplicate(page),
            "selall" => inp.select_all(page),
            "bold" | "italic" => inp.text_style(page, key == "bold"),
            "grid" => {
                page.grid = if page.grid == Grid::Board {
                    Grid::Show
                } else {
                    Grid::Board
                };
                page.place_paper();
            }
            "fit" => self.zoom_home(),
            "gradpanel" => {
                // the gradient editor lives under the fill circle of the colour menu
                if let Some(g) = inp.sel_grad(page) {
                    page.style.gr = g;
                }
                if page.style.gr.is_none() {
                    let from = page
                        .style
                        .fc
                        .as_deref()
                        .and_then(crate::shape::rgb)
                        .unwrap_or(0xdbeafe);
                    page.style.gr = Some(crate::shape::Grad {
                        from,
                        to: 0xffffff,
                        angle: 180.0,
                        hard: 0.0,
                    });
                }
                if let Some(g) = page.style.gr {
                    page.style.fc = Some(g.mid());
                }
                page.fill_slot = true;
                page.grad_to = false;
                page.open_menu(None);
                page.toggle_menu("colorMenu");
                self.colour_selection();
                self.page.mark_tools();
                return;
            }
            "sketch" => {
                self.page.view.sketch = !self.page.view.sketch;
                self.page.base_redraw(true);
            }
            "add" => {
                if let Some(k) = BoxKind::from_key(val) {
                    let (x, y) = page.ctx_at;
                    inp.add_box_at(page, k, x, y);
                }
            }
            _ => {
                inp.restyle_sel(page, key, val);
            }
        }
        self.page.mark_tools();
    }

    fn zoom_step(&mut self, f: f64) {
        let p = &mut self.page;
        let (cx, cy) = (p.view.vw / 2.0, p.view.vh / 2.0);
        p.zoom_by(f, cx, cy, true);
    }

    fn zoom_home(&mut self) {
        let mut changed = self.page.view.zoom_home();
        // A-249 v0.5.13: on a narrow window the toolbar wraps over the top, so the home view
        // leaves a 56 px inset above the page.
        let v = &mut self.page.view;
        if v.vw <= 760.0 {
            let (z, x, y) = (v.zoom, v.pan_x, v.pan_y - TOP_INSET_PX / (v.bw * v.zoom));
            changed |= v.set(z, x, y);
        }
        self.page.view_moved(changed, true);
    }

    fn page_step(&mut self, di: f64, dj: f64) {
        let changed = self.page.view.page_step(di, dj);
        self.page.view_moved(changed, true);
    }

    fn bar(&mut self, b: &Element) {
        // a viewer's tools are dimmed and inert; this is the second lock, for any path that
        // still reaches a click (a script, an old cached page)
        if !self.page.edit && !self.page.is_local && b.closest(".tools").ok().flatten().is_some() {
            return;
        }
        if b.id() == "groupBtn" {
            let App { inp, page, .. } = self;
            if page.can_group {
                inp.group_sel(page);
            } else if page.can_ungroup {
                inp.ungroup_sel(page);
            }
            return;
        }
        if b.id() == "delBtn" {
            // with nothing selected this does nothing, like the key
            let App { inp, page, .. } = self;
            inp.delete_sel(page);
            return;
        }
        {
            let App { inp, page, .. } = self;
            inp.cancel_shape(page);
        }
        match b.id().as_str() {
            "shapeBtn" => return self.page.toggle_menu("shapeMenu"),
            "headBtn" => return self.page.toggle_menu("headMenu"),
            "routeBtn" => return self.page.toggle_menu("routeMenu"),
            "gridBtn" => return self.page.toggle_menu("gridMenu"),
            "dashBtn" => return self.page.toggle_menu("dashMenu"),
            "styleBtn" => return self.page.toggle_menu("styleMenu"),
            "newColour" => {
                // "New colour" opens the picker under the list; a second tap puts it away
                let hide = !is_hidden("colorPicker");
                if !hide {
                    if let Some(c) = self.page.color.clone() {
                        self.page.picker.seed(&c);
                    }
                    self.page.paint_picker();
                }
                set_hidden("colorPicker", hide);
                if let Some(b) = html("newColour") {
                    attr(&b, "aria-expanded", if hide { "false" } else { "true" });
                }
                return;
            }
            "gradFlat" => {
                // back to a solid fill in the gradient's first colour: no second colour is kept
                if let Some(g) = self.page.style.gr {
                    self.page.style.fc = Some(format!("#{:06x}", g.from));
                }
                self.page.style.gr = None;
                self.page.grad_to = false;
                self.page.fill_slot = true;
                self.colour_selection();
                self.page.mark_tools();
                return;
            }
            "gradOn" => {
                if self.page.style.gr.is_none() {
                    let from = self
                        .page
                        .style
                        .fc
                        .as_deref()
                        .and_then(crate::shape::rgb)
                        .unwrap_or(0xdbeafe);
                    let g = crate::shape::Grad {
                        from,
                        to: 0xffffff,
                        angle: 180.0,
                        hard: 0.0,
                    };
                    self.page.style.fc = Some(g.mid());
                    self.page.style.gr = Some(g);
                    self.page.grad_to = false;
                }
                self.page.fill_slot = true;
                self.colour_selection();
                self.page.mark_tools();
                return;
            }
            "gradFrom" | "gradTo" => {
                self.page.grad_to = b.id() == "gradTo";
                self.page.mark_tools();
                return;
            }
            "slotPrimary" | "slotSecondary" => {
                self.page.fill_slot = b.id() == "slotSecondary";
                self.page.mark_tools();
                return;
            }
            "swapColours" if self.page.style.gr.is_some() => return,
            "swapColours" => {
                let (p, s) = (self.page.color.clone(), self.page.style.fc.clone());
                // the fill may be none; the line colour never is, so a none fill leaves it
                if let Some(s) = s {
                    self.page.color = Some(s);
                    self.page.style.fc = p;
                    self.page.fill_slot = false;
                    self.colour_selection_both();
                }
                self.page.build_swatches();
                self.page.mark_tools();
                return;
            }
            "colorBtn" => {
                // a gradient shape selected: the menu shows its gradient
                {
                    let App { inp, page, .. } = self;
                    if let Some(g) = inp.sel_grad(page) {
                        page.style.gr = g;
                        if let Some(g) = g {
                            page.style.fc = Some(g.mid());
                        }
                    }
                }
                // a tap opens the picker and the recent colours at once: no hold, no timer. A
                // second tap closes it with no change; a pick takes the colour (`pick_at`).
                return self.page.toggle_menu("colorMenu");
            }
            _ => {}
        }
        if let Some(c) = b.get_attribute("data-c").filter(|c| !c.is_empty()) {
            // the colour becomes current and goes to the top of the recent list
            let c = (c != "none").then_some(c);
            if let Some(c) = &c {
                colour::remember(&mut self.page.recent, c, None);
            }
            self.page.set_slot(c);
            self.page.build_swatches();
            self.colour_selection();
            // the menu stays open: fill then line is two taps (outside click, Escape or the
            // circles close it)
            self.page.mark_tools();
            return;
        }
        // a tap on a tool whose options are showing puts the options away and keeps the tool
        if hold::menu_of(&b.id()).is_some_and(|m| !is_hidden(m)) {
            return self.page.open_menu(None);
        }
        self.page.open_menu(None);
        let flip = |p: &mut Page, t: Tool| {
            p.tool = if p.tool == t { Tool::Pen } else { t };
            p.mark_tools();
        };
        match b.id().as_str() {
            "penBtn" => {
                self.page.tool = Tool::Pen;
                self.page.mark_tools();
            }
            "eraser" => flip(&mut self.page, Tool::Erase),
            "textBtn"
                if hold::text_tap(!self.inp.sel.is_empty(), self.page.text_menu_open())
                    == hold::TextTap::OpenMenu =>
            {
                // with something selected, T opens its menu for the selection (the selection
                // and the tool stay as they are)
                self.hold_open("textBtn", "textMenu");
            }
            "textBtn" => {
                // the press leaves the focus in an open text box (so that a hold can style
                // it); a tap saves the box, as it did when the press took the focus
                let App { inp, page, .. } = self;
                inp.close_editor(page, true);
                flip(page, Tool::Text);
            }
            "pingBtn" => flip(&mut self.page, Tool::Ping),
            "moveBtn" => flip(&mut self.page, Tool::Move),
            "selectBtn" => flip(&mut self.page, Tool::Select),
            "bucketBtn" => flip(&mut self.page, Tool::Bucket),
            "crumpleBtn" => self.crumple(),
            "shelfBtn" => self.page.toggle_panel("shelfPanel"),
            "layersBtn" => self.page.toggle_panel("layersPanel"),
            "shareBtn" => self.page.toggle_panel("sharePanel"),
            "moreBtn" => toggle_more_tools(),
            "zoomIn" => self.zoom_step(1.5),
            "zoomOut" => self.zoom_step(1.0 / 1.5),
            "zoomReset" => self.zoom_home(),
            "undo" => {
                let App { inp, page, .. } = self;
                inp.undo(page);
            }
            _ => {}
        }
    }

    /// A colour was picked: with a selection, recolour it as one edit (the line colour of the
    /// selection for the front circle, its fill for the back one). The selection and the tool
    /// stay as they are. With nothing selected the pick is only the default for new items.
    fn colour_selection(&mut self) {
        let App { inp, page, .. } = self;
        if inp.sel.is_empty() {
            return;
        }
        if page.fill_slot && page.style.gr.is_some() {
            if let Some(g) = page.style.gr {
                let v = format!("{:06x},{:06x},{},{}", g.from, g.to, g.angle, g.hard);
                inp.restyle_sel(page, "gset", &v);
            }
        } else if page.fill_slot {
            let v = page.style.fc.clone().unwrap_or_else(|| "none".into());
            inp.restyle_sel(page, "fill", &v);
        } else if let Some(c) = page.color.clone() {
            inp.restyle_sel(page, "stroke", &c);
        }
    }

    /// The gradient's direction, from the dial: shown at once, kept on the selection when the
    /// pointer lets go.
    fn grad_angle(&mut self, a: f64) {
        if let Some(g) = self.page.style.gr.as_mut() {
            g.angle = a;
        }
        self.page.mark_tools();
    }

    /// Both circles changed (a swap): the selection takes both.
    fn colour_selection_both(&mut self) {
        let App { inp, page, .. } = self;
        if inp.sel.is_empty() {
            return;
        }
        let v = page.style.fc.clone().unwrap_or_else(|| "none".into());
        inp.restyle_sel(page, "fill", &v);
        if let Some(c) = page.color.clone() {
            inp.restyle_sel(page, "stroke", &c);
        }
    }

    /// The wait on a held toolbar button is over (`hold`).
    fn hold_fire(&mut self, ticket: u32) {
        self.page.hold_timer = 0;
        if let Some((button, menu)) = self.page.hold.fire(ticket) {
            self.hold_open(button, menu);
        }
    }

    /// Shows the options of the tool on `button`. It takes that tool up, as a tap would, and
    /// never puts it down or closes the options: asking twice is the same as asking once.
    fn hold_open(&mut self, button: &str, menu: &str) {
        if button == "textBtn" && !self.inp.sel.is_empty() {
            // the menu is for the selection: nothing else changes
            let App { inp, page, .. } = self;
            page.open_menu(Some(menu));
            inp.sel_redraw(page);
            return;
        }
        let App { inp, page, .. } = self;
        if !page.edit {
            return;
        }
        inp.cancel_shape(page);
        match button {
            "eraser" => page.tool = Tool::Erase,
            // with something selected the styles are for the selection, which a change of
            // tool would drop
            "textBtn" if inp.sel.is_empty() => page.tool = Tool::Text,
            _ => {}
        }
        page.mark_tools();
        page.open_menu(Some(menu));
        if page.tool == Tool::Select {
            inp.sel_redraw(page);
        } else {
            inp.deselect(page);
        }
    }

    fn set_name(&mut self, name: String) {
        self.page.my_name = name;
        if let Some(i) = by_id::<HtmlInputElement>("nameIn") {
            i.set_value(&self.page.my_name);
        }
        remember("wb.name", &self.page.my_name);
        self.page.label_dirty = true;
        self.page.who_dirty = true;
    }
}

/// F6: one tab writes the private board. Where Web Locks exist, the tab that holds `wb.local`
/// is the writer; another tab is read-only until it gets the lock. Without them, every tab
/// writes, and the storage check ([`Local::elsewhere`]) keeps them from losing each other's work.
fn request_lock(page: &mut Page) {
    let nav = win().navigator();
    let locks = Reflect::get(&nav, &JsValue::from_str("locks")).unwrap_or(JsValue::UNDEFINED);
    let request = Reflect::get(&locks, &JsValue::from_str("request"))
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok());
    let Some(request) = request.filter(|_| locks.is_object()) else {
        page.writer = true;
        return;
    };
    let opts = js_sys::Object::new();
    let _ = Reflect::set(&opts, &JsValue::from_str("ifAvailable"), &JsValue::TRUE);
    let locks2 = locks.clone();
    let request2 = request.clone();
    let cb = Closure::once_into_js(move |lock: JsValue| -> JsValue {
        if !lock.is_null() && !lock.is_undefined() {
            return hold_lock(false);
        }
        with(|a| {
            a.page.writer = false;
            a.conn.edit = false;
            net::Host::set_edit(&mut a.page, false);
            a.page.show_toast(
                "This private board is open in another tab. It is read-only here until that tab closes.",
                None,
                0,
            );
        });
        let wait = Closure::once_into_js(move |_lock: JsValue| -> JsValue { hold_lock(true) });
        let _ = request2.call2(&locks2, &JsValue::from_str(LOCK), &wait);
        JsValue::UNDEFINED
    });
    let _ = request.call3(&locks, &JsValue::from_str(LOCK), &opts, &cb);
}

/// The lock is ours: write, and keep it (a promise that ends only when a share lets it go).
fn hold_lock(waited: bool) -> JsValue {
    let mut release = None;
    let p = Promise::new(&mut |resolve, _| release = Some(resolve));
    with(|a| {
        a.page.writer = true;
        a.page.lock_release = release;
        if waited && a.page.is_local {
            a.page.reload_local();
            a.conn.edit = true;
            net::Host::set_edit(&mut a.page, true);
            a.page
                .show_toast("This tab can edit the private board now.", None, 0);
        }
    });
    p.into()
}

/// The shape menu's key for a tool (`data-shape`).
fn shape_key(t: Tool) -> &'static str {
    match t {
        Tool::Shape(k) => k.menu_key(),
        Tool::Line => "line",
        _ => "",
    }
}

/// `shareNow`: make a board on the relay and move the private board to it.
fn share_now() {
    let go = with(|a| {
        let may_write = a.page.writer && !a.page.local.damaged();
        if !a.conn.share_begin(may_write) {
            if a.conn.local && !a.conn.uploading {
                if a.page.local.damaged() {
                    a.page.show_damaged();
                } else if !a.page.writer {
                    a.page.show_toast(
                        "This board is open in another tab. Share it from there.",
                        None,
                        6000,
                    );
                }
            }
            return false;
        }
        if let Some(b) = by_id::<HtmlButtonElement>("shareNow") {
            b.set_disabled(true);
            b.set_text_content(Some("Sharing…"));
        }
        true
    });
    if go != Some(true) {
        return;
    }
    post_board(|made| {
        with(|a| {
            let reset = || {
                if let Some(b) = by_id::<HtmlButtonElement>("shareNow") {
                    b.set_disabled(false);
                    b.set_text_content(Some("Share this board"));
                }
            };
            let Made::Board(edit) = &made else {
                a.conn.share_failed();
                reset();
                if let Some(t) = made.share_failure() {
                    a.page.show_toast(t, None, 6000);
                }
                return;
            };
            a.page.save_now();
            a.conn.shared();
            a.sync();
            toggle(&a.page.d.body, "local", false);
            toggle(&a.page.d.status, "priv", false);
            a.page.ls_set(SHARING_KEY, edit);
            replace_path(&format!("/b/{edit}"));
            reset();
            // the writer's lock is kept until the share has made its last write (G5)
            a.start(edit);
        });
    });
}

/// Keep the shared board's unsent strokes as the private board is saved: on the timer and when
/// the page goes. Not while a share uploads (the private board still holds those), and not for a
/// viewer, whose board has forgotten them.
fn keep_unsent_on_a_timer() {
    fn keep() {
        with(|a| {
            if a.page.edit && !a.conn.uploading {
                net::Host::keep_unsent(&mut a.page);
            }
        });
    }
    let _ = win().set_interval_with_callback_and_timeout_and_arguments_0(
        Closure::<dyn FnMut()>::new(keep)
            .into_js_value()
            .unchecked_ref(),
        SAVE_MS,
    );
    listen(&win(), "pagehide", |_| keep());
}

/// A-250 (ADR 0004): the file picked under "Import a diagram". It is read and checked whole
/// first, so a refused file makes no board and says why in one line; an accepted one is kept
/// under the new board's key and the page goes there.
fn import_chosen() {
    let Some(input) = by_id::<HtmlInputElement>("importFile") else {
        return;
    };
    let file = input.files().and_then(|f| f.get(0));
    // so the same file can be chosen again
    input.set_value("");
    let Some(file) = file else {
        return;
    };
    fn say(text: String) {
        with(|a| a.page.show_toast(&text, None, 8000));
    }
    // refuse a huge file before it is read into memory
    if file.size() > crate::import::MAX_BYTES as f64 {
        say(format!(
            "That file is over {} KB, so I will not read it.",
            crate::import::MAX_BYTES / 1024
        ));
        return;
    }
    then(
        &file.text(),
        move |t: JsValue| {
            let text = t.as_string().unwrap_or_default();
            match crate::import::parse(&text, "#111111", &mut new_id) {
                Err(msg) => say(msg),
                Ok(_) => post_board(move |made| match made {
                    Made::Board(edit) => {
                        // what is kept is the file itself: the new page reads it again
                        let stored = with(|a| a.page.ls_set(&format!("{IMPORT_KEY}{edit}"), &text));
                        if stored == Some(true) {
                            let _ = win().location().assign(&format!("/b/{edit}"));
                        } else {
                            with(|a| {
                                a.page.show_toast(
                                    "This browser cannot keep the diagram for the new board.",
                                    None,
                                    8000,
                                )
                            });
                        }
                    }
                    other => {
                        if let Some((_, msg)) = other.create_failure() {
                            with(|a| a.page.show_toast(msg, None, 8000));
                        }
                    }
                }),
            }
        },
        move |_| say("That file could not be read.".to_string()),
    );
}

/// `createBoard`: only reached from its own Retry button, as in app.js.
fn create_board() {
    with(|a| {
        a.page.d.msg.set_hidden(true);
        let App { conn, page, .. } = a;
        conn.show_status(page, "creating board");
    });
    post_board(|made| {
        with(|a| match &made {
            Made::Board(edit) => {
                replace_path(&format!("/b/{edit}"));
                a.start(edit);
            }
            _ => {
                if let Some((status, msg)) = made.create_failure() {
                    let App { conn, page, .. } = a;
                    conn.show_status(page, status);
                    page.show_message(msg, Then::Retry);
                }
            }
        });
    });
}

/// `fetch('/api/boards', { method: 'POST' })`, read into a [`Made`].
fn post_board(done: impl FnOnce(Made) + 'static) {
    let init = RequestInit::new();
    init.set_method("POST");
    let p = win().fetch_with_str_and_init("/api/boards", &init);
    let done = Rc::new(RefCell::new(Some(done)));
    let finish = move |m: Made| {
        if let Some(f) = done.borrow_mut().take() {
            f(m);
        }
    };
    let finish = Rc::new(finish);
    let (f1, f2) = (finish.clone(), finish);
    then(
        &p,
        move |res: JsValue| {
            let Ok(res) = res.dyn_into::<Response>() else {
                return f1(Made::of(None, None));
            };
            let status = res.status();
            let Ok(text) = res.text() else {
                return f1(Made::of(Some(status), None));
            };
            let f3 = f1.clone();
            then(
                &text,
                move |t: JsValue| f1(Made::of(Some(status), t.as_string().as_deref())),
                move |_| f3(Made::of(Some(status), None)),
            );
        },
        move |_| f2(Made::of(None, None)),
    );
}

// ---- the pen lag meter (`?lag=1`) -------------------------------------------------------

/// Start the pen lag meter and show its readout, if the address asks for them (A-185).
fn lag_start() {
    let w = win();
    if !lag::flag(&w.location().search().unwrap_or_default()) {
        return;
    }
    let side = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let env = lag::Env {
        coalesced: pointer_has("getCoalescedEvents"),
        predicted: pointer_has("getPredictedEvents"),
        dpr: w.device_pixel_ratio(),
        w: side(w.inner_width()),
        h: side(w.inner_height()),
    };
    LAG.with(|m| *m.borrow_mut() = Some(Meter::new(env)));
    set_hidden("lag", false);
    lag_show();
}

/// Whether this browser's pointer events have `method`.
fn pointer_has(method: &str) -> bool {
    fn get(o: &JsValue, k: &str) -> JsValue {
        Reflect::get(o, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED)
    }
    get(&get(&get(&win(), "PointerEvent"), "prototype"), method).is_function()
}

/// What the meter wants of an event, read first thing in its listener: the page's clock, and
/// how old the event already is. `None`, with no clock read, when the meter is off.
fn lag_clock(e: &Event) -> Option<(f64, Option<f64>)> {
    meter(|_| ())?;
    let at = now();
    Some((at, lag::age(at, js_sys::Date::now(), e.time_stamp())))
}

/// The meter's own animation frames, one a frame while a measured stroke is on. The first is
/// asked for before the stroke's first draw is, and each later one from inside the frame
/// before it, so in every frame this runs ahead of the draw.
fn lag_frames() {
    raf(|| {
        if meter(|m| m.frame(now())) == Some(true) {
            lag_frames();
        }
    });
}

/// The freehand stroke being drawn ended, or was dropped: the meter's stroke ends with it.
fn lag_ended() {
    if meter(|m| m.ended(now())) == Some(true) {
        lag_show();
    }
}

/// Write the readout. It is written when a stroke has ended and never during one, so showing
/// the numbers costs the stroke nothing.
fn lag_show() {
    if let Some(t) = meter(|m| m.screen()) {
        set_text("lagText", &t);
    }
}

// ---- wiring ---------------------------------------------------------------------------

fn wire(page: &Page) {
    let w = win();
    let live = &page.d.live;

    // pointers on the live canvas
    listen(live, "pointerdown", |e| {
        let clock = lag_clock(&e);
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        let ptr = ptr_of(p);
        if let Some((at, age)) = clock {
            meter(|m| m.down(at, age, &ptr));
        }
        long_press_cancel();
        if p.pointer_type() == "touch" && p.is_primary() {
            let (x, y, id) = (p.client_x() as f64, p.client_y() as f64, ptr.id);
            let t = timeout(LONG_PRESS_MS, move || {
                HOLD.with(|h| h.set((0, -1, 0.0, 0.0)));
                with(|a| {
                    let App { inp, page, .. } = a;
                    if !matches!(page.tool, Tool::Select | Tool::Move) {
                        return;
                    }
                    // the press is the menu's now, not a drag
                    inp.end(page, &Ptr { id, ..ptr }, false);
                    a.ctx_show(x, y);
                });
            });
            HOLD.with(|h| h.set((t, id, x, y)));
        }
        if with(|a| {
            let App { inp, page, .. } = a;
            if hold::MENUS.iter().any(|(_, m)| !is_hidden(m)) {
                page.open_menu(None);
            }
            let r = inp.down(page, &ptr);
            mark_pan(inp, page);
            eraser_ring(page, Some(&ptr));
            r
        }) == Some(true)
        {
            e.prevent_default();
        }
        meter(|m| m.handled(now()));
    });
    listen(live, "pointermove", |e| {
        let clock = lag_clock(&e);
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        let (ptr, co) = (ptr_of(p), coalesced(p));
        if let Some((at, age)) = clock {
            meter(|m| m.moved(at, age, &ptr, co.len()));
        }
        let (_, hid, hx, hy) = HOLD.with(Cell::get);
        if hid == ptr.id && (ptr.x - hx).hypot(ptr.y - hy) > LONG_PRESS_SLOP {
            long_press_cancel();
        }
        with(|a| {
            let App { inp, page, .. } = a;
            inp.moved(page, &ptr, &co);
            eraser_ring(page, Some(&ptr));
            page.cursor_out(ptr.x, ptr.y);
        });
    });
    listen(live, "pointerleave", |e| {
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        if p.buttons() == 0 {
            with(|a| eraser_ring(&a.page, None));
        }
    });
    for (ev, up) in [
        ("pointerup", true),
        ("pointercancel", false),
        ("lostpointercapture", false),
    ] {
        listen(live, ev, move |e| {
            let Some(p) = e.dyn_ref::<PointerEvent>() else {
                return;
            };
            let ptr = ptr_of(p);
            long_press_cancel();
            with(|a| {
                let App { inp, page, .. } = a;
                inp.end(page, &ptr, up);
                mark_pan(inp, page);
                // a lifted finger leaves no outline; a Pencil or mouse still hovers
                eraser_ring(
                    page,
                    Some(&ptr)
                        .filter(|p| up && p.kind != Kind::Touch)
                        .map(|p| Ptr { buttons: 0, ..*p })
                        .as_ref(),
                );
            });
        });
    }
    listen(live, "contextmenu", |e| {
        e.prevent_default();
        let Some(m) = e.dyn_ref::<MouseEvent>() else {
            return;
        };
        let (x, y) = (m.client_x() as f64, m.client_y() as f64);
        with(|a| a.ctx_show(x, y));
    });
    wire_ctx();

    // the wheel and Safari's pinch
    listen_active(&w, "wheel", |e| {
        if closest(&e, ".panel").is_some() {
            return;
        }
        let Some(we) = e.dyn_ref::<WheelEvent>() else {
            return;
        };
        e.prevent_default();
        let wh = Wheel {
            dx: we.delta_x(),
            dy: we.delta_y(),
            line: we.delta_mode() == 1,
            zoom_key: we.ctrl_key() || we.meta_key(),
            cx: num(we, "clientX"),
            cy: num(we, "clientY"),
        };
        with(|a| {
            let App { inp, page, .. } = a;
            inp.wheel(page, &wh);
        });
    });
    listen_active(&w, "gesturestart", |e| {
        e.prevent_default();
        with(|a| {
            let App { inp, page, .. } = a;
            inp.gesture_start(page);
        });
    });
    listen_active(&w, "gesturechange", |e| {
        e.prevent_default();
        let (s, x, y) = (num(&e, "scale"), num(&e, "clientX"), num(&e, "clientY"));
        with(|a| {
            let App { inp, page, .. } = a;
            inp.gesture_change(page, s, x, y);
        });
    });
    listen_active(&w, "gestureend", |e| e.prevent_default());

    // the keyboard
    listen(&w, "keydown", |e| {
        let Some(k) = e.dyn_ref::<KeyboardEvent>() else {
            return;
        };
        // the about panel's own <summary> keeps Enter and Space (A-268)
        if closest(&e, "#about").is_some() {
            return;
        }
        let in_input = e
            .target()
            .is_some_and(|t| t.dyn_ref::<HtmlInputElement>().is_some());
        let key = input::key(
            &k.key(),
            k.ctrl_key(),
            k.meta_key(),
            k.shift_key(),
            k.alt_key(),
            in_input,
        );
        if key.prevents() {
            e.prevent_default();
        }
        with(|a| match key {
            Key::None => {}
            Key::Undo
            | Key::Redo
            | Key::Space
            | Key::Delete
            | Key::Group
            | Key::Ungroup
            | Key::Bold
            | Key::Italic
            | Key::Copy
            | Key::Paste => {
                let App { inp, page, .. } = a;
                inp.key(page, key);
                mark_pan(inp, page);
            }
            Key::ClosePanel => {
                let App { inp, page, .. } = a;
                inp.cancel_shape(page);
                inp.deselect(page);
                page.open_panel(None);
            }
            Key::ZoomStep(f) => a.zoom_step(f),
            Key::ZoomHome => a.zoom_home(),
            Key::Arrow(dx, dy, big) => {
                let App { inp, page, .. } = a;
                if inp.nudge(page, dx, dy, big) {
                    // the selection moved: the key is not page navigation, and not a scroll
                    e.prevent_default();
                    mark_pan(inp, page);
                } else {
                    a.page_step(dx, dy);
                }
            }
        });
    });
    listen(&w, "keyup", |e| {
        if e.dyn_ref::<KeyboardEvent>().is_some_and(|k| k.key() == " ") {
            with(|a| {
                a.inp.space_up();
                mark_pan(&a.inp, &a.page);
            });
        }
    });
    listen(&w, "blur", |_| {
        with(|a| {
            a.inp.space_up();
            mark_pan(&a.inp, &a.page);
        });
    });
    listen(&w, "resize", |_| {
        with(|a| a.page.layout());
    });
    listen(&doc(), "visibilitychange", |_| {
        if doc().visibility_state() != web_sys::VisibilityState::Hidden {
            return;
        }
        with(|a| {
            let App { inp, page, .. } = a;
            inp.hidden(page);
            page.save_now();
        });
    });

    // the text box
    let ta = &page.d.ta;
    listen(ta, "input", |_| {
        with(|a| a.page.place_editor());
    });
    listen(ta, "blur", |_| {
        with(|a| {
            let App { inp, page, .. } = a;
            inp.close_editor(page, true);
        });
    });
    listen(ta, "keydown", |e| {
        e.stop_propagation();
        let Some(k) = e.dyn_ref::<KeyboardEvent>() else {
            return;
        };
        // Ctrl/Cmd+B/I style the text being typed
        if let Key::Bold | Key::Italic = input::key(
            &k.key(),
            k.ctrl_key(),
            k.meta_key(),
            k.shift_key(),
            k.alt_key(),
            false,
        ) {
            e.prevent_default();
            with(|a| {
                let App { inp, page, .. } = a;
                inp.text_style(page, k.key().eq_ignore_ascii_case("b"));
            });
            return;
        }
        if let Some(save) = input::editor_key(&k.key(), k.shift_key(), k.is_composing()) {
            e.prevent_default();
            with(|a| {
                let App { inp, page, .. } = a;
                inp.close_editor(page, save);
            });
        }
    });
    if let Some(vv) = w.visual_viewport() {
        listen(&vv, "resize", |_| {
            with(|a| a.page.place_editor());
        });
    }

    // pressing B or I, or holding the text button to reach them, must not take the focus
    // from the open text box (its blur saves it)
    for id in ["boldBtn", "italicBtn", "textBtn"] {
        for ev in ["pointerdown", "mousedown"] {
            listen_id(id, ev, |e| e.prevent_default());
        }
    }

    // press and hold on the toolbar (`hold`): a tool's options open after HOLD_MS. A finger
    // or a pen stays with the button it went down on, so its moves and its lift come here
    // wherever it goes; a mouse that wanders off leaves the bar.
    listen_id("bar", "pointerdown", |e| {
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        let button = closest(&e, "button").map(|b| b.id());
        let (id, primary, x, y) = (
            p.pointer_id(),
            p.button() == 0,
            num(&e, "clientX"),
            num(&e, "clientY"),
        );
        with(|a| {
            let page = &mut a.page;
            clear_timeout(page.hold_timer);
            page.hold_timer = match page.hold.press(button.as_deref(), id, primary, x, y) {
                Some(ticket) => timeout(hold::HOLD_MS, move || {
                    with(|a| a.hold_fire(ticket));
                }),
                None => 0,
            };
        });
    });
    listen_id("bar", "pointermove", |e| {
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        let (id, x, y) = (p.pointer_id(), num(&e, "clientX"), num(&e, "clientY"));
        with(|a| {
            let page = &mut a.page;
            // no press is waiting: nothing to look up
            if page.hold_timer == 0 {
                return;
            }
            let over = doc()
                .element_from_point(x as f32, y as f32)
                .and_then(|el| el.closest("button").ok().flatten())
                .map(|b| b.id());
            if page.hold.moved(id, over.as_deref(), x, y) {
                clear_timeout(page.hold_timer);
                page.hold_timer = 0;
            }
        });
    });
    for ev in ["pointerup", "pointercancel", "pointerleave"] {
        listen_id("bar", ev, |e| {
            let Some(p) = e.dyn_ref::<PointerEvent>() else {
                return;
            };
            let id = p.pointer_id();
            with(|a| {
                let page = &mut a.page;
                if page.hold.release(id) {
                    clear_timeout(page.hold_timer);
                    page.hold_timer = 0;
                }
            });
        });
    }
    // a right click, the menu key and a browser's own long press ask for the same options
    listen_id("bar", "contextmenu", |e| {
        let Some(id) = closest(&e, "button").map(|b| b.id()) else {
            return;
        };
        let Some(menu) = hold::menu_of(&id) else {
            return;
        };
        e.prevent_default();
        with(|a| a.hold_open(&id, menu));
    });

    // the toolbar, the page arrows and the map
    listen_id("bar", "click", |e| {
        // a click made with the keyboard has no press behind it
        let by_pointer = num(&e, "detail") != 0.0;
        let b = closest(&e, "button");
        with(|a| {
            // the click that ends a hold belongs to the hold, which has shown the options
            if a.page.hold.swallow(by_pointer) {
                return;
            }
            let Some(b) = b else { return };
            a.bar(&b);
            // leaving the select tool drops the selection; staying keeps its box drawn
            let App { inp, page, .. } = a;
            if page.tool == Tool::Select {
                inp.sel_redraw(page);
            } else {
                inp.deselect(page);
            }
        });
    });
    for (id, di, dj) in [
        ("pgL", -1.0, 0.0),
        ("pgR", 1.0, 0.0),
        ("pgU", 0.0, -1.0),
        ("pgD", 0.0, 1.0),
    ] {
        listen_id(id, "click", move |_| {
            with(|a| a.page_step(di, dj));
        });
    }
    if let Some(nav) = html("nav") {
        let nav_to = |e: &Event| {
            let Some(nav) = html("nav") else { return };
            let r = nav.get_bounding_client_rect();
            let fx = (num(e, "clientX") - r.left()) / r.width();
            let fy = (num(e, "clientY") - r.top()) / r.height();
            with(|a| {
                let changed = a.page.view.nav_to(fx, fy);
                a.page.view_moved(changed, false);
            });
        };
        listen(&nav, "pointerdown", move |e| {
            e.prevent_default();
            if let (Some(nav), Some(p)) = (html("nav"), e.dyn_ref::<PointerEvent>()) {
                let _ = nav.set_pointer_capture(p.pointer_id());
            }
            nav_to(&e);
        });
        listen(&nav, "pointermove", move |e| {
            let captured = match (html("nav"), e.dyn_ref::<PointerEvent>()) {
                (Some(nav), Some(p)) => nav.has_pointer_capture(p.pointer_id()),
                _ => false,
            };
            if captured {
                nav_to(&e);
            }
        });
        for ev in ["pointerup", "pointercancel"] {
            listen(&nav, ev, |_| {
                with(|a| a.page.settle());
            });
        }
    }

    // the toast's Undo
    listen(&page.d.toast, "click", |e| {
        if closest(&e, "button").is_none() {
            return;
        }
        with(|a| {
            a.page.d.toast.set_hidden(true);
            clear_timeout(a.page.toast_timer);
            if let Some(o) = a.page.toast_undo.take() {
                a.page.out(o);
            }
        });
    });

    // panels
    if let Ok(all) = doc().query_selector_all("[data-close]") {
        for i in 0..all.length() {
            if let Some(b) = all.item(i) {
                listen(&b, "click", |_| {
                    with(|a| a.page.open_panel(None));
                });
            }
        }
    }
    listen_id("layerList", "click", |e| {
        let Some(b) = closest(&e, "button[data-act]") else {
            return;
        };
        let act = b.get_attribute("data-act").unwrap_or_default();
        let Some(l) = b
            .get_attribute("data-l")
            .and_then(|l| l.parse::<Layer>().ok())
        else {
            return;
        };
        with(|a| {
            let p = &mut a.page;
            match act.as_str() {
                "eye" => {
                    if !p.hidden.shift_remove(&l) {
                        p.hidden.insert(l);
                    }
                    let k = local::hide_key(&p.key);
                    let v = local::hidden_json(&p.hidden);
                    p.ls_set(&k, &v);
                    p.base_redraw(false);
                    p.live_redraw();
                    p.render_layers();
                }
                "ld" | "lr" if p.edit => {
                    if !(p.online && p.ready) {
                        p.show_toast("Not connected. Try again in a moment.", None, 0);
                    } else if act == "ld" {
                        p.out(Out::LayerDelete { l });
                    } else {
                        p.out(Out::LayerRestore { l });
                    }
                }
                _ => {}
            }
        });
    });
    listen_id("shelfList", "click", |e| {
        let Some(b) = closest(&e, "button[data-k]") else {
            return;
        };
        let Some(k) = b
            .get_attribute("data-k")
            .and_then(|k| k.parse::<i64>().ok())
        else {
            return;
        };
        with(|a| {
            let App { inp, page, .. } = a;
            if page.not_connected() || (!page.edit && !page.is_local) {
                return;
            }
            if inp.editor.is_some() {
                inp.close_editor(page, true);
            }
            page.out(Out::Uncrumple { k });
            page.open_panel(None);
        });
    });
    listen_id("sharePanel", "click", |e| {
        if closest(&e, "#saveMmdBtn").is_some() {
            with(|a| a.page.save_mermaid());
            return;
        }
        let Some(b) = closest(&e, "button[data-copy]") else {
            return;
        };
        let Some(input) = b
            .get_attribute("data-copy")
            .and_then(|id| by_id::<HtmlInputElement>(&id))
        else {
            return;
        };
        let text = input.value();
        if text.is_empty() {
            return;
        }
        let done = {
            let b = b.clone();
            move || {
                b.set_text_content(Some("Copied"));
                timeout(1500, move || b.set_text_content(Some("Copy")));
            }
        };
        let fallback = {
            let done = done.clone();
            move || {
                let _ = input.focus();
                input.select();
                let ok = doc()
                    .dyn_ref::<web_sys::HtmlDocument>()
                    .is_some_and(|d| d.exec_command("copy").unwrap_or(false));
                if ok {
                    done();
                }
            }
        };
        let clip = Reflect::get(&win().navigator(), &JsValue::from_str("clipboard"))
            .unwrap_or(JsValue::UNDEFINED);
        let write = Reflect::get(&clip, &JsValue::from_str("writeText"))
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok());
        match write.filter(|_| clip.is_object()) {
            Some(f) => match f.call1(&clip, &JsValue::from_str(&text)) {
                Ok(p) => then(&p, move |_| done(), move |_| fallback()),
                Err(_) => fallback(),
            },
            None => fallback(),
        }
    });
    listen_id("importFile", "change", |_| import_chosen());
    listen_id("shareNow", "click", |_| {
        with(|a| a.page.ask_share());
    });
    listen_id("shareGo", "click", |_| {
        if with(|a| a.page.answer_share(Answer::Share)) == Some(true) {
            share_now();
        }
    });
    listen_id("shareCancel", "click", |_| {
        with(|a| a.page.answer_share(Answer::Cancel));
    });
    // a click on the dimmed backdrop, outside the box, is a Cancel
    listen_id("shareAsk", "click", |e| {
        if e.target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .is_some_and(|t| t.id() == "shareAsk")
        {
            with(|a| a.page.answer_share(Answer::Cancel));
        }
    });
    listen_id("shareAsk", "keydown", |e| {
        let Some(k) = e.dyn_ref::<KeyboardEvent>() else {
            return;
        };
        // the window's handler (Esc closes panels, Space pans) never sees the dialog's keys
        e.stop_propagation();
        let btns = ["shareCancel", "shareGo"];
        let focused = doc().active_element().map(|el| el.id());
        let at = btns.iter().position(|b| focused.as_deref() == Some(*b));
        match ask_key(&k.key(), k.shift_key(), at, btns.len()) {
            AskKey::Cancel => {
                e.prevent_default();
                with(|a| a.page.answer_share(Answer::Cancel));
            }
            AskKey::Focus(i) => {
                e.prevent_default();
                if let Some(b) = html(btns[i]) {
                    let _ = b.focus();
                }
            }
            AskKey::None => {}
        }
    });
    // the colour dropdown sits beside the bar, not in it: its buttons go the same way
    listen_id("colorMenu", "click", |e| {
        let Some(b) = closest(&e, "button") else {
            return;
        };
        with(|a| a.bar(&b));
    });
    // a tap on the colour button picks the circle it hit: the back one is the fill
    listen_id("colorBtn", "click", |e| {
        let back = closest(&e, "#fillDot").is_some();
        with(|a| {
            let open = !is_hidden("colorMenu");
            let changed = a.page.fill_slot != back;
            a.page.fill_slot = back;
            a.page.mark_tools();
            if open && changed {
                // the menu stays open on the other circle
                e.stop_propagation();
            }
        });
    });
    listen_id("shapeMenu", "click", |e| {
        with(|a| {
            let App { inp, page, .. } = a;
            inp.cancel_shape(page);
            if closest(&e, "#fillBtn").is_some() {
                page.fill = !page.fill;
                if !matches!(page.tool, Tool::Shape(_)) {
                    page.tool = page.shape_pick;
                }
                page.mark_tools();
                return;
            }
            let Some(b) = closest(&e, "button[data-shape]") else {
                return;
            };
            let t = match b.get_attribute("data-shape").as_deref() {
                Some("rect") => Tool::Shape(BoxKind::Rect),
                Some("ellipse") => Tool::Shape(BoxKind::Ellipse),
                Some("tri") => Tool::Shape(BoxKind::Tri),
                Some("cyl") => Tool::Shape(BoxKind::Cyl),
                Some("diamond") => Tool::Shape(BoxKind::Diamond),
                Some("hex") => Tool::Shape(BoxKind::Hex),
                Some("para") => Tool::Shape(BoxKind::Para),
                Some("doc") => Tool::Shape(BoxKind::Doc),
                Some("frame") => Tool::Shape(BoxKind::Frame),
                Some("line") => {
                    // A-297: the Arrow entry draws an arrow: no head switched off earlier keeps it plain
                    if page.heads == Heads::None {
                        page.heads = Heads::End;
                    }
                    Tool::Line
                }
                _ => return,
            };
            page.tool = t;
            page.shape_pick = t;
            page.open_menu(None);
            page.mark_tools();
        });
    });
    // the switches stay open while they are flipped, like the shape menu's fill
    listen_id("eraserMenu", "click", |e| {
        if closest(&e, "#eraseAllBtn").is_none() {
            return;
        }
        with(|a| {
            a.page.erase_all = !a.page.erase_all;
            a.page.mark_tools();
        });
    });
    // narrow screens: the rest of the tools sit behind "More"
    listen_id("moreBtn", "click", |_| {
        if let (Some(bar), Some(b)) = (html("bar"), html("moreBtn")) {
            let open = !bar.class_list().contains("open");
            let _ = bar.class_list().toggle_with_force("open", open);
            let _ = b.set_attribute("aria-expanded", if open { "true" } else { "false" });
        }
    });
    listen_id("textMenu", "click", |e| {
        // S2-3: size, alignment and colour act on the selection; with nothing selected they
        // are the defaults for what is drawn next
        if let Some(b) = closest(&e, "button[data-key]") {
            let (Some(k), Some(v)) = (b.get_attribute("data-key"), b.get_attribute("data-val"))
            else {
                return;
            };
            with(|a| {
                let App { inp, page, .. } = a;
                if inp.sel.is_empty() {
                    match k.as_str() {
                        "fs" => page.style.fs = input::fs_key(&v),
                        "ta" => page.style.ta = crate::shape::Align::from_key(&v),
                        "tc" => {
                            page.style.tc = if v == "auto" { None } else { Some(v.clone()) };
                            // new free text is drawn in the pen colour
                            if v != "auto" {
                                page.color = Some(v.clone());
                            }
                        }
                        _ => {}
                    }
                    page.show_toast("New text, shapes and arrows will use this.", None, 1500);
                } else {
                    inp.restyle_sel(page, &k, &v);
                }
                page.mark_tools();
            });
            return;
        }
        let Some(b) = closest(&e, "#boldBtn, #italicBtn") else {
            return;
        };
        with(|a| {
            let App { inp, page, .. } = a;
            inp.text_style(page, b.id() == "boldBtn");
            page.mark_tools();
        });
    });
    listen_id("dashMenu", "click", |e| {
        if closest(&e, "#hopBtn").is_some() {
            with(|a| {
                let page = &mut a.page;
                page.hop = !page.hop;
                remember("wb.hop", if page.hop { "1" } else { "0" });
                page.base_redraw(false);
                page.mark_tools();
            });
            return;
        }
        // line weight: the next lines, and the selected shapes and arrows
        if let Some(w) = closest(&e, "button[data-lw]").and_then(|b| b.get_attribute("data-lw")) {
            with(|a| {
                a.page.width = js_number(&w);
                let App { inp, page, .. } = a;
                inp.restyle_sel(page, "width", &w);
                page.open_menu(None);
                page.mark_tools();
            });
            return;
        }
        let Some(b) = closest(&e, "button[data-dash]") else {
            return;
        };
        let Some(d) = b
            .get_attribute("data-dash")
            .as_deref()
            .and_then(Dash::from_menu_key)
        else {
            return;
        };
        with(|a| {
            a.page.style.d = d;
            // with shapes or arrows selected, the choice restyles them too
            let App { inp, page, .. } = a;
            inp.restyle_sel(page, "dash", d.menu_key());
            page.open_menu(None);
            page.mark_tools();
        });
    });
    // the style menu: each button names a key and a value for the selected shapes and arrows
    listen_id("styleMenu", "click", |e| {
        if closest(&e, "#autoContrastBtn").is_some() {
            with(|a| {
                // the relay keeps the setting for the board and tells every browser
                let v = !a.inp.auto_contrast;
                net::Host::sock_send(
                    &mut a.page,
                    format!(r#"{{"t":"set","k":"auto_contrast","v":{v}}}"#),
                );
            });
            return;
        }
        let Some(b) = closest(&e, "button[data-key]") else {
            return;
        };
        let (Some(k), Some(v)) = (b.get_attribute("data-key"), b.get_attribute("data-val")) else {
            return;
        };
        with(|a| {
            let App { inp, page, .. } = a;
            if k == "bold" || k == "italic" {
                inp.text_style(page, k == "bold");
            } else {
                inp.restyle_sel(page, &k, &v);
            }
            page.mark_tools();
        });
    });
    // the gradient dial: drag for any direction, with a snap at 12, 3, 6 and 9 o'clock
    let dial_angle = |p: &PointerEvent| -> Option<f64> {
        let r = html("gradDial")?.get_bounding_client_rect();
        let (dx, dy) = (
            p.client_x() as f64 - (r.left() + r.width() / 2.0),
            p.client_y() as f64 - (r.top() + r.height() / 2.0),
        );
        if dx.hypot(dy) < 3.0 {
            return None;
        }
        let a = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
        let snap = (a / 90.0).round() * 90.0;
        Some(if (a - snap).abs() <= 6.0 {
            snap.rem_euclid(360.0)
        } else {
            a.round()
        })
    };
    listen_id("gradDial", "pointerdown", move |e| {
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        e.prevent_default();
        if let Some(t) = html("gradDial") {
            let _ = t.set_pointer_capture(p.pointer_id());
        }
        if let Some(a) = dial_angle(p) {
            with(|app| app.grad_angle(a));
        }
    });
    listen_id("gradDial", "pointermove", move |e| {
        let Some(p) = e.dyn_ref::<PointerEvent>() else {
            return;
        };
        if !html("gradDial").is_some_and(|t| t.has_pointer_capture(p.pointer_id())) {
            return;
        }
        if let Some(a) = dial_angle(p) {
            with(|app| app.grad_angle(a));
        }
    });
    for ev in ["pointerup", "pointercancel"] {
        listen_id("gradDial", ev, |e| {
            let Some(p) = e.dyn_ref::<PointerEvent>() else {
                return;
            };
            if html("gradDial").is_some_and(|t| t.has_pointer_capture(p.pointer_id())) {
                with(|app| app.colour_selection());
            }
        });
    }
    listen_id("gradDial", "keydown", |e| {
        let Some(k) = e.dyn_ref::<KeyboardEvent>() else {
            return;
        };
        let d = match k.key().as_str() {
            "ArrowRight" | "ArrowUp" => 15.0,
            "ArrowLeft" | "ArrowDown" => -15.0,
            _ => return,
        };
        e.prevent_default();
        with(|app| {
            if let Some(g) = app.page.style.gr {
                app.grad_angle((g.angle + d).rem_euclid(360.0));
                app.colour_selection();
            }
        });
    });
    listen_id("gradHard", "input", |_| {
        with(|app| {
            let Some(i) = by_id::<HtmlInputElement>("gradHard") else {
                return;
            };
            if let (Some(g), Ok(v)) = (app.page.style.gr.as_mut(), i.value().parse::<f64>()) {
                g.hard = (v / 100.0).clamp(0.0, 1.0);
            }
            app.page.mark_tools();
        });
    });
    listen_id("gradHard", "change", |_| {
        with(|app| app.colour_selection());
    });
    // the colour menu: drag on the shade area or hue strip; letting go keeps a recent colour
    for id in ["shadeArea", "hueStrip"] {
        listen_id(id, "pointerdown", move |e| {
            let Some(p) = e.dyn_ref::<PointerEvent>() else {
                return;
            };
            e.prevent_default();
            if let Some(t) = html(id) {
                let _ = t.set_pointer_capture(p.pointer_id());
            }
            let (x, y) = (p.client_x() as f64, p.client_y() as f64);
            with(|a| a.page.pick_at(id, x, y));
        });
        listen_id(id, "pointermove", move |e| {
            let Some(p) = e.dyn_ref::<PointerEvent>() else {
                return;
            };
            if !html(id).is_some_and(|t| t.has_pointer_capture(p.pointer_id())) {
                return;
            }
            let (x, y) = (p.client_x() as f64, p.client_y() as f64);
            with(|a| a.page.pick_at(id, x, y));
        });
        for ev in ["pointerup", "pointercancel"] {
            listen_id(id, ev, move |e| {
                let Some(p) = e.dyn_ref::<PointerEvent>() else {
                    return;
                };
                if html(id).is_some_and(|t| t.has_pointer_capture(p.pointer_id())) {
                    with(|a| {
                        a.page.pick_done();
                        a.colour_selection();
                    });
                }
            });
        }
    }
    listen_id("gridMenu", "click", |e| {
        if closest(&e, "#saveSvgBtn").is_some() {
            with(|a| {
                a.page.save_svg();
                a.page.open_menu(None);
            });
            return;
        }
        if closest(&e, "#autoSelBtn").is_some() {
            with(|a| {
                let page = &mut a.page;
                page.auto_select = !page.auto_select;
                remember("wb.autosel", if page.auto_select { "1" } else { "0" });
                page.mark_tools();
            });
            return;
        }
        let Some(b) = closest(&e, "button[data-grid]") else {
            return;
        };
        let Some(g) = b
            .get_attribute("data-grid")
            .as_deref()
            .and_then(Grid::from_key)
        else {
            return;
        };
        with(|a| {
            a.page.grid = g;
            a.page.open_menu(None);
            a.page.place_paper();
            a.page.mark_tools();
        });
    });
    listen_id("headMenu", "click", |e| {
        let Some(b) = closest(&e, "button[data-head]") else {
            return;
        };
        let Some(h) = b
            .get_attribute("data-head")
            .as_deref()
            .and_then(Heads::from_key)
        else {
            return;
        };
        with(|a| {
            a.page.heads = h;
            a.page.open_menu(None);
            a.page.mark_tools();
        });
    });

    listen_id("routeMenu", "click", |e| {
        if closest(&e, "#avoidBtn").is_some() {
            with(|a| {
                a.page.style.no_av = !a.page.style.no_av;
                let v = if a.page.style.no_av { "off" } else { "on" };
                let App { inp, page, .. } = a;
                inp.restyle_sel(page, "avoid", v);
                page.mark_tools();
            });
            return;
        }
        let Some(b) = closest(&e, "button[data-route]") else {
            return;
        };
        let Some(key) = b.get_attribute("data-route") else {
            return;
        };
        let rt = crate::route::RouteKind::from_key(&key);
        if rt.is_none() && key != "straight" {
            return;
        }
        with(|a| {
            a.page.bent = false;
            a.page.style.rt = rt;
            let App { inp, page, .. } = a;
            inp.restyle_sel(page, "route", &key);
            page.open_menu(None);
            page.mark_tools();
        });
    });

    // people
    listen(&page.d.who, "click", |_| {
        with(|a| {
            let p = &mut a.page;
            if let Some(n) = p.nudge.take() {
                clear_timeout(p.nudge_timer);
                p.who_dirty = true;
                p.jump_to_ping(n);
                return;
            }
            p.toggle_panel("whoPanel");
        });
    });
    listen_id("whoList", "click", |e| {
        let Some(b) = closest(&e, "button[data-l]") else {
            return;
        };
        let Some(l) = b
            .get_attribute("data-l")
            .and_then(|l| l.parse::<Layer>().ok())
        else {
            return;
        };
        with(|a| {
            let p = &mut a.page;
            let Some(ping) = p.last_ping.get(&Some(l)).cloned() else {
                return;
            };
            p.open_panel(None);
            p.jump_to_ping(ping);
        });
    });
    listen_id("nameIn", "change", |e| {
        let Some(i) = e
            .target()
            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
        else {
            return;
        };
        let n = names::clean_name(&i.value());
        let n = if n.is_empty() {
            names::roll_name(random(), random())
        } else {
            n
        };
        with_soon(move |a| a.set_name(n));
    });
    listen_id("reroll", "click", |_| {
        let n = names::roll_name(random(), random());
        with(|a| a.set_name(n));
    });
    listen_id("hueIn", "change", |e| {
        let Some(i) = e
            .target()
            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
        else {
            return;
        };
        let h = hue_of(&i.value());
        with_soon(move |a| {
            a.page.my_hue = Some(h);
            remember("wb.hue", &h.to_string());
            a.page.label_dirty = true;
        });
    });

    // the pen lag meter's Copy button: the readout it belongs to shows only with `?lag=1`
    listen_id("lagCopy", "click", |_| {
        let Some(text) = meter(|m| m.copy()) else {
            return;
        };
        let say = |t: &'static str| {
            set_text("lagCopy", t);
            timeout(1500, || set_text("lagCopy", "Copy"));
        };
        let clip = Reflect::get(&win().navigator(), &JsValue::from_str("clipboard"))
            .unwrap_or(JsValue::UNDEFINED);
        let write = Reflect::get(&clip, &JsValue::from_str("writeText"))
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok());
        match write
            .filter(|_| clip.is_object())
            .map(|f| f.call1(&clip, &JsValue::from_str(&text)))
        {
            Some(Ok(p)) => then(&p, move |_| say("Copied"), move |_| say("Not copied")),
            _ => say("Not copied"),
        }
    });
}

/// Council G6: a panic leaves [`with`]'s borrow of the app held, so every later event is
/// dropped and the page stops without a word. Say so instead, and offer a reload. The hook
/// borrows nothing and cannot panic itself.
fn on_panic(info: &std::panic::PanicHookInfo<'_>) {
    web_sys::console::error_1(&JsValue::from_str(&format!("the page stopped: {info}")));
    let Some(card) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("broke"))
    else {
        return;
    };
    let _ = card.remove_attribute("hidden");
}

/// A-270 S2: one history-panel row as text (see `history_view`); `boot.js` only shows it.
#[wasm_bindgen]
pub fn history_row(snapshot: &str, now: f64) -> String {
    crate::history_view::row(snapshot, now as u64)
}

/// A-270 S2: a diff summary as one line of text.
#[wasm_bindgen]
pub fn history_diff(summary: &str) -> String {
    crate::history_view::diff(summary)
}

/// The page's entry point, called by `boot.js` once the module is loaded.
#[wasm_bindgen]
pub fn start() {
    std::panic::set_hook(Box::new(on_panic));
    let t0 = now();
    let Some(page) = Page::new() else { return };
    let t1 = now();
    wire(&page);
    // where start-up time goes, apart from instantiation (boot.js logs that)
    web_sys::console::log_1(&JsValue::from_str(&format!(
        "join: start-up: page built {:.0} ms, wired {:.0} ms",
        t1 - t0,
        now() - t1
    )));
    let mut conn = Conn::default();
    conn.engine = "wasm".into();
    let app = Rc::new(RefCell::new(App {
        conn,
        inp: Input::default(),
        page,
    }));
    APP.with(|a| *a.borrow_mut() = Some(app));
    lag_start();
    with(|a| a.boot());
}

// ---- the right-click menu -------------------------------------------------------------

/// One entry of the right-click menu.
enum Ent {
    Head(&'static str),
    Sep,
    /// A row of small buttons: (label or colour, act, title).
    Row(Vec<(String, String, String)>, bool),
    Item(String, String, Option<bool>),
}

impl Ent {
    fn node(&self) -> HtmlElement {
        match self {
            Ent::Head(t) => el("div", Some("head"), Some(t)),
            Ent::Sep => el("hr", None, None),
            Ent::Row(items, swatch) => {
                let r = el("div", Some("sw-row"), None);
                attr(&r, "role", "group");
                for (label, act, title) in items {
                    let icon = !*swatch && label.starts_with("<svg");
                    let b = button(if *swatch || icon { "" } else { label });
                    if icon {
                        b.set_inner_html(label);
                    }
                    attr(&b, "role", "menuitem");
                    attr(&b, "data-act", act);
                    attr(&b, "title", title);
                    attr(&b, "aria-label", title);
                    if *swatch {
                        b.set_class_name("sw");
                        css(&b, "--sw", label);
                    }
                    let _ = r.append_child(&b);
                }
                r
            }
            Ent::Item(label, act, checked) => {
                let b = button(label);
                attr(&b, "data-act", act);
                match checked {
                    Some(c) => {
                        attr(&b, "role", "menuitemcheckbox");
                        attr(&b, "aria-checked", if *c { "true" } else { "false" });
                    }
                    None => attr(&b, "role", "menuitem"),
                }
                b
            }
        }
    }
}

const CTX_COLOURS: [(&str, &str); 8] = [
    ("#1f2937", "ink"),
    ("#2563eb", "blue"),
    ("#16a34a", "green"),
    ("#f59e0b", "amber"),
    ("#dc2626", "red"),
    ("#7c3aed", "purple"),
    ("#0d9488", "teal"),
    ("#6b7280", "grey"),
];
const CTX_FILLS: [(&str, &str); 8] = [
    ("#dbeafe", "light blue"),
    ("#dcfce7", "light green"),
    ("#fef3c7", "light amber"),
    ("#fee2e2", "light red"),
    ("#ede9fe", "light purple"),
    ("#ccfbf1", "light teal"),
    ("#f3f4f6", "light grey"),
    ("#ffffff", "white"),
];

fn ctx_row(key: &str, cols: &[(&str, &str)]) -> Ent {
    Ent::Row(
        cols.iter()
            .map(|(c, n)| (c.to_string(), format!("{key}:{c}"), n.to_string()))
            .collect(),
        true,
    )
}

fn ctx_texts(key: &str, items: &[(&str, &str)]) -> Ent {
    Ent::Row(
        items
            .iter()
            .map(|(l, v)| (l.to_string(), format!("{key}:{v}"), l.to_string()))
            .collect(),
        false,
    )
}

fn ctx_order() -> Vec<Ent> {
    vec![
        Ent::Sep,
        Ent::Item("Bring to front".into(), "order:front".into(), None),
        Ent::Item("Bring forward".into(), "order:forward".into(), None),
        Ent::Item("Send backward".into(), "order:backward".into(), None),
        Ent::Item("Send to back".into(), "order:back".into(), None),
    ]
}

fn ctx_tail() -> Vec<Ent> {
    vec![
        Ent::Sep,
        Ent::Item("Duplicate".into(), "dup".into(), None),
        Ent::Item("Copy".into(), "copy".into(), None),
        Ent::Item("Delete".into(), "delete".into(), None),
    ]
}

/// The entries for what the click was on.
fn ctx_entries(
    kind: input::Ctx,
    grid_on: bool,
    sketch: bool,
    avoid: Option<bool>,
    shadow: Option<bool>,
    gradient: Option<bool>,
    wrap: Option<bool>,
) -> Vec<Ent> {
    use input::Ctx;
    let mut v = Vec::new();
    match kind {
        Ctx::Canvas => {
            v.push(Ent::Item("Paste".into(), "paste".into(), None));
            v.push(Ent::Item("Select all".into(), "selall".into(), None));
            v.push(Ent::Sep);
            v.push(Ent::Head("Add shape here"));
            v.push(ctx_texts(
                "add",
                &[
                    ("Box", "rect"),
                    ("Circle", "ellipse"),
                    ("Diamond", "diamond"),
                    ("Triangle", "tri"),
                    ("Cylinder", "cyl"),
                    ("Hexagon", "hex"),
                    ("Document", "doc"),
                ],
            ));
            v.push(Ent::Sep);
            v.push(Ent::Item("Grid".into(), "grid".into(), Some(grid_on)));
            v.push(Ent::Item(
                "Sketch look".into(),
                "sketch".into(),
                Some(sketch),
            ));
            v.push(Ent::Item("Zoom to fit".into(), "fit".into(), None));
        }
        Ctx::Shape | Ctx::Multi => {
            if kind == Ctx::Shape {
                v.push(Ent::Head("Fill"));
                v.push(ctx_row("fill", &CTX_COLOURS[1..7]));
                v.push(Ent::Row(
                    std::iter::once((
                        "transparent".to_string(),
                        "fill:none".to_string(),
                        "no fill".to_string(),
                    ))
                    .chain(
                        CTX_FILLS
                            .iter()
                            .map(|(c, n)| (c.to_string(), format!("fill:{c}"), n.to_string())),
                    )
                    .collect(),
                    true,
                ));
            }
            v.push(Ent::Head("Outline"));
            v.push(ctx_row("stroke", &CTX_COLOURS));
            v.push(ctx_texts(
                "width",
                &[
                    ("Thin", "0.002"),
                    ("Medium", "0.004"),
                    ("Thick", "0.006"),
                    ("Heavy", "0.009"),
                ],
            ));
            v.push(ctx_texts(
                "dash",
                &[("Solid", "solid"), ("Dashed", "dash"), ("Dotted", "dot")],
            ));
            v.push(Ent::Head("Text"));
            v.push(ctx_texts(
                "fs",
                &[
                    ("XS", "XS"),
                    ("S", "S"),
                    ("M", "M"),
                    ("L", "L"),
                    ("XL", "XL"),
                ],
            ));
            v.push(Ent::Row(
                vec![
                    ("B".into(), "bold".into(), "Bold".into()),
                    ("I".into(), "italic".into(), "Italic".into()),
                    ("<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" aria-hidden=\"true\"><path d=\"M4 6H20\"/><path d=\"M4 10H14\"/><path d=\"M4 14H20\"/><path d=\"M4 18H14\"/></svg>".into(), "ta:l".into(), "Align left".into()),
                    ("<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" aria-hidden=\"true\"><path d=\"M4 6H20\"/><path d=\"M7 10H17\"/><path d=\"M4 14H20\"/><path d=\"M7 18H17\"/></svg>".into(), "ta:c".into(), "Align centre".into()),
                    ("<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" aria-hidden=\"true\"><path d=\"M4 6H20\"/><path d=\"M10 10H20\"/><path d=\"M4 14H20\"/><path d=\"M10 18H20\"/></svg>".into(), "ta:r".into(), "Align right".into()),
                ],
                false,
            ));
            v.push(ctx_row("tc", &CTX_COLOURS));
            if let Some(on) = wrap {
                v.push(Ent::Item(
                    "Wrap text".into(),
                    format!("wrap:{}", if on { "off" } else { "on" }),
                    Some(on),
                ));
            }
            v.push(Ent::Head("Corners"));
            v.push(ctx_texts("rr", &[("Square", "0"), ("Round", "0.25")]));
            if let Some(on) = gradient {
                v.push(Ent::Item(
                    "Gradient\u{2026}".into(),
                    "gradpanel".into(),
                    Some(on),
                ));
            }
            if let Some(on) = shadow {
                v.push(Ent::Item(
                    "Shadow".into(),
                    format!("shadow:{}", if on { "off" } else { "on" }),
                    Some(on),
                ));
            }
            v.extend(ctx_order());
            v.extend(ctx_tail());
        }
        Ctx::Line => {
            v.push(Ent::Head("Colour"));
            v.push(ctx_row("stroke", &CTX_COLOURS));
            v.push(Ent::Head("Line"));
            v.push(ctx_texts(
                "dash",
                &[("Solid", "solid"), ("Dashed", "dash"), ("Dotted", "dot")],
            ));
            v.push(ctx_texts(
                "width",
                &[
                    ("Thin", "0.002"),
                    ("Medium", "0.004"),
                    ("Thick", "0.006"),
                    ("Heavy", "0.009"),
                ],
            ));
            v.push(Ent::Head("Route"));
            v.push(ctx_texts(
                "route",
                &[
                    ("Straight", "straight"),
                    ("Elbow", "elbow"),
                    ("Curve", "curve"),
                    ("Lazy", "lazy"),
                ],
            ));
            if let Some(on) = avoid {
                v.push(Ent::Item(
                    "Avoid shapes".into(),
                    format!("avoid:{}", if on { "off" } else { "on" }),
                    Some(on),
                ));
            }
            v.push(Ent::Head("Arrowheads"));
            v.push(ctx_texts(
                "heads",
                &[
                    ("None", "none"),
                    ("End", "end"),
                    ("Start", "start"),
                    ("Both", "both"),
                ],
            ));
            v.extend(ctx_order());
            v.extend(ctx_tail());
        }
    }
    v
}

fn wire_ctx() {
    listen_id("ctxMenu", "click", |e| {
        let Some(b) = closest(&e, "button[data-act]") else {
            return;
        };
        let Some(act) = b.get_attribute("data-act") else {
            return;
        };
        with(|a| {
            // a choice that restyles keeps the menu out of the way
            set_hidden("ctxMenu", true);
            a.ctx_act(&act);
        });
    });
    listen_id("ctxMenu", "keydown", |e| {
        let Some(k) = e.dyn_ref::<KeyboardEvent>() else {
            return;
        };
        let key = k.key();
        if key == "Escape" {
            e.stop_propagation();
            e.prevent_default();
            set_hidden("ctxMenu", true);
            return;
        }
        let Some(m) = html("ctxMenu") else { return };
        let Ok(list) = m.query_selector_all("button") else {
            return;
        };
        let items: Vec<HtmlElement> = (0..list.length())
            .filter_map(|i| list.item(i).and_then(|n| n.dyn_into().ok()))
            .collect();
        let cur = doc()
            .active_element()
            .and_then(|a| items.iter().position(|b| b.is_same_node(Some(&a))));
        let n = items.len();
        if n == 0 {
            return;
        }
        let next = match key.as_str() {
            "ArrowDown" | "ArrowRight" => cur.map_or(0, |i| (i + 1) % n),
            "ArrowUp" | "ArrowLeft" => cur.map_or(n - 1, |i| (i + n - 1) % n),
            "Home" => 0,
            "End" => n - 1,
            "Tab" => {
                set_hidden("ctxMenu", true);
                return;
            }
            _ => return,
        };
        e.prevent_default();
        let _ = items[next].focus();
    });
    // an outside click closes it
    listen(&win(), "pointerdown", |e| {
        if closest(&e, "#ctxMenu").is_none() {
            set_hidden("ctxMenu", true);
        }
    });
}
