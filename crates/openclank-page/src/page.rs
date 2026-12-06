//! The page in the browser: its connection to the relay, the screen painted
//! as rows of text, the key row, the text box, touches, and the line under
//! the screen that says whether the phone is connected or what the page is
//! waiting for. It pairs from the link it was opened with, or reconnects
//! with what it kept in the page's storage, and opens the connection again
//! a while after it drops or the session has said nothing for a while.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{ArrayBuffer, Date, Uint8Array};
use openclank_noise::event::{CONTROL, Code, Key, SHIFT};
use openclank_noise::{Closing, Event, GONE_AFTER, Link, REPLACED, Refusal, STILL_HERE_EVERY, hex};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;
use web_sys::{
    BinaryType, CloseEvent, Document, Element, HtmlElement, HtmlTextAreaElement, MessageEvent,
    PointerEvent, WebSocket, Window,
};

use crate::grid::Grid;
use crate::paint;
use crate::phone::{self, Heard, Outbox, Paired, Phone, Refused, UPDATE_THE_RELAY, Unsent};

/// Where the page keeps a paired phone.
const KEPT: &str = "openclank-phone";

/// Where the page marks, for its tab, that it loaded itself again for a
/// refusal of its version.
const RELOADED: &str = "openclank-reloaded";

/// The first wait before connecting again, in milliseconds; each failure
/// doubles it, up to [`LONGEST_WAIT`].
const FIRST_WAIT: i32 = 1_000;

/// The longest wait before connecting again.
const LONGEST_WAIT: i32 = 30_000;

/// How far a drag moves for one scroll notch, in pixels.
const NOTCH: i32 = 24;

/// What the line under the screen says while the phone is connected.
const CONNECTED: &str = "Connected";

/// The page and all it holds.
struct Page {
    window: Window,
    document: Document,
    screen: HtmlElement,
    cursor: HtmlElement,
    rows: Vec<Element>,
    notice: HtmlElement,
    text: HtmlTextAreaElement,
    unconfirmed: HtmlElement,
    grid: Grid,
    /// The pairing's link, until the phone is paired.
    link: Option<Link>,
    socket: Option<WebSocket>,
    phone: Option<Phone>,
    /// The size last said to the session.
    size: Option<(u16, u16)>,
    /// The text box's prompt on its way.
    outbox: Outbox,
    /// When the session last said anything, in milliseconds since the epoch.
    heard_at: f64,
    wait: i32,
    /// Whether the connection should open again once it drops.
    again: bool,
}

/// Starts the page, pairing with `link`, the fragment the page was opened
/// with, which its bootstrap has already taken out of the address, or
/// reconnecting with what the page kept.
///
/// # Errors
///
/// Returns what the page lacks to start.
#[wasm_bindgen]
pub fn start(link: &str) -> Result<(), JsValue> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let element = |id: &str| {
        document
            .get_element_by_id(id)
            .ok_or_else(|| format!("no #{id}"))
    };
    let screen: HtmlElement = element("screen")?.dyn_into()?;
    let cursor: HtmlElement = document.create_element("div")?.dyn_into()?;
    cursor.set_class_name("cursor");
    let notice: HtmlElement = element("notice")?.dyn_into()?;
    let text: HtmlTextAreaElement = element("text")?.dyn_into()?;
    let unconfirmed: HtmlElement = element("unconfirmed")?.dyn_into()?;
    let link = Link::from_fragment(link).ok();
    let page = Rc::new(RefCell::new(Page {
        window: window.clone(),
        document: document.clone(),
        screen: screen.clone(),
        cursor,
        rows: Vec::new(),
        notice: notice.clone(),
        text,
        unconfirmed,
        grid: Grid::default(),
        link,
        socket: None,
        phone: None,
        size: None,
        outbox: Outbox::default(),
        heard_at: 0.0,
        wait: FIRST_WAIT,
        again: true,
    }));
    listen(&page, &element("keys")?, &element("send")?, &notice);
    touches(&page, &screen);
    let resized = {
        let page = Rc::clone(&page);
        move |_: web_sys::Event| page.borrow_mut().fit()
    };
    on::<web_sys::Event>(&window, "resize", resized.clone());
    if let Some(viewport) = window.visual_viewport() {
        on::<web_sys::Event>(&viewport, "resize", resized);
    }
    {
        // A phone coming back from its lock screen looks at once, since
        // its timers were held meanwhile.
        let page = Rc::clone(&page);
        on::<web_sys::Event>(&document, "visibilitychange", move |_| tick(&page));
    }
    let ticking = Closure::<dyn FnMut()>::new({
        let page = Rc::clone(&page);
        move || tick(&page)
    });
    let every = i32::try_from(STILL_HERE_EVERY.as_millis()).unwrap_or(i32::MAX);
    window.set_interval_with_callback_and_timeout_and_arguments_0(
        ticking.as_ref().unchecked_ref(),
        every,
    )?;
    ticking.forget();
    connect(&page);
    Ok(())
}

/// Tells the session the phone is still here, once it's connected, or
/// gives the connection up once the session has said nothing for
/// [`GONE_AFTER`], and opens it again.
fn tick(page: &Rc<RefCell<Page>>) {
    let mut held = page.borrow_mut();
    if !held.phone.as_ref().is_some_and(Phone::connected) {
        return;
    }
    if Date::now() - held.heard_at < GONE_AFTER.as_secs_f64() * 1000.0 {
        if let Some(Ok(message)) = held.phone.as_mut().and_then(Phone::still_here) {
            held.send_bytes(&message);
        }
        return;
    }
    // A socket whose network has gone can take minutes to say it closed,
    // so the page doesn't wait for it: its close is no longer this page's.
    if let Some(socket) = held.socket.take() {
        let _ = socket.close();
    }
    drop(held);
    Page::ended(page, false);
}

/// Calls `act` on each `name` event of `target`, for as long as the page
/// lives.
fn on<E: wasm_bindgen::convert::FromWasmAbi + 'static>(
    target: &web_sys::EventTarget,
    name: &str,
    act: impl FnMut(E) + 'static,
) {
    let closure = Closure::<dyn FnMut(E)>::new(act);
    let _ = target.add_event_listener_with_callback(name, closure.as_ref().unchecked_ref());
    closure.forget();
}

/// The key row, the Send button, and a tap on the notice that takes the
/// phone back from another device.
fn listen(page: &Rc<RefCell<Page>>, keys: &Element, send: &Element, notice: &HtmlElement) {
    {
        let page = Rc::clone(page);
        on::<web_sys::Event>(keys, "click", move |event| {
            let key = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok())
                .and_then(|button| button.get_attribute("data-key"))
                .and_then(|name| key(&name));
            if let Some(key) = key {
                page.borrow_mut().key(key);
            }
        });
    }
    {
        let page = Rc::clone(page);
        on::<web_sys::Event>(send, "click", move |_| page.borrow_mut().prompt());
    }
    let page = Rc::clone(page);
    on::<web_sys::Event>(notice, "click", move |_| {
        let taking_back = !page.borrow().again && page.borrow().phone.is_none();
        if taking_back {
            page.borrow_mut().again = true;
            connect(&page);
        }
    });
}

/// The key a button's `data-key` names.
fn key(name: &str) -> Option<Key> {
    let (code, modifiers) = match name {
        "Esc" => (Code::Esc, 0),
        "Ctrl+C" => (Code::Char('c'), CONTROL),
        "Tab" => (Code::Tab, 0),
        "Shift+Tab" => (Code::BackTab, SHIFT),
        "Left" => (Code::Left, 0),
        "Up" => (Code::Up, 0),
        "Down" => (Code::Down, 0),
        "Right" => (Code::Right, 0),
        "PageUp" => (Code::PageUp, 0),
        "PageDown" => (Code::PageDown, 0),
        "Enter" => (Code::Enter, 0),
        _ => return None,
    };
    Some(Key { code, modifiers })
}

/// A drag on the screen scrolls it a notch at a time and a tap is sent at
/// its cell; neither while text is selected, so the selection's handles
/// can cross the screen.
fn touches(page: &Rc<RefCell<Page>>, screen: &HtmlElement) {
    let down = Rc::new(RefCell::new(None::<(i32, i32, bool)>));
    {
        let down = Rc::clone(&down);
        on::<PointerEvent>(screen, "pointerdown", move |event| {
            *down.borrow_mut() = Some((event.client_x(), event.client_y(), false));
        });
    }
    {
        let (down, page) = (Rc::clone(&down), Rc::clone(page));
        on::<PointerEvent>(screen, "pointermove", move |event| {
            let mut down = down.borrow_mut();
            let Some((x, y, _)) = *down else {
                return;
            };
            let moved = event.client_y() - y;
            if moved.abs() >= NOTCH {
                *down = Some((x, event.client_y(), true));
                page.borrow_mut().scroll(moved < 0);
            }
        });
    }
    let page = Rc::clone(page);
    on::<PointerEvent>(screen, "pointerup", move |event| {
        if let Some((_, _, false)) = down.borrow_mut().take() {
            page.borrow_mut().tap(event.client_x(), event.client_y());
        }
    });
}

/// Opens the connection to the relay, pairing or reconnecting as the page
/// can.
fn connect(page: &Rc<RefCell<Page>>) {
    let mut held = page.borrow_mut();
    let started = match (&held.link, held.kept()) {
        (Some(link), _) => Phone::pair(link, &name(&held.window)),
        (None, Some(paired)) => Phone::reconnect(paired),
        (None, None) => {
            held.say("Scan the code /remote shows at your computer to pair this phone.");
            return;
        }
    };
    let Ok((phone, first)) = started else {
        held.say("This browser can't make the keys the remote needs.");
        return;
    };
    let room = hex(&phone.paired().room);
    let location = held.window.location();
    let scheme = match location.protocol().as_deref() {
        Ok("http:") => "ws",
        _ => "wss",
    };
    let host = location.host().unwrap_or_default();
    let Ok(socket) = WebSocket::new(&format!("{scheme}://{host}/page?room={room}")) else {
        drop(held);
        retry(page);
        return;
    };
    socket.set_binary_type(BinaryType::Arraybuffer);
    {
        let socket2 = socket.clone();
        on::<web_sys::Event>(&socket, "open", move |_| {
            for message in &first {
                let _ = socket2.send_with_u8_array(message);
            }
        });
    }
    // A socket the page gave up on may still say something; only the
    // current one is heard.
    let current = {
        let (page, this) = (Rc::clone(page), socket.clone());
        move || page.borrow().socket.as_ref() == Some(&this)
    };
    {
        let (page, current) = (Rc::clone(page), current.clone());
        on::<MessageEvent>(&socket, "message", move |event| {
            if let (true, Ok(buffer)) = (current(), event.data().dyn_into::<ArrayBuffer>()) {
                Page::heard(&page, &Uint8Array::new(&buffer).to_vec());
            }
        });
    }
    {
        let page = Rc::clone(page);
        on::<CloseEvent>(&socket, "close", move |event| {
            if current() {
                Page::ended(&page, event.code() == REPLACED);
            }
        });
    }
    held.say(if held.link.is_some() {
        "Pairing…"
    } else {
        "Connecting…"
    });
    held.socket = Some(socket);
    held.phone = Some(phone);
}

/// Opens the connection again after the wait, doubling the next one.
fn retry(page: &Rc<RefCell<Page>>) {
    let mut held = page.borrow_mut();
    let wait = held.wait;
    held.wait = (wait * 2).min(LONGEST_WAIT);
    let again = Rc::clone(page);
    let closure = Closure::<dyn FnMut()>::once(move || connect(&again));
    let _ = held
        .window
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            closure.as_ref().unchecked_ref(),
            wait,
        );
    closure.forget();
}

/// What the phone calls itself, which the desk shows.
fn name(window: &Window) -> String {
    let agent = window.navigator().user_agent().unwrap_or_default();
    ["iPhone", "iPad", "Android"]
        .into_iter()
        .find(|device| agent.contains(device))
        .map_or("Phone", |device| {
            if device == "Android" {
                "Android phone"
            } else {
                device
            }
        })
        .to_owned()
}

impl Page {
    /// The paired phone the page kept, if any.
    fn kept(&self) -> Option<Paired> {
        let storage = self.window.local_storage().ok()??;
        Paired::from_text(&storage.get_item(KEPT).ok()??)
    }

    fn say(&self, text: &str) {
        self.notice.set_text_content(Some(text));
    }

    /// Takes in `bytes`, the session's next message.
    fn heard(page: &Rc<RefCell<Self>>, bytes: &[u8]) {
        let mut held = page.borrow_mut();
        held.heard_at = Date::now();
        let heard = match held.phone.as_mut().map(|phone| phone.take(bytes)) {
            Some(Ok(heard)) => heard,
            // The page starts again.
            Some(Err(_)) => return held.drop_socket(),
            None => return,
        };
        for heard in heard {
            held.hear(heard);
        }
    }

    fn hear(&mut self, heard: Heard) {
        if heard.forgets()
            && let Ok(Some(storage)) = self.window.local_storage()
        {
            let _ = storage.remove_item(KEPT);
        }
        match heard {
            Heard::Reply(message) => self.send_bytes(&message),
            Heard::Code(code) => {
                self.say(&format!(
                    "Your computer asks to pair this phone. Say yes there if it shows {code}."
                ));
                self.fit();
            }
            Heard::Connected => {
                if let (Some(phone), Ok(Some(storage))) = (&self.phone, self.window.local_storage())
                {
                    let _ = storage.set_item(KEPT, &phone.paired().to_text());
                }
                if let Ok(Some(storage)) = self.window.session_storage() {
                    let _ = storage.remove_item(RELOADED);
                }
                self.link = None;
                self.wait = FIRST_WAIT;
                self.say(CONNECTED);
                self.fit();
            }
            Heard::Update(update) => {
                let changed = self.grid.apply(&update);
                self.paint(&changed);
            }
            Heard::Taken(taken) => {
                if self.outbox.taken(taken, &self.text.value()) {
                    self.text.set_value("");
                }
            }
            Heard::Refused(refusal) => self.refused(refusal),
            Heard::Closing(Closing::Forgotten) => self.refused(Refusal::NotPaired),
            Heard::Closing(Closing::TurnedOff) => {
                self.again = false;
                self.say("Disconnected: remote was turned off at your computer. Tap here once it's on again.");
                self.drop_socket();
            }
        }
    }

    fn refused(&mut self, refusal: Refusal) {
        self.again = false;
        self.drop_socket();
        let holding = !self.text.value().is_empty() || !self.unconfirmed.hidden();
        let text = match phone::refused(refusal, self.reloaded(), holding) {
            Refused::Say(text) => text,
            Refused::Reload if self.reload().is_ok() => return,
            Refused::Reload => UPDATE_THE_RELAY,
        };
        self.say(text);
    }

    /// Whether the page has loaded itself again for a refusal since it was
    /// last connected; when it can't tell, it says so, so it never loops.
    fn reloaded(&self) -> bool {
        self.window
            .session_storage()
            .ok()
            .flatten()
            .is_none_or(|storage| storage.get_item(RELOADED).ok().flatten().is_some())
    }

    /// Loads the page again, marked as reloaded, with the pairing's link
    /// back in the address for the page to pair from.
    fn reload(&self) -> Result<(), JsValue> {
        self.window
            .session_storage()?
            .ok_or("no session storage")?
            .set_item(RELOADED, "")?;
        if let Some(link) = &self.link {
            let address = format!("#{}", link.fragment());
            self.window
                .history()?
                .replace_state_with_url(&JsValue::NULL, "", Some(&address))?;
        }
        self.window.location().reload()
    }

    /// The connection ended, `replaced` when another device took the
    /// phone's place, or it's opened again after a wait. A prompt the
    /// session hadn't taken is marked, never sent again by itself.
    fn ended(page: &Rc<RefCell<Self>>, replaced: bool) {
        let mut held = page.borrow_mut();
        held.socket = None;
        held.phone = None;
        held.size = None;
        if held.outbox.dropped() {
            held.unconfirmed.set_hidden(false);
        }
        if replaced {
            held.again = false;
            held.say("Opened on another device. Tap here to take it back.");
            return;
        }
        if !held.again {
            return;
        }
        held.say("Reconnecting…");
        drop(held);
        retry(page);
    }

    fn drop_socket(&self) {
        if let Some(socket) = &self.socket {
            let _ = socket.close();
        }
    }

    fn send_bytes(&self, message: &[u8]) {
        if let Some(socket) = &self.socket {
            let _ = socket.send_with_u8_array(message);
        }
    }

    /// Sends `event`, once the phone has a channel.
    fn send(&mut self, event: &Event) -> bool {
        match self.phone.as_mut().and_then(|phone| phone.send(event)) {
            Some(Ok(message)) => {
                self.send_bytes(&message);
                true
            }
            _ => false,
        }
    }

    fn key(&mut self, key: Key) {
        if let Some(event) = self.phone.as_ref().map(|phone| phone.key(key)) {
            self.send(&event);
        }
    }

    fn scroll(&mut self, down: bool) {
        if !self.selected() {
            self.send(&Event::Scroll { down });
        }
    }

    /// Sends a tap at the cell under `x`, `y` on the screen.
    fn tap(&mut self, x: i32, y: i32) {
        if self.selected() || self.grid.width() == 0 {
            return;
        }
        let area = self.screen.get_bounding_client_rect();
        let column = (f64::from(x) - area.left()) / (area.width() / f64::from(self.grid.width()));
        let row = (f64::from(y) - area.top()) / (area.height() / f64::from(self.grid.height()));
        if let (Some(x), Some(y)) = (cell(column), cell(row)) {
            self.send(&Event::Tap { x, y });
        }
    }

    /// Sends the text box's text as a prompt, once the phone is connected;
    /// it stays in the box until the session takes it, and another waits
    /// for that. One too long to send stays, and the page says so.
    fn prompt(&mut self) {
        if !self.phone.as_ref().is_some_and(Phone::connected) {
            return;
        }
        match self.outbox.send(&self.text.value()) {
            Ok(prompt) => {
                self.unconfirmed.set_hidden(true);
                // A notice that the last one was too long is done with.
                self.say(CONNECTED);
                if !self.send(&prompt) {
                    // The channel failed: the page starts again.
                    self.outbox.dropped();
                    self.drop_socket();
                }
            }
            Err(Unsent::TooLong) => self.say("This is too long to send at once; send it in parts."),
            Err(Unsent::Blank | Unsent::Waiting) => {}
        }
    }

    fn selected(&self) -> bool {
        self.window
            .get_selection()
            .ok()
            .flatten()
            .is_some_and(|selection| !selection.is_collapsed())
    }

    /// Says the screen's size in cells to the session when it changed: as
    /// many columns and rows of the font as fit.
    fn fit(&mut self) {
        // The keyboard shrinks the visual viewport and, on an iPhone, not
        // the layout, so the page takes the visual viewport's height first.
        if let (Some(viewport), Some(root)) = (
            self.window.visual_viewport(),
            self.document
                .document_element()
                .and_then(|root| root.dyn_into::<HtmlElement>().ok()),
        ) {
            let _ = root
                .style()
                .set_property("--height", &format!("{}px", viewport.height()));
        }
        let Some(probe) = self.document.get_element_by_id("probe") else {
            return;
        };
        // The probe is ten cells across and one row high.
        let cell = probe.get_bounding_client_rect();
        let area = self.screen.get_bounding_client_rect();
        let view = self
            .document
            .get_element_by_id("view")
            .map(|view| view.get_bounding_client_rect());
        let (Some(view), true) = (view, cell.width() > 0.0 && cell.height() > 0.0) else {
            return;
        };
        let columns = cells(area.width() / (cell.width() / 10.0));
        let rows = cells(view.height() / cell.height());
        if self.size != Some((columns, rows))
            && self.send(&Event::Resize {
                width: columns,
                height: rows,
            })
        {
            self.size = Some((columns, rows));
        }
    }

    /// Paints `changed` rows of the grid, and the cursor.
    fn paint(&mut self, changed: &[u16]) {
        let height = usize::from(self.grid.height());
        if self.rows.len() != height {
            self.screen.set_text_content(None);
            self.rows.clear();
            for _ in 0..height {
                if let Ok(row) = self.document.create_element("div") {
                    row.set_class_name("row");
                    let _ = self.screen.append_child(&row);
                    self.rows.push(row);
                }
            }
            let _ = self.screen.append_child(&self.cursor);
        }
        for &y in changed {
            if let Some(row) = self.rows.get(usize::from(y)) {
                paint::row(&self.document, row, &self.grid.runs(y));
            }
        }
        let rule = self.grid.cursor().map_or_else(
            || "display:none".to_owned(),
            |(x, y)| format!("display:block;left:{x}ch;top:calc({y} * var(--line))"),
        );
        // Through the element's style, which the page's security policy
        // allows where it refuses a style attribute.
        self.cursor.style().set_css_text(&rule);
        if self.size.is_none() {
            self.fit();
        }
    }
}

/// `value` cells, or `None` outside a screen's.
fn cell(value: f64) -> Option<u16> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held within u16's range first"
    )]
    (0.0..f64::from(u16::MAX))
        .contains(&value)
        .then_some(value as u16)
}

/// How many whole cells `value` is, at least one.
fn cells(value: f64) -> u16 {
    cell(value.floor()).unwrap_or(1).max(1)
}
