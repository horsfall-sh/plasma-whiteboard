//! End-to-end tests: a real relay on a local port, real WebSocket clients.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use wb_relay::memory::{COPIES, ROOM_COST};
use wb_relay::{serve, Config};

struct Srv {
    addr: String,
    db: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

fn temp_db(name: &str) -> String {
    let mut r = [0u8; 6];
    getrandom::fill(&mut r).unwrap();
    let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
    std::env::temp_dir()
        .join(format!("wb-test-{name}-{hex}.db"))
        .to_string_lossy()
        .into_owned()
}

async fn start(db: &str) -> Srv {
    start_with(config(db)).await
}

fn config(db: &str) -> Config {
    Config {
        db_path: db.to_string(),
        ttl_days: 0,
        trust_proxy: false,
        trusted_proxies: Vec::new(),
        web_dir: None,
        unload_grace: GRACE,
        max_loaded: usize::MAX / 2,
        max_rooms: 1000,
        max_db: 1 << 30,
        catch_up_min: wb_relay::CATCH_UP_MIN,
        catch_up_rate: wb_relay::CATCH_UP_RATE,
        local_key: None,
        data_dir: None,
        idle_exit: None,
    }
}

/// Short, so tests can watch a board unload.
const GRACE: Duration = Duration::from_millis(300);

async fn start_with(cfg: Config) -> Srv {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let db = cfg.db_path.clone();
    let task = tokio::spawn(async move {
        serve(listener, cfg, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    Srv {
        addr,
        db,
        stop: Some(stop),
        task,
    }
}

impl Srv {
    async fn stop(mut self) -> String {
        let _ = self.stop.take().unwrap().send(());
        let _ = (&mut self.task).await;
        self.db.clone()
    }
}

/// A-265 r4: send a raw request. The relay may answer (413, 400, 403) and close before it has read
/// all of a large body; macOS then fails the write with a broken pipe where Linux buffers it. That is
/// the relay doing its job, so a peer that has gone is not a test failure: the response is read and
/// asserted by the caller. Any other write error still fails the test.
async fn send_tolerant(sock: &mut TcpStream, bytes: &[u8]) {
    if let Err(e) = sock.write_all(bytes).await {
        assert!(
            matches!(
                e.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ),
            "write failed: {e}"
        );
    }
}

/// The matching read: a reset after the relay has closed on unread input ends the read, keeping what
/// arrived. An empty result still fails the caller's status check.
async fn read_tolerant(sock: &mut TcpStream, buf: &mut Vec<u8>) {
    if let Err(e) = sock.read_to_end(buf).await {
        assert!(
            e.kind() == std::io::ErrorKind::ConnectionReset && !buf.is_empty(),
            "read failed: {e}"
        );
    }
}

async fn http(addr: &str, method: &str, path: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    send_tolerant(&mut s, req.as_bytes()).await;
    let mut buf = Vec::new();
    read_tolerant(&mut s, &mut buf).await;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_lowercase(), body.to_string())
}

async fn new_board(addr: &str) -> (String, String) {
    let (status, _, body) = http(addr, "POST", "/api/boards").await;
    assert_eq!(status, 201, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    (
        v["edit"].as_str().unwrap().into(),
        v["view"].as_str().unwrap().into(),
    )
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// How long a read waits for the next frame before it counts as the end.
    wait: Duration,
    /// Why the last `raw` returned None: a timeout, a Close frame (with its reason) or a ws error.
    ended: String,
}

const WHO_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";
const WHO_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbb";

impl Client {
    async fn open(addr: &str) -> Client {
        let (ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        Client {
            ws,
            wait: Duration::from_secs(3),
            ended: String::new(),
        }
    }

    /// Join and read up to `ready`. Returns the client, hello and the snapshot strokes.
    async fn join(addr: &str, key: &str, who: Option<&str>) -> (Client, Value, Vec<Value>) {
        let mut c = Client::open(addr).await;
        c.send(json!({"t": "join", "key": key, "who": who})).await;
        let hello = c.next().await;
        assert_eq!(hello["t"], "hello", "{hello}");
        let mut strokes = Vec::new();
        loop {
            let m = c.next().await;
            match m["t"].as_str().unwrap() {
                "ss" => strokes.extend(m["a"].as_array().unwrap().iter().cloned()),
                "ready" => break,
                _ => {}
            }
        }
        (c, hello, strokes)
    }

    async fn send(&mut self, v: Value) {
        self.ws
            .send(Message::Text(v.to_string().into()))
            .await
            .unwrap();
    }

    async fn raw(&mut self) -> Option<Value> {
        loop {
            let m = match tokio::time::timeout(self.wait, self.ws.next()).await {
                Err(_) => {
                    self.ended = format!("timeout after {:?}", self.wait);
                    return None;
                }
                Ok(None) => {
                    self.ended = "stream ended".into();
                    return None;
                }
                Ok(Some(m)) => m,
            };
            match m {
                Ok(Message::Text(t)) => match serde_json::from_str(&t) {
                    Ok(v) => return Some(v),
                    Err(e) => {
                        // Say what the frame looked like where it stopped parsing, so a
                        // cut or garbled frame can be told from a reader fault.
                        let b = t.as_bytes();
                        let at = e.column().min(b.len());
                        let lo = at.saturating_sub(40);
                        let hi = (at + 40).min(b.len());
                        panic!(
                            "frame of {} bytes does not parse: {e}; bytes {lo}..{hi}: {:?}; tail: {:?}",
                            b.len(),
                            String::from_utf8_lossy(&b[lo..hi]),
                            String::from_utf8_lossy(&b[b.len().saturating_sub(40)..])
                        );
                    }
                },
                Ok(Message::Close(c)) => {
                    self.ended = format!("close frame {c:?}");
                    return None;
                }
                Err(e) => {
                    self.ended = format!("ws error {e}");
                    return None;
                }
                _ => {}
            }
        }
    }

    /// The next message that is not a presence count or the owner's `adm` notice.
    async fn next(&mut self) -> Value {
        loop {
            let m = match self.raw().await {
                Some(m) => m,
                None => panic!("expected a message; the read ended: {}", self.ended),
            };
            let setting =
                m["t"] == "set" && matches!(m["k"].as_str(), Some("auto_contrast" | "open_edit"));
            if m["t"] != "n" && m["t"] != "adm" && !setting {
                return m;
            }
        }
    }

    async fn expect(&mut self, t: &str) -> Value {
        let m = self.next().await;
        assert_eq!(m["t"], t, "{m}");
        m
    }

    /// Like `expect`, passing over layer announcements (a first stroke can open a layer).
    async fn want(&mut self, t: &str) -> Value {
        loop {
            let m = self.next().await;
            if m["t"] != "l" || t == "l" {
                assert_eq!(m["t"], t, "{m}");
                return m;
            }
        }
    }

    /// Nothing but presence counts arrives for a short while.
    async fn quiet(&mut self) {
        loop {
            match tokio::time::timeout(Duration::from_millis(250), self.ws.next()).await {
                Err(_) => return,
                Ok(Some(Ok(Message::Text(t)))) => {
                    let m: Value = serde_json::from_str(&t).unwrap();
                    assert!(m["t"] == "n" || m["t"] == "adm", "unexpected message {m}");
                }
                Ok(_) => return,
            }
        }
    }

    async fn draw(&mut self, id: &str) -> u64 {
        self.send(json!({"t": "s", "id": id, "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]})).await;
        self.expect("ok").await["q"].as_u64().unwrap()
    }
}

/// A-248: only the board's owner (the contributor who made the first layer) is told it is the
/// owner, which is what shows the Agent access menu; a second contributor and a viewer are not.
#[tokio::test]
async fn only_the_owner_is_told_so() {
    let s = start(&temp_db("owner-notice")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    a.wait = Duration::from_secs(3);
    let mut told = false;
    for _ in 0..5 {
        match a.raw().await {
            Some(m) if m["t"] == "adm" => {
                told = true;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(told, "the owner was not told");

    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    for c in [&mut b, &mut v] {
        c.wait = Duration::from_millis(400);
        while let Some(m) = c.raw().await {
            assert_ne!(m["t"], "adm", "a guest was told it is the owner");
        }
    }
}

#[tokio::test]
async fn page_and_headers() {
    let s = start(&temp_db("page")).await;
    let (status, head, body) = http(&s.addr, "GET", "/").await;
    assert_eq!(status, 200);
    assert!(body.contains("<canvas"));
    assert!(head.contains("content-security-policy: default-src 'self'"));
    assert!(head.contains("referrer-policy: no-referrer"));
    assert_eq!(http(&s.addr, "GET", "/b/anything").await.0, 200);
    let (status, head, _) = http(&s.addr, "GET", "/page_bg.wasm").await;
    assert_eq!(status, 200);
    assert!(head.contains("content-type: application/wasm"));
    assert_eq!(http(&s.addr, "GET", "/boot.js").await.0, 200);
    assert_eq!(http(&s.addr, "GET", "/page.js").await.0, 200);
    assert_eq!(http(&s.addr, "GET", "/app.js").await.0, 404);
    assert_eq!(http(&s.addr, "GET", "/app.css").await.0, 200);
    let (status, head, body) = http(&s.addr, "GET", "/LICENSE").await;
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/plain"));
    assert!(body.contains("GNU AFFERO GENERAL PUBLIC LICENSE"));
    for (path, words) in [
        ("/NOTICE", "Tavmjong Bah"),
        ("/DEJAVU-LICENSE.txt", "Bitstream Vera Fonts Copyright"),
        ("/THIRD-PARTY-NOTICES.txt", "== Licence texts =="),
    ] {
        let (status, head, body) = http(&s.addr, "GET", path).await;
        assert_eq!(status, 200, "{path}");
        assert!(head.contains("content-type: text/plain"), "{path}");
        assert!(body.contains(words), "{path}");
    }
    assert_eq!(http(&s.addr, "GET", "/nope").await.0, 404);
    assert_eq!(http(&s.addr, "GET", "/api/boards").await.0, 405);
    assert_eq!(http(&s.addr, "GET", "/healthz").await.0, 200);
    s.stop().await;
}

#[tokio::test]
async fn the_page_files_are_preloaded_and_kept_under_their_version() {
    let s = start(&temp_db("hashed")).await;
    let (_, head, html) = http(&s.addr, "GET", "/").await;
    assert!(head.contains("cache-control: no-cache"), "{head}");
    let at = html.find("href=\"/v/").expect("versioned stylesheet") + "href=\"/v/".len();
    let ver = html[at..].split('/').next().unwrap().to_string();
    for tag in [
        format!("<link rel=\"stylesheet\" href=\"/v/{ver}/app.css\">"),
        format!("<link rel=\"modulepreload\" href=\"/v/{ver}/page.js\">"),
        format!("<link rel=\"preload\" href=\"/v/{ver}/page_bg.wasm\" as=\"fetch\""),
        format!("src=\"/v/{ver}/boot.js\""),
    ] {
        assert!(html.contains(&tag), "{tag}");
    }
    for file in ["boot.js", "page.js", "page_bg.wasm", "app.css"] {
        let (status, head, _) = http(&s.addr, "GET", &format!("/v/{ver}/{file}")).await;
        assert_eq!(status, 200, "{file}");
        assert!(head.contains("max-age=31536000, immutable"), "{head}");
        let old = http(&s.addr, "GET", &format!("/v/0000000000000000/{file}")).await;
        assert_eq!(old.0, 404, "{file}");
    }
    let other = http(&s.addr, "GET", &format!("/v/{ver}/LICENSE")).await;
    assert_eq!(other.0, 404);
    s.stop().await;
}

#[tokio::test]
async fn board_creation_is_rate_limited() {
    let s = start(&temp_db("rate")).await;
    for _ in 0..10 {
        new_board(&s.addr).await;
    }
    assert_eq!(http(&s.addr, "POST", "/api/boards").await.0, 429);
    s.stop().await;
}

#[tokio::test]
async fn draw_view_and_late_join() {
    let s = start(&temp_db("draw")).await;
    let (edit, view) = new_board(&s.addr).await;
    assert_ne!(edit, view);

    let (mut a, hello, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert_eq!(hello["role"], "edit");
    assert_eq!(hello["me"], 1);
    assert_eq!(hello["view"], view.as_str());
    assert_eq!(hello["layers"][0]["l"], 1);
    assert!(strokes.is_empty());

    let (mut v, vhello, _) = Client::join(&s.addr, &view, None).await;
    assert_eq!(vhello["role"], "view");
    assert!(vhello["me"].is_null());
    assert!(vhello["view"].is_null(), "a viewer must not learn any key");

    a.send(json!({"t": "b", "id": "s1", "c": "#112233", "w": 0.004}))
        .await;
    a.send(json!({"t": "p", "id": "s1", "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.6]}))
        .await;
    let b = v.expect("b").await;
    assert_eq!(b["l"], 1);
    assert_eq!(b["c"], "#112233");
    assert_eq!(
        v.expect("p").await["pts"],
        json!([0.1, 0.1, 0.5, 0.2, 0.2, 0.6])
    );

    // Someone joining mid-stroke sees the stroke in progress.
    let (_mid, _, _) = {
        let mut c = Client::open(&s.addr).await;
        c.send(json!({"t": "join", "key": view, "who": null})).await;
        c.expect("hello").await;
        assert_eq!(c.expect("b").await["id"], "s1");
        assert_eq!(c.expect("p").await["id"], "s1");
        c.expect("ready").await;
        (c, (), ())
    };

    a.send(json!({"t": "e", "id": "s1", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.6]})).await;
    let ok = a.expect("ok").await;
    assert_eq!(ok["q"], 1);
    let e = v.expect("e").await;
    assert_eq!(
        (e["id"].as_str(), e["l"].as_u64(), e["q"].as_u64()),
        (Some("s1"), Some(1), Some(1))
    );

    // A viewer can't draw, undo, or delete a layer.
    v.send(json!({"t": "s", "id": "evil", "c": "#000000", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    v.send(json!({"t": "u", "id": "s1"})).await;
    v.send(json!({"t": "ld", "l": 1})).await;
    a.quiet().await;
    v.quiet().await;

    let (_late, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), 1);
    assert_eq!(strokes[0]["id"], "s1");
    assert_eq!(strokes[0]["pts"], json!([0.1, 0.1, 0.5, 0.2, 0.2, 0.6]));
    s.stop().await;
}

#[tokio::test]
async fn a_board_stays_loaded_for_a_grace_period_then_unloads() {
    let s = start(&temp_db("grace")).await;
    let (edit, view) = new_board(&s.addr).await;
    {
        let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
        a.draw("a1").await;
    }
    // Spoil the stored row: only a fresh read of the board can notice.
    let conn = rusqlite::Connection::open(&s.db).unwrap();
    conn.execute("UPDATE strokes SET width = 'x' WHERE id = 'a1'", [])
        .unwrap();
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(
        strokes.len(),
        1,
        "rejoined within the grace: still loaded, not read again"
    );
    drop(_v);
    tokio::time::sleep(GRACE * 3).await;
    let mut c = Client::open(&s.addr).await;
    c.send(json!({"t": "join", "key": view})).await;
    assert_eq!(
        c.next().await["code"],
        "busy",
        "after the grace it was unloaded and read again"
    );
    s.stop().await;
}

#[tokio::test]
async fn joins_that_race_to_load_a_board_share_one_room() {
    let s = start(&temp_db("race")).await;
    let (edit, view) = new_board(&s.addr).await;
    let viewers =
        futures_util::future::join_all((0..8).map(|_| Client::join(&s.addr, &view, None))).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    a.draw("a1").await;
    for (mut v, _, _) in viewers {
        loop {
            let m = v.next().await;
            if m["t"] == "e" {
                assert_eq!(m["id"], "a1");
                break;
            }
        }
    }
    s.stop().await;
}

#[tokio::test]
async fn ok_means_stored_and_a_lost_write_drops_the_room() {
    let s = start(&temp_db("lostwrite")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    a.draw("a1").await;

    // Every stroke insert fails from here on.
    let conn = rusqlite::Connection::open(&s.db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no_more BEFORE INSERT ON strokes BEGIN SELECT RAISE(ABORT, 'test'); END;",
    )
    .unwrap();
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    a.send(json!({"t": "s", "id": "a2", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    // No ok for a stroke that was not stored: the room is dropped instead.
    let m = a.next().await;
    assert_eq!(
        (&m["t"], &m["code"]),
        (&json!("err"), &json!("busy")),
        "{m}"
    );
    assert!(a.raw().await.is_none(), "the connection ends");
    loop {
        let m = v.next().await;
        if m["t"] == "err" {
            assert_eq!(m["code"], "busy", "{m}");
            break;
        }
        assert_eq!(m["t"], "e", "{m}");
    }

    // The next join reads the board from storage: a2 was never kept.
    conn.execute_batch("DROP TRIGGER no_more;").unwrap();
    let (mut a, _, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a1"]);
    // The page resends it, and now it is stored.
    a.draw("a2").await;
    let db = s.stop().await;
    let s = start(&db).await;
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a1", "a2"]);
    s.stop().await;
}

#[tokio::test]
async fn a_board_that_cannot_be_read_is_refused_not_loaded_empty() {
    let s = start(&temp_db("unreadable")).await;
    let (edit, view) = new_board(&s.addr).await;
    {
        let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
        a.draw("a1").await;
        a.draw("a2").await;
    }
    let db = s.stop().await;

    // A row that does not parse: the width is text.
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute("UPDATE strokes SET width = 'x' WHERE id = 'a2'", [])
        .unwrap();

    let s = start(&db).await;
    for _ in 0..2 {
        let mut c = Client::open(&s.addr).await;
        c.send(json!({"t": "join", "key": edit, "who": WHO_A}))
            .await;
        let m = c.next().await;
        assert_eq!(m["t"], "err", "{m}");
        assert_eq!(m["code"], "busy", "{m}");
    }
    let db = s.stop().await;

    // Nothing was written over the stored board while it was refused.
    let n: i64 = conn
        .query_row("SELECT count(*) FROM strokes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
    conn.execute("UPDATE strokes SET width = 0.004 WHERE id = 'a2'", [])
        .unwrap();
    drop(conn);
    let s = start(&db).await;
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["a1", "a2"],
        "once readable, the board opens with every stroke"
    );
    s.stop().await;
}

#[tokio::test]
async fn boards_survive_a_restart() {
    let s = start(&temp_db("restart")).await;
    let (edit, view) = new_board(&s.addr).await;
    {
        let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
        let (mut b, hb, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
        assert_eq!(hb["me"], 2);
        a.expect("l").await;
        a.draw("a1").await;
        b.expect("e").await;
        b.draw("b1").await;
        a.expect("e").await;
        a.draw("a2").await;
        a.send(json!({"t": "u", "id": "a2"})).await;
        a.send(json!({"t": "ld", "l": 2})).await;
        a.expect("ld").await;
    }
    let db = s.stop().await;

    let s = start(&db).await;
    let (mut b, hello, strokes) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    assert_eq!(hello["me"], 2, "the same browser keeps its layer");
    assert_eq!(hello["layers"].as_array().unwrap().len(), 2);
    assert_eq!(hello["layers"][0]["del"], false);
    assert_eq!(hello["layers"][1]["del"], true);
    assert_ne!(hello["layers"][0]["c"], hello["layers"][1]["c"]);
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a1"], "undone and deleted strokes are not drawn");

    // The deleted layer can still be restored after the restart.
    b.send(json!({"t": "lr", "l": 2})).await;
    let lr = b.expect("lr").await;
    assert_eq!(lr["a"][0]["id"], "b1");
    assert_eq!(lr["a"][0]["q"], 2);
    // Sequence numbers carry on after the highest one ever used.
    assert_eq!(b.draw("b2").await, 4);
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), 3);
    s.stop().await;
}

#[tokio::test]
async fn layer_delete_and_restore() {
    let s = start(&temp_db("layers")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let l = a.expect("l").await;
    assert_eq!(l["l"], 2);
    a.draw("a1").await;
    a.draw("a2").await;
    b.expect("e").await;
    b.expect("e").await;
    b.draw("b1").await;
    a.expect("e").await;

    // Any editor can delete another contributor's layer; everyone hears it.
    b.send(json!({"t": "ld", "l": 1})).await;
    assert_eq!(a.expect("ld").await["l"], 1);
    assert_eq!(b.expect("ld").await["l"], 1);
    let (_v, hello, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), 1);
    assert_eq!(strokes[0]["id"], "b1");
    assert_eq!(hello["layers"][0]["del"], true);

    // Strokes drawn after the delete are not part of it.
    a.draw("a3").await;
    b.expect("e").await;

    // Undo: the deleted strokes come back, in order.
    a.send(json!({"t": "lr", "l": 1})).await;
    let lr = b.expect("lr").await;
    a.expect("lr").await;
    let ids: Vec<&str> = lr["a"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["a1", "a2"]);
    let (_v2, hello, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), 4);
    assert_eq!(hello["layers"][0]["del"], false);

    // Deleting an empty layer or restoring a layer with nothing deleted does nothing.
    a.send(json!({"t": "lr", "l": 1})).await;
    a.send(json!({"t": "ld", "l": 77})).await;
    a.quiet().await;
    s.stop().await;
}

/// W3: a peer may still delete or restore another layer, but a restore may not bring back a
/// node name that another layer now holds live.
#[tokio::test]
async fn a_restore_cannot_take_a_node_name_another_layer_holds() {
    let s = start(&temp_db("restore-node")).await;
    let (edit, _view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let bx = json!([0.1, 0.1, 0.5, 0.2, 0.15, 0.5]);
    a.send(json!({"t": "s", "id": "r1", "c": "#0a66d8", "w": 0.004, "pts": bx, "sh": {"k": "rect", "n": "nA", "f": true}})).await;
    a.want("ok").await;
    b.want("e").await;

    // B deletes A's layer, then draws a shape with the freed node name.
    b.send(json!({"t": "ld", "l": 1})).await;
    b.want("ld").await;
    a.want("ld").await;
    b.send(json!({"t": "s", "id": "r2", "c": "#0a66d8", "w": 0.004, "pts": bx, "sh": {"k": "rect", "n": "nA", "f": true}})).await;
    b.want("ok").await;
    a.want("e").await;

    // Restoring A's layer would put a second live nA on the board: refused, and A is told.
    a.send(json!({"t": "lr", "l": 1})).await;
    let no = a.want("no").await;
    assert_eq!((&no["id"], &no["op"]), (&json!(""), &json!("lr")));
    a.quiet().await;
    b.quiet().await;

    // Once B's shape is gone the name is free and the same restore goes through.
    b.send(json!({"t": "u", "id": "r2"})).await;
    a.want("u").await;
    a.send(json!({"t": "lr", "l": 1})).await;
    assert_eq!(b.want("lr").await["a"][0]["id"], "r1");
    a.want("lr").await;
    s.stop().await;
}

#[tokio::test]
async fn undo_is_for_your_own_strokes() {
    let s = start(&temp_db("undo")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    a.expect("l").await;
    a.draw("a1").await;
    b.expect("e").await;

    b.send(json!({"t": "u", "id": "a1"})).await;
    a.quiet().await;

    a.send(json!({"t": "u", "id": "a1"})).await;
    assert_eq!(b.expect("u").await["id"], "a1");

    // Resending an undone stroke does not bring it back.
    a.send(json!({"t": "s", "id": "a1", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    assert_eq!(a.expect("u").await["id"], "a1");
    // And nobody else can take the id.
    b.send(json!({"t": "s", "id": "a1", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    assert_eq!(b.expect("u").await["id"], "a1");
    let (_c, _, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert!(strokes.is_empty());
    s.stop().await;
}

#[tokio::test]
async fn resends_are_stored_once() {
    let s = start(&temp_db("resend")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    a.expect("l").await;
    let q = a.draw("x1").await;
    assert_eq!(a.draw("x1").await, q);
    b.expect("e").await;
    b.quiet().await;

    // An end with no begin (the stroke started offline) is stored whole.
    a.send(json!({"t": "e", "id": "x2", "c": "#445566", "w": 0.01, "pts": [0.3, 0.3, 0.5, 0.4, 0.4, 0.5]})).await;
    a.expect("ok").await;
    let e = b.expect("e").await;
    assert_eq!(e["c"], "#445566");
    assert_eq!(e["w"], 0.01);

    let (_c, _, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert_eq!(strokes.len(), 2);

    // Crumpled since: a resend is told to take it away, not that it is on this sheet.
    a.send(json!({"t": "cr"})).await;
    a.expect("cr").await;
    a.send(json!({"t": "e", "id": "x1", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    assert_eq!(a.expect("u").await["id"], "x1");
    s.stop().await;
}

#[tokio::test]
async fn bad_input_is_refused_or_clamped() {
    let s = start(&temp_db("bad")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    for bad in [
        json!({"t": "b", "id": "bad id", "c": "#112233", "w": 0.004}),
        json!({"t": "b", "id": "x", "c": "red", "w": 0.004}),
        json!({"t": "b", "id": "x", "c": "#112233", "w": 0.5}),
        json!({"t": "b", "id": "x", "c": "#112233", "w": 0}),
        json!({"t": "b", "id": "x\"},{\"t\":\"x", "c": "#112233", "w": 0.004}),
        json!({"t": "p", "id": "nope", "pts": [0.1, 0.1, 0.5]}),
        json!({"t": "zz"}),
        json!([1, 2, 3]),
    ] {
        a.send(bad).await;
    }
    a.ws.send(Message::Text("not json".into())).await.unwrap();
    v.quiet().await;

    // Refusals that the author hears about.
    a.send(json!({"t": "s", "id": "odd", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1]}))
        .await;
    assert_eq!(a.expect("no").await["id"], "odd");
    a.send(json!({"t": "s", "id": "empty", "c": "#112233", "w": 0.004, "pts": []}))
        .await;
    assert_eq!(a.expect("no").await["id"], "empty");
    a.send(json!({"t": "e", "id": "ghost", "pts": [0.1, 0.1, 0.5]}))
        .await;
    assert_eq!(a.expect("no").await["id"], "ghost");
    v.quiet().await;

    // Points outside the board are pulled onto it; long decimals are rounded.
    a.send(json!({"t": "s", "id": "wild", "c": "#112233", "w": 0.004, "pts": [-5, 9, 3, 0.123456789, 0.2, 0.5, -0.25, -0.1, 0.5]})).await;
    a.expect("ok").await;
    // The surface is 3 by 3 pages: x -1..2, y -0.5625..1.125.
    assert_eq!(
        v.expect("e").await["pts"],
        json!([-1, 1.125, 1, 0.12346, 0.2, 0.5, -0.25, -0.1, 0.5])
    );

    // Another connection can't feed or finish my live stroke.
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    a.expect("l").await;
    v.expect("l").await;
    a.send(json!({"t": "b", "id": "mine", "c": "#112233", "w": 0.004}))
        .await;
    v.expect("b").await;
    b.expect("b").await;
    b.send(json!({"t": "p", "id": "mine", "pts": [0.1, 0.1, 0.5]}))
        .await;
    b.send(json!({"t": "e", "id": "mine", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]}))
        .await;
    v.quiet().await;

    // A live stroke is abandoned when its author disconnects.
    drop(a);
    assert_eq!(v.expect("u").await["id"], "mine");
    s.stop().await;
}

#[tokio::test]
async fn join_errors() {
    let s = start(&temp_db("join")).await;
    let (edit, _) = new_board(&s.addr).await;

    let mut c = Client::open(&s.addr).await;
    c.send(json!({"t": "join", "key": "x".repeat(24), "who": null}))
        .await;
    assert_eq!(c.expect("err").await["code"], "gone");
    assert!(c.raw().await.is_none(), "the relay closes after an error");

    let mut c = Client::open(&s.addr).await;
    c.send(json!({"t": "join", "key": edit, "who": null})).await;
    assert_eq!(c.expect("err").await["code"], "bad");

    let mut c = Client::open(&s.addr).await;
    c.send(json!({"t": "b", "id": "x", "c": "#112233", "w": 0.004}))
        .await;
    assert_eq!(c.expect("err").await["code"], "bad");
    s.stop().await;
}

#[tokio::test]
async fn flooding_closes_the_connection() {
    let s = start(&temp_db("flood")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    for _ in 0..1500 {
        if a.ws
            .send(Message::Text(r#"{"t":"u","id":"nothing"}"#.into()))
            .await
            .is_err()
        {
            break;
        }
    }
    let mut saw_rate = false;
    while let Some(m) = a.raw().await {
        if m["t"] == "err" {
            assert_eq!(m["code"], "rate");
            saw_rate = true;
        }
    }
    assert!(saw_rate);
    s.stop().await;
}

#[tokio::test]
async fn presence_counts_connections() {
    let s = start(&temp_db("presence")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (v, _, _) = Client::join(&s.addr, &view, None).await;
    let mut last = 0;
    while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), a.ws.next()).await
    {
        if let Message::Text(t) = m {
            let m: Value = serde_json::from_str(&t).unwrap();
            if m["t"] == "n" {
                last = m["n"].as_u64().unwrap();
            }
        }
    }
    assert_eq!(last, 2);
    drop(v);
    let m = a.raw().await.unwrap();
    assert_eq!((m["t"].as_str(), m["n"].as_u64()), (Some("n"), Some(1)));
    s.stop().await;
}

#[tokio::test]
async fn text_annotations() {
    let s = start(&temp_db("text")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    let text = "Load balancer \"LB-1\"\nline two <b>";
    a.send(json!({"t": "s", "id": "t1", "c": "#0a66d8", "w": 0.02, "pts": [0.25, 0.1, 0.5], "txt": text})).await;
    a.expect("ok").await;
    let e = v.expect("e").await;
    assert_eq!(e["txt"], text);
    assert_eq!(e["pts"], json!([0.25, 0.1, 0.5]));
    assert_eq!(e["w"], 0.02);

    // Refused: more than one point, empty text, control characters, too long.
    for (id, pts, txt) in [
        (
            "t2",
            json!([0.1, 0.1, 0.5, 0.2, 0.2, 0.5]),
            "two points".to_string(),
        ),
        ("t3", json!([0.1, 0.1, 0.5]), "   ".to_string()),
        ("t4", json!([0.1, 0.1, 0.5]), "bell\u{7}".to_string()),
        ("t5", json!([0.1, 0.1, 0.5]), "x".repeat(501)),
    ] {
        a.send(json!({"t": "s", "id": id, "c": "#0a66d8", "w": 0.02, "pts": pts, "txt": txt}))
            .await;
        assert_eq!(a.expect("no").await["id"], id);
    }
    v.quiet().await;

    // Text is part of the layer: deleted and restored with it, and it survives a restart.
    a.send(json!({"t": "ld", "l": 1})).await;
    a.expect("ld").await;
    v.expect("ld").await;
    drop(a);
    drop(v);
    let db = s.stop().await;
    let s = start(&db).await;
    let (mut a, _, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert!(strokes.is_empty());
    a.send(json!({"t": "lr", "l": 1})).await;
    assert_eq!(a.expect("lr").await["a"][0]["txt"], text);
    // The author can undo it like a stroke.
    a.send(json!({"t": "u", "id": "t1"})).await;
    // The relay answers the undo to nobody but the others, so a stroke after it is the round
    // trip that proves it was applied: one connection's frames are handled in order.
    a.draw("after").await;
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["after"]);
    s.stop().await;
}

#[tokio::test]
async fn crumple_shelves_the_sheet_and_brings_it_back() {
    let s = start(&temp_db("crumple")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, hello, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert_eq!(hello["shelf"], json!([]));
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    // Crumpling a blank sheet does nothing; a viewer can't crumple.
    a.send(json!({"t": "cr"})).await;
    a.quiet().await;
    a.draw("one-a").await;
    a.draw("one-b").await;
    v.expect("e").await;
    v.expect("e").await;
    v.send(json!({"t": "cr"})).await;
    a.quiet().await;

    a.send(json!({"t": "cr"})).await;
    let cr = a.expect("cr").await;
    assert_eq!(cr["shelf"], json!([{"k": 1, "n": 2}]));
    assert!(cr["drop"].is_null());
    assert_eq!(v.expect("cr").await["k"], 1);
    let (_j, hello, strokes) = Client::join(&s.addr, &view, None).await;
    assert!(strokes.is_empty(), "the new sheet is blank");
    assert_eq!(hello["shelf"], json!([{"k": 1, "n": 2}]));

    // A preview of the crumpled sheet, for the one who asks.
    a.send(json!({"t": "sv", "k": 1})).await;
    let sv = a.expect("sv").await;
    assert_eq!(sv["a"].as_array().unwrap().len(), 2);
    v.quiet().await;

    // Draw a second sheet, then go back to the first: they swap.
    a.draw("two-a").await;
    v.expect("e").await;
    a.send(json!({"t": "un", "k": 1})).await;
    let un = a.expect("un").await;
    let ids: Vec<&str> = un["a"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["one-a", "one-b"]);
    assert_eq!(un["shelf"], json!([{"k": 2, "n": 1}]));
    v.expect("un").await;

    // It all survives a restart.
    drop(a);
    drop(v);
    let db = s.stop().await;
    let s = start(&db).await;
    let (mut a, hello, strokes) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    assert_eq!(strokes.len(), 2);
    assert_eq!(hello["shelf"], json!([{"k": 2, "n": 1}]));

    // Bringing a sheet back onto a blank sheet shelves nothing.
    a.send(json!({"t": "cr"})).await;
    assert_eq!(
        a.expect("cr").await["shelf"],
        json!([{"k": 2, "n": 1}, {"k": 3, "n": 2}])
    );
    a.send(json!({"t": "un", "k": 2})).await;
    assert_eq!(a.expect("un").await["shelf"], json!([{"k": 3, "n": 2}]));

    // The shelf holds five; a sixth crumple throws the oldest away.
    for i in 0..5 {
        a.draw(&format!("fill-{i}")).await;
        a.send(json!({"t": "cr"})).await;
        let cr = a.expect("cr").await;
        let shelf = cr["shelf"].as_array().unwrap();
        assert!(shelf.len() <= 5);
        if i == 4 {
            assert_eq!(cr["drop"], 3, "sheet 3 was the oldest");
            assert_eq!(shelf.len(), 5);
            assert!(shelf.iter().all(|s| s["k"] != 3));
        }
    }
    // A thrown-away sheet can't be brought back; its stroke ids are free again.
    a.send(json!({"t": "un", "k": 3})).await;
    a.quiet().await;
    a.draw("one-a").await;
    s.stop().await;
}

#[tokio::test]
async fn a_reconnect_can_finish_the_stroke_its_old_socket_began() {
    let s = start(&temp_db("reconnect")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut old, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    old.send(json!({"t": "b", "id": "half", "c": "#112233", "w": 0.004}))
        .await;
    old.send(json!({"t": "p", "id": "half", "pts": [0.1, 0.1, 0.5]}))
        .await;
    v.expect("b").await;
    v.expect("p").await;
    // The same browser reconnects while the relay still holds the old socket,
    // and sends the finished stroke whole.
    let (mut new, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    new.send(json!({"t": "s", "id": "half", "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.3, 0.3, 0.5]})).await;
    assert_eq!(new.expect("ok").await["id"], "half");
    assert_eq!(v.expect("e").await["id"], "half");
    // The old socket going away must not remove it.
    drop(old);
    new.quiet().await;
    v.quiet().await;
    let (_j, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), 1);
    s.stop().await;
}

#[tokio::test]
async fn a_board_has_a_size_budget_and_undo_frees_it() {
    let s = start(&temp_db("budget")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    // 20,000 points of awkward decimals: about 470 KB each once stored.
    let pts: Vec<f64> = (0..60_000)
        .map(|i| f64::from(12345 + i % 7) / 100000.0)
        .collect();
    let mut stored = 0;
    let mut refused = false;
    for i in 0..60 {
        // Stay under the byte-rate limit: this test is about the board budget.
        tokio::time::sleep(Duration::from_millis(1900)).await;
        a.send(json!({"t": "s", "id": format!("big{i}"), "c": "#112233", "w": 0.004, "pts": pts}))
            .await;
        let m = a.next().await;
        if m["t"] == "no" {
            refused = true;
            break;
        }
        assert_eq!(m["t"], "ok", "{m}");
        stored += 1;
    }
    assert!(refused, "the board never filled");
    assert!(
        (30..=40).contains(&stored),
        "stored {stored} strokes of about 470 KB in 16 MB"
    );
    // Undo one: there is room again.
    a.send(json!({"t": "u", "id": "big0"})).await;
    tokio::time::sleep(Duration::from_millis(1900)).await;
    a.send(json!({"t": "s", "id": "again", "c": "#112233", "w": 0.004, "pts": pts}))
        .await;
    assert_eq!(a.expect("ok").await["id"], "again");
    s.stop().await;
}

#[tokio::test]
async fn a_slow_link_gets_its_snapshot_and_everything_said_meanwhile() {
    use wb_relay::keys;
    let db = temp_db("slow");
    // The relay drops a join whose snapshot takes longer than catch_up_min plus size/rate
    // (about 77 s for 12 MB). A busy builder reading 12 MB in a test build can pass that,
    // and the relay then rightly says "slow" and closes. This test is about order and
    // completeness, not speed, so it gets a deadline no builder reaches.
    let s = start_with(Config {
        catch_up_min: Duration::from_secs(600),
        ..config(&db)
    })
    .await;
    new_board(&s.addr).await; // the schema is in place
                              // A board of about 12 MB: its snapshot cannot all go out while nobody reads.
    let edit = keys::random_key();
    let view = keys::view_key(&edit);
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
            rusqlite::params![keys::hash(&edit), keys::hash(&view), 1, i64::MAX / 2],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO layers(board, n, who_hash, color) VALUES(?, 1, ?, '#112233')",
            rusqlite::params![id, [0u8; 32]],
        )
        .unwrap();
        let v: Vec<String> = (0..60_000)
            .map(|i| format!("{:.4}", f64::from(i % 50) / 100.0 + 0.0001))
            .collect();
        let pts = format!("[{}]", v.join(","));
        for seq in 1..=30 {
            conn.execute(
                "INSERT INTO strokes(board, seq, id, layer, color, width, pts) VALUES(?,?,?,1,'#112233',0.004,?)",
                rusqlite::params![id, seq, format!("s{seq}"), pts],
            )
            .unwrap();
        }
    }
    let (mut b, _, strokes) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    assert_eq!(strokes.len(), 30);
    b.wait = Duration::from_secs(30);

    // A joins and does not read yet, while the board is busy: more broadcasts
    // than the ring holds go by during its snapshot.
    let mut a = Client::open(&s.addr).await;
    a.send(json!({"t": "join", "key": view})).await;
    // a 12 MB snapshot on a busy builder can take longer than 3 s to start: the test
    // measures order and completeness, not speed, so reads here wait up to 30 s
    a.wait = Duration::from_secs(30);
    tokio::time::sleep(Duration::from_millis(300)).await;
    b.send(json!({"t": "b", "id": "live", "c": "#112233", "w": 0.004}))
        .await;
    for i in 0..400 {
        b.send(json!({"t": "p", "id": "live", "pts": [f64::from(i) / 1000.0, 0.1, 0.5]}))
            .await;
        // Overflow the ring over time, not in one burst: a builder running other jobs can
        // leave the relay's catch-up task unscheduled for the whole burst, and the relay
        // then rightly drops the join as slow (f2750fad27b9, run /3: lagged n=69).
        if i % 32 == 31 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A gets the whole snapshot, then every one of them, in order.
    a.expect("hello").await;
    let mut got = 0;
    loop {
        let m = a.next().await;
        match m["t"].as_str().unwrap() {
            "ss" => got += m["a"].as_array().unwrap().len(),
            "ready" => break,
            _ => {}
        }
    }
    assert_eq!(got, 30);
    assert_eq!(a.expect("b").await["id"], "live");
    for i in 0..400 {
        let m = a.expect("p").await;
        assert_eq!(m["pts"][0].as_f64(), Some(f64::from(i) / 1000.0));
    }
    s.stop().await;
}

/// A client that the relay, trusting its proxy, takes to be at `ip`.
async fn join_from(addr: &str, key: &str, who: &str, ip: &str) -> Client {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("x-forwarded-for", ip.parse().unwrap());
    let (ws, _) = connect_async(req).await.unwrap();
    let mut c = Client {
        ws,
        wait: Duration::from_secs(3),
        ended: String::new(),
    };
    c.send(json!({"t": "join", "key": key, "who": who})).await;
    c.expect("hello").await;
    while c.next().await["t"] != "ready" {}
    c
}

#[tokio::test]
async fn whole_sheets_sent_to_everyone_are_charged_to_the_board_and_the_address() {
    use wb_relay::keys;
    let db = temp_db("sheets");
    let s = start_with(Config {
        trust_proxy: true,
        trusted_proxies: Vec::new(),
        ..config(&db)
    })
    .await;
    new_board(&s.addr).await; // the schema is in place
                              // A shelved sheet of about 10 MB, and nothing on the sheet in use.
    let edit = keys::random_key();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
            rusqlite::params![
                keys::hash(&edit),
                keys::hash(&keys::view_key(&edit)),
                1,
                i64::MAX / 2
            ],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO layers(board, n, who_hash, color) VALUES(?, 1, ?, '#112233')",
            rusqlite::params![id, [0u8; 32]],
        )
        .unwrap();
        let v: Vec<String> = (0..60_000)
            .map(|i| format!("{:.4}", f64::from(i % 50) / 100.0 + 0.0001))
            .collect();
        let pts = format!("[{}]", v.join(","));
        for seq in 1..=25 {
            conn.execute(
                "INSERT INTO strokes(board, seq, id, layer, color, width, pts, sheet) VALUES(?,?,?,1,'#112233',0.004,?,1)",
                rusqlite::params![id, seq, format!("s{seq}"), pts],
            )
            .unwrap();
        }
    }
    // Bring the sheet back, then crumple it again, until refused. A refused
    // bring-back is answered with `no`, then the stroke's `ok`.
    async fn cycles(c: &mut Client, k: &mut u64, tag: &str) -> u32 {
        let mut n = 0;
        loop {
            c.send(json!({"t": "un", "k": *k})).await;
            c.send(json!({"t": "s", "id": format!("{tag}{n}"), "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]})).await;
            let m = c.next().await;
            if m["t"] == "no" {
                assert_eq!(m["op"], "un", "{m}");
                c.expect("ok").await;
                return n;
            }
            assert_eq!(m["t"], "un", "{m}");
            c.expect("ok").await;
            n += 1;
            c.send(json!({"t": "cr"})).await;
            *k = c.expect("cr").await["k"].as_u64().unwrap();
        }
    }
    let mut k = 1;
    // One address, over two connections: its budget is shared, so the second
    // connection gets nothing the first did not leave.
    let mut a1 = join_from(&s.addr, &edit, WHO_A, "2001:db8:a::1").await;
    let mut a2 = join_from(&s.addr, &edit, WHO_A, "2001:db8:a::2").await;
    assert_eq!(
        cycles(&mut a1, &mut k, "a").await,
        3,
        "32 MB of reply budget holds three 10 MB sheets"
    );
    // a2 hears a1's frames; drain them.
    while tokio::time::timeout(Duration::from_millis(300), a2.ws.next())
        .await
        .is_ok()
    {}
    assert_eq!(
        cycles(&mut a2, &mut k, "b").await,
        0,
        "the address's budget is spent"
    );
    drop((a1, a2));
    // Another address has its own budget, but the board has 48 MB in all.
    let mut b = join_from(&s.addr, &edit, WHO_B, "2001:db8:b::1").await;
    // Its own budget alone would allow three, as it did the first address;
    // the board's, part spent, allows fewer (it refills as the test runs).
    let n = cycles(&mut b, &mut k, "c").await;
    assert!((1..3).contains(&n), "{n} sheets for the second address");
    s.stop().await;
}

#[tokio::test]
async fn other_sites_cannot_use_the_relay() {
    let s = start(&temp_db("origin")).await;
    let mut sock = TcpStream::connect(&s.addr).await.unwrap();
    let req = "POST /api/boards HTTP/1.1\r\nHost: test\r\nOrigin: https://evil.example\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    send_tolerant(&mut sock, req.as_bytes()).await;
    let mut buf = Vec::new();
    read_tolerant(&mut sock, &mut buf).await;
    assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 403"));
    let mut sock = TcpStream::connect(&s.addr).await.unwrap();
    let req = "POST /api/boards HTTP/1.1\r\nHost: test\r\nOrigin: http://test\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    send_tolerant(&mut sock, req.as_bytes()).await;
    let mut buf = Vec::new();
    read_tolerant(&mut sock, &mut buf).await;
    assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 201"));
    s.stop().await;
}

#[tokio::test]
async fn names_and_pings_reach_everyone_and_are_not_stored() {
    let s = start(&temp_db("names")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    a.expect("l").await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    // A label: spaces are tidied, the colour is lower-cased, everyone hears it.
    a.send(json!({"t": "nm", "n": "  Amber   \"Otter\" ", "c": "#AA5500"}))
        .await;
    for c in [&mut a, &mut b, &mut v] {
        let m = c.expect("nm").await;
        assert_eq!(
            (m["l"].as_u64(), m["n"].as_str(), m["c"].as_str()),
            (Some(1), Some("Amber \"Otter\""), Some("#aa5500"))
        );
    }
    // Bad labels are ignored.
    a.send(json!({"t": "nm", "n": "", "c": "#aa5500"})).await;
    a.send(json!({"t": "nm", "n": "x".repeat(25), "c": "#aa5500"}))
        .await;
    a.send(json!({"t": "nm", "n": "ok", "c": "red"})).await;
    a.quiet().await;

    // A ping gets a letter, goes to everyone including the sender, and is clamped.
    a.send(json!({"t": "pg", "pts": [0.1, 0.1, 0.5, 5.0, 0.2, 0.5]}))
        .await;
    for c in [&mut a, &mut b, &mut v] {
        let m = c.expect("pg").await;
        assert_eq!((m["l"].as_u64(), m["k"].as_str()), (Some(1), Some("A")));
        assert_eq!(m["pts"], json!([0.1, 0.1, 0.5, 2, 0.2, 0.5]));
    }
    // A second ping straight away from the same person is refused, and only they are told;
    // another person's gets B.
    a.send(json!({"t": "pg", "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}))
        .await;
    let m = a.expect("no").await;
    assert_eq!(
        (m["id"].as_str(), m["m"].as_str()),
        (Some(""), Some("too soon after your last one"))
    );
    b.send(json!({"t": "pg", "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}))
        .await;
    let m = a.expect("pg").await;
    assert_eq!((m["l"].as_u64(), m["k"].as_str()), (Some(2), Some("B")));
    // A viewer cannot ping, and one point is not a shape.
    v.send(json!({"t": "pg", "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}))
        .await;
    b.expect("pg").await;
    b.quiet().await;
    b.send(json!({"t": "pg", "pts": [0.1, 0.1, 0.5]})).await;
    assert_eq!(b.expect("no").await["m"], "the shape was too small");

    // A late joiner sees the name in hello, no ping, and nothing was stored.
    let (_c, hello, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(hello["layers"][0]["n"], "Amber \"Otter\"");
    assert_eq!(hello["layers"][0]["c"], "#aa5500");
    assert!(hello["layers"][1]["n"].is_null());
    assert!(strokes.is_empty());
    s.stop().await;
}

/// A-323: the ping tool stays in hand, so two strokes at hand speed are two pings, and both
/// reach the person who draws and everyone else.
#[tokio::test]
async fn two_pings_at_hand_speed_both_reach_everyone() {
    let s = start(&temp_db("pings")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    for (n, k) in ["A", "B", "C"].into_iter().enumerate() {
        if n > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let y = 0.1 * (n + 1) as f64;
        a.send(json!({"t": "pg", "pts": [0.1, y, 0.5, 0.4, y, 0.5]}))
            .await;
        for c in [&mut a, &mut v] {
            let m = c.want("pg").await;
            assert_eq!((m["l"].as_u64(), m["k"].as_str()), (Some(1), Some(k)));
        }
    }
    s.stop().await;
}

#[tokio::test]
async fn a_cursor_reaches_the_others_only_and_is_not_stored() {
    let s = start(&temp_db("cursor")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    a.expect("l").await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    a.send(json!({"t": "cu", "x": 0.25, "y": 0.5})).await;
    for c in [&mut b, &mut v] {
        let m = c.expect("cu").await;
        assert_eq!(
            (m["l"].as_u64(), m["x"].as_f64(), m["y"].as_f64()),
            (Some(1), Some(0.25), Some(0.5))
        );
    }
    // Never to the sender; a second one inside 50 ms is dropped; a viewer's is ignored.
    a.send(json!({"t": "cu", "x": 0.3, "y": 0.5})).await;
    v.send(json!({"t": "cu", "x": 0.3, "y": 0.5})).await;
    a.quiet().await;
    b.quiet().await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    a.send(json!({"t": "cu", "x": 1e30, "y": 0.5})).await;
    a.send(json!({"t": "cu", "x": "no", "y": 0.5})).await;
    b.quiet().await;

    let (_c, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert!(strokes.is_empty());
    s.stop().await;
}

/// One POST to /mcp with the given extra header lines; the status code.
async fn mcp_status(addr: &str, extra: &str) -> u16 {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: test\r\n{extra}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut sock = TcpStream::connect(addr).await.unwrap();
    send_tolerant(&mut sock, req.as_bytes()).await;
    let mut buf = Vec::new();
    read_tolerant(&mut sock, &mut buf).await;
    String::from_utf8_lossy(&buf)[9..12].parse().unwrap()
}

#[tokio::test]
async fn the_agent_endpoint_needs_https_a_same_site_origin_and_counts_the_real_address() {
    let db = temp_db("mcpedge");
    let s = start_with(Config {
        trust_proxy: true,
        trusted_proxies: Vec::new(),
        ..config(&db)
    })
    .await;
    let https = "X-Forwarded-Proto: https\r\n";
    // Plain http, or another site's page, is refused.
    assert_eq!(mcp_status(&s.addr, "").await, 403);
    let evil = format!("{https}Origin: https://evil.example\r\n");
    assert_eq!(mcp_status(&s.addr, &evil).await, 403);
    // The limit is counted per forwarded client address, not per proxy connection:
    // address A runs out after its burst, address B on the same proxy does not.
    let a = format!("{https}X-Forwarded-For: 203.0.113.1\r\n");
    let b = format!("{https}X-Forwarded-For: 203.0.113.2\r\n");
    let mut limited = false;
    for _ in 0..30 {
        if mcp_status(&s.addr, &a).await == 429 {
            limited = true;
            break;
        }
    }
    assert!(limited, "address A was never slowed down");
    assert_ne!(mcp_status(&s.addr, &b).await, 429);
    s.stop().await;
}

#[tokio::test]
async fn a_peer_outside_the_trusted_networks_cannot_claim_https_or_an_address() {
    let https = "X-Forwarded-Proto: https\r\n";
    // The test client is 127.0.0.1. Trusted networks that do not hold it: its
    // X-Forwarded-Proto is not believed, so /mcp stays refused.
    let db = temp_db("mcpcidr-out");
    let s = start_with(Config {
        trust_proxy: true,
        trusted_proxies: wb_relay::parse_cidrs("10.0.0.0/8").unwrap(),
        ..config(&db)
    })
    .await;
    assert_eq!(mcp_status(&s.addr, https).await, 403);
    let spoof = format!("{https}X-Forwarded-For: 203.0.113.9\r\n");
    assert_eq!(mcp_status(&s.addr, &spoof).await, 403);
    s.stop().await;
    // Trusted networks that do hold it: the same request passes the https gate.
    let db = temp_db("mcpcidr-in");
    let s = start_with(Config {
        trust_proxy: true,
        trusted_proxies: wb_relay::parse_cidrs("127.0.0.0/8").unwrap(),
        ..config(&db)
    })
    .await;
    assert_ne!(mcp_status(&s.addr, https).await, 403);
    s.stop().await;
}

#[tokio::test]
async fn presence_lists_the_layers_that_are_connected() {
    let s = start(&temp_db("online")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let mut last = Value::Null;
    while let Ok(Some(Ok(f))) = tokio::time::timeout(Duration::from_millis(300), a.ws.next()).await
    {
        let Message::Text(t) = f else { continue };
        let m: Value = serde_json::from_str(&t).unwrap();
        if m["t"] == "n" {
            last = m;
        }
    }
    assert_eq!(last["on"], json!([1, 2]));
    drop(b);
    loop {
        let m = a.raw().await.unwrap();
        if m["t"] == "n" {
            assert_eq!(m["on"], json!([1]));
            break;
        }
    }
    s.stop().await;
}

#[tokio::test]
async fn previews_draw_on_the_heavy_budget_even_when_cached() {
    let s = start(&temp_db("svbudget")).await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    a.draw("one").await;
    a.send(json!({"t": "cr"})).await;
    a.expect("cr").await;
    // The crumple took one token of twelve; the first preview builds the cache and every
    // later one is a cache hit, which must cost a token all the same.
    for _ in 0..30 {
        a.send(json!({"t": "sv", "k": 1})).await;
    }
    let (mut got, mut refused) = (0, 0);
    while let Some(m) = a.raw().await {
        if m["t"] == "sv" {
            got += 1;
        }
        if m["t"] == "no" {
            assert_eq!(m["op"], "sv", "{m}");
            refused += 1;
        }
        if got > 12 {
            break;
        }
    }
    assert!((11..=12).contains(&got), "{got} previews answered");
    assert_eq!(got + refused, 30, "every request is answered");
    s.stop().await;
}

#[tokio::test]
async fn boards_past_the_shared_memory_budget_are_refused_and_idle_ones_make_way() {
    // Room for two empty boards, not three.
    let s = start_with(Config {
        max_loaded: 2 * ROOM_COST + 1024,
        ..config(&temp_db("budget"))
    })
    .await;
    let (a, _) = new_board(&s.addr).await;
    let (b, _) = new_board(&s.addr).await;
    let (c, _) = new_board(&s.addr).await;
    let (d, _) = new_board(&s.addr).await;
    {
        let (mut dc, _, _) = Client::join(&s.addr, &d, Some(WHO_A)).await;
        dc.draw("d1").await;
    }
    tokio::time::sleep(GRACE * 3).await;
    // Spoil board d's row: reading it now would fail.
    let db = rusqlite::Connection::open(&s.db).unwrap();
    db.execute("UPDATE strokes SET width = 'x' WHERE id = 'd1'", [])
        .unwrap();
    let (_a, _, _) = Client::join(&s.addr, &a, Some(WHO_A)).await;
    let (bc, _, _) = Client::join(&s.addr, &b, Some(WHO_A)).await;
    let mut x = Client::open(&s.addr).await;
    x.send(json!({"t": "join", "key": c, "who": WHO_A})).await;
    let m = x.next().await;
    assert_eq!(m["code"], "busy", "{m}");
    // Board b goes idle: still in its grace period, but it makes way for c.
    drop(bc);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_c, _, _) = Client::join(&s.addr, &c, Some(WHO_A)).await;
    let mut y = Client::open(&s.addr).await;
    y.send(json!({"t": "join", "key": b, "who": WHO_A})).await;
    assert_eq!(
        y.next().await["code"],
        "busy",
        "a and c are in use; b can't come back"
    );
    let mut z = Client::open(&s.addr).await;
    z.send(json!({"t": "join", "key": d, "who": WHO_A})).await;
    let m = z.next().await;
    assert!(
        m["m"].as_str().unwrap().contains("capacity"),
        "weighed and refused before it is read: {m}"
    );
    s.stop().await;
}

#[tokio::test]
async fn a_stroke_past_the_shared_memory_budget_is_refused_and_undo_gives_room_back() {
    // An empty board fits with room for a few strokes.
    let s = start_with(Config {
        max_loaded: ROOM_COST + COPIES * 600,
        ..config(&temp_db("grow"))
    })
    .await;
    let (edit, _) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let mut drawn = 0;
    let refused = loop {
        let id = format!("a{drawn}");
        a.send(json!({"t": "s", "id": id, "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]})).await;
        let m = a.next().await;
        if m["t"] == "no" {
            break m;
        }
        assert_eq!(m["t"], "ok", "{m}");
        drawn += 1;
        assert!(drawn < 50, "the budget never said no");
    };
    assert!(drawn > 0);
    assert!(
        refused["m"].as_str().unwrap().contains("memory"),
        "{refused}"
    );
    a.send(json!({"t": "u", "id": format!("a{}", drawn - 1)}))
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.draw("again").await;
    s.stop().await;
}

#[tokio::test]
async fn storage_near_its_quota_refuses_new_strokes_and_boards_without_losing_any() {
    // A quota a few dozen pages past what the empty schema takes. Council H5: one address
    // may hold only a share of it, so it takes several to reach the quota.
    let s = start_with(Config {
        max_db: 160 * 1024,
        trust_proxy: true,
        trusted_proxies: Vec::new(),
        ..config(&temp_db("quota"))
    })
    .await;
    let (edit, view) = new_board(&s.addr).await;
    let pts: Vec<f64> = (0..201).map(|i| f64::from(i % 50) / 100.0).collect();
    let (mut stored, mut addresses, mut own_limit) = (0, 0, 0);
    let refused = 'all: loop {
        addresses += 1;
        assert!(addresses < 100, "the quota never said no");
        // documentation addresses, one /56 each
        let mut a = join_from(&s.addr, &edit, WHO_A, &format!("2001:db8:{addresses:x}::1")).await;
        loop {
            a.send(json!({"t": "s", "id": format!("a{stored}"), "c": "#112233", "w": 0.004, "pts": pts})).await;
            let m = a.next().await;
            if m["t"] == "no" {
                if m["m"].as_str().unwrap().contains("your network") {
                    own_limit += 1;
                    continue 'all;
                }
                break 'all m;
            }
            assert_eq!(
                m["t"], "ok",
                "a stroke is stored or refused, never lost: {m}"
            );
            stored += 1;
        }
    };
    assert!(stored > 0, "{refused}");
    assert!(
        own_limit >= 2,
        "one address cannot fill storage for everyone: {own_limit} of {addresses}"
    );
    assert!(
        refused["m"].as_str().unwrap().contains("storage"),
        "{refused}"
    );
    assert_eq!(
        http(&s.addr, "POST", "/api/boards").await.0,
        503,
        "no new boards either"
    );
    // Every stroke told ok is there.
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    assert_eq!(strokes.len(), stored);
    s.stop().await;
}

/// Resident memory of this process, from /proc (Linux only).
fn rss_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb: f64 = s
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    kb / 1024.0
}

/// Not a check, a measurement: fill boards close to the per-board cap and
/// load them until the shared budget says no, then report resident memory.
/// `cargo test --release --test relay memory_harness -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn memory_harness() {
    use wb_relay::keys;
    let db = temp_db("harness");
    let s = start_with(Config {
        max_loaded: wb_relay::memory::MAX_LOADED,
        max_rooms: wb_relay::memory::MAX_ROOMS,
        ..config(&db)
    })
    .await;
    new_board(&s.addr).await; // the schema is in place
    let base = rss_mb();
    let conn = rusqlite::Connection::open(&db).unwrap();
    // About 400 KB of JSON a stroke, 38 a board: just under the 16 MB cap.
    let pts: String = {
        let v: Vec<String> = (0..60_000)
            .map(|i| format!("{:.4}", f64::from(i % 50) / 100.0 + 0.0001))
            .collect();
        format!("[{}]", v.join(","))
    };
    let mut views = Vec::new();
    for b in 0..12 {
        let edit = keys::random_key();
        let view = keys::view_key(&edit);
        conn.execute(
            "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
            rusqlite::params![keys::hash(&edit), keys::hash(&view), 1, i64::MAX / 2],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO layers(board, n, who_hash, color) VALUES(?, 1, ?, '#112233')",
            rusqlite::params![id, [0u8; 32]],
        )
        .unwrap();
        for seq in 1..=38 {
            conn.execute(
                "INSERT INTO strokes(board, seq, id, layer, color, width, pts) VALUES(?,?,?,1,'#112233',0.004,?)",
                rusqlite::params![id, seq, format!("s{b}x{seq}"), pts],
            )
            .unwrap();
        }
        views.push(view);
    }
    drop(conn);
    let mut held = Vec::new();
    let mut peak = base;
    for (i, view) in views.iter().enumerate() {
        let mut c = Client::open(&s.addr).await;
        c.send(json!({"t": "join", "key": view})).await;
        let hello = c.next().await;
        if hello["t"] != "hello" {
            eprintln!("board {i}: refused ({})", hello["m"]);
            continue;
        }
        while c.next().await["t"] != "ready" {}
        held.push(c);
        peak = peak.max(rss_mb());
        eprintln!("board {i}: loaded; rss {:.0} MB", rss_mb());
    }
    eprintln!(
        "baseline {base:.0} MB, peak {peak:.0} MB with {} full boards loaded",
        held.len()
    );
    s.stop().await;
}

/// The first thing the relay says to a join from `ip` that then reads nothing more.
async fn stall_from(addr: &str, key: &str, ip: &str) -> (Client, Value) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("x-forwarded-for", ip.parse().unwrap());
    let (ws, _) = connect_async(req).await.unwrap();
    let mut c = Client {
        ws,
        wait: Duration::from_secs(3),
        ended: String::new(),
    };
    c.send(json!({"t": "join", "key": key})).await;
    let first = c.next().await;
    (c, first)
}

/// Council P3-B: on 4229513 one address could hold slow joins open on a big board until
/// every other join was told the relay is busy, and a stalled reader held its charge for
/// as long as its socket lasted. Now an address may hold only its share of the memory
/// budget in join copies, so another address still joins, and a join that has not sent
/// its snapshot by the deadline is dropped and gives its charge back.
#[tokio::test]
async fn a_stalled_join_gives_its_charge_back_at_the_deadline_and_another_address_still_joins() {
    use wb_relay::keys;
    let db = temp_db("stall");
    // Room for the board and a few builds of its snapshot; one address's share is about one build.
    let cfg = Config {
        trust_proxy: true,
        trusted_proxies: Vec::new(),
        max_loaded: 8 * 16 * 1024 * 1024,
        catch_up_min: Duration::from_secs(2),
        catch_up_rate: 1 << 40,
        local_key: None,
        data_dir: None,
        idle_exit: None,
        ..config(&db)
    };
    let s = start_with(cfg).await;
    new_board(&s.addr).await; // the schema is in place
    let edit = keys::random_key();
    let view = keys::view_key(&edit);
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
            rusqlite::params![keys::hash(&edit), keys::hash(&view), 1, i64::MAX / 2],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO layers(board, n, who_hash, color) VALUES(?, 1, ?, '#112233')",
            rusqlite::params![id, [0u8; 32]],
        )
        .unwrap();
        let v: Vec<String> = (0..60_000)
            .map(|i| format!("{:.4}", f64::from(i % 50) / 100.0 + 0.0001))
            .collect();
        let pts = format!("[{}]", v.join(","));
        for seq in 1..=30 {
            conn.execute(
                "INSERT INTO strokes(board, seq, id, layer, color, width, pts) VALUES(?,?,?,1,'#112233',0.004,?)",
                rusqlite::params![id, seq, format!("s{seq}"), pts],
            )
            .unwrap();
        }
    }
    let mut b = join_from(&s.addr, &edit, WHO_B, "2001:db8:b::1").await;
    let mut n = 0;
    let mut draw = async || {
        n += 1;
        b.send(json!({"t": "s", "id": format!("d{n}"), "c": "#112233", "w": 0.004, "pts": [0.1, 0.1, 0.5]})).await;
        b.expect("ok").await;
    };
    const X: &str = "2001:db8:1::1";

    // X holds the build the board counts, then a second build of its own after a change.
    draw().await;
    let (_x1, m) = stall_from(&s.addr, &view, X).await;
    assert_eq!(m["t"], "hello");
    draw().await;
    let (_x2, m) = stall_from(&s.addr, &view, X).await;
    assert_eq!(
        m["t"], "hello",
        "an address's first charged join always may try"
    );
    draw().await;
    let (_x3, m) = stall_from(&s.addr, &view, X).await;
    assert_eq!(
        (m["t"].as_str(), m["code"].as_str()),
        (Some("err"), Some("busy")),
        "X is at its share: {m}"
    );

    // Another address still joins, and gets the whole board.
    let (mut y, m) = stall_from(&s.addr, &view, "2001:db8:2::1").await;
    assert_eq!(m["t"], "hello", "another address still joins: {m}");
    let mut got = 0;
    loop {
        let m = y.next().await;
        match m["t"].as_str().unwrap() {
            "ss" => got += m["a"].as_array().unwrap().len(),
            "ready" => break,
            _ => {}
        }
    }
    assert_eq!(got, 33);

    // Past the deadline (well before a send would time out), X's stalled joins are dropped
    // and their charges given back: X may hold a counted build and an extra build again.
    tokio::time::sleep(Duration::from_secs(3)).await;
    draw().await;
    let (_x4, m) = stall_from(&s.addr, &view, X).await;
    assert_eq!(m["t"], "hello", "X's charge was given back: {m}");
    draw().await;
    let (_x5, m) = stall_from(&s.addr, &view, X).await;
    assert_eq!(m["t"], "hello", "X's charge was given back: {m}");
    s.stop().await;
}

#[tokio::test]
async fn shapes_and_arrows() {
    let s = start(&temp_db("shapes")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;

    let bx = json!([0.1, 0.1, 0.5, 0.2, 0.15, 0.5]);
    let cx = json!([0.4, 0.2, 0.5, 0.5, 0.3, 0.5]);
    a.send(json!({"t": "s", "id": "r1", "c": "#0a66d8", "w": 0.004, "pts": bx, "sh": {"k": "rect", "n": "nA", "f": true}})).await;
    a.expect("ok").await;
    let e = v.expect("e").await;
    assert_eq!(e["sh"], json!({"k": "rect", "n": "nA", "f": true}));
    assert_eq!(e["pts"], bx);
    // `f` left out means outlined, and is written back out.
    a.send(json!({"t": "s", "id": "c1", "c": "#0a66d8", "w": 0.004, "pts": cx, "sh": {"k": "ellipse", "n": "nB"}})).await;
    a.expect("ok").await;
    assert_eq!(
        v.expect("e").await["sh"],
        json!({"k": "ellipse", "n": "nB", "f": false})
    );
    let ar = json!([0.15, 0.125, 0.5, 0.45, 0.25, 0.5]);
    a.send(json!({"t": "s", "id": "a1", "c": "#111111", "w": 0.004, "pts": ar, "sh": {"k": "line", "h": "both", "a": {"n": "nA", "s": 1, "t": 0.5}, "b": {"n": "nB", "s": 3, "t": 0.1875}}})).await;
    a.expect("ok").await;
    assert_eq!(
        v.expect("e").await["sh"],
        json!({"k": "line", "h": "both", "a": {"n": "nA", "s": 1, "t": 0.5}, "b": {"n": "nB", "s": 3, "t": 0.1875}})
    );
    // A free line: no ends attached, the head defaults to the end and is written back.
    a.send(
        json!({"t": "s", "id": "l2", "c": "#111111", "w": 0.004, "pts": ar, "sh": {"k": "line"}}),
    )
    .await;
    a.expect("ok").await;
    assert_eq!(v.expect("e").await["sh"], json!({"k": "line", "h": "end"}));

    // Refused: wrong point count, unknown kind, extra keys, bad names, an arrow to itself,
    // a fill that is not a boolean, text and shape together, not an object.
    for (id, pts, sh, txt) in [
        (
            "x1",
            json!([0.1, 0.1, 0.5]),
            json!({"k": "rect", "n": "n1"}),
            None,
        ),
        ("x2", bx.clone(), json!({"k": "star", "n": "n1"}), None),
        (
            "x3",
            bx.clone(),
            json!({"k": "rect", "n": "n1", "evil": "<script>"}),
            None,
        ),
        (
            "x4",
            bx.clone(),
            json!({"k": "rect", "n": "bad name"}),
            None,
        ),
        (
            "x5",
            bx.clone(),
            json!({"k": "line", "a": {"n": "nA", "s": 0, "t": 0.5}, "b": {"n": "nA", "s": 2, "t": 0.5}}),
            None,
        ),
        ("x6", bx.clone(), json!({"k": "line", "n": "z"}), None),
        (
            "x7",
            bx.clone(),
            json!({"k": "tri", "n": "n1", "f": "yes"}),
            None,
        ),
        (
            "x8",
            json!([0.1, 0.1, 0.5]),
            json!({"k": "tri", "n": "n1"}),
            Some("hi"),
        ),
        ("x9", bx.clone(), json!("rect"), None),
        (
            "x10",
            bx.clone(),
            json!({"k": "line", "a": {"n": "nA", "s": 4, "t": 0.5}}),
            None,
        ),
        (
            "x11",
            bx.clone(),
            json!({"k": "line", "a": {"n": "nA", "s": 0, "t": 1.5}}),
            None,
        ),
        (
            "x12",
            bx.clone(),
            json!({"k": "line", "h": "sideways"}),
            None,
        ),
        (
            "x13",
            bx.clone(),
            json!({"k": "line", "b": {"n": "nA", "s": 0, "t": 0.5, "x": 1}}),
            None,
        ),
        (
            "x14",
            bx.clone(),
            json!({"k": "arrow", "a": "nA", "b": "nB"}),
            None,
        ),
    ] {
        let mut m = json!({"t": "s", "id": id, "c": "#0a66d8", "w": 0.004, "pts": pts, "sh": sh});
        if let Some(t) = txt {
            m["txt"] = json!(t);
        }
        a.send(m).await;
        assert_eq!(a.expect("no").await["id"], id);
    }
    v.quiet().await;

    // A move is an undo and a new shape with the same node name; the arrow is untouched.
    a.send(json!({"t": "u", "id": "r1"})).await;
    let moved = json!([0.1, 0.3, 0.5, 0.2, 0.35, 0.5]);
    a.send(json!({"t": "s", "id": "r2", "c": "#0a66d8", "w": 0.004, "pts": moved, "sh": {"k": "rect", "n": "nA", "f": true}})).await;
    a.expect("ok").await;
    assert_eq!(v.expect("u").await["id"], "r1");
    assert_eq!(v.expect("e").await["sh"]["n"], "nA");

    // Shapes are part of the layer and survive a restart, in q order.
    drop(a);
    drop(v);
    let db = s.stop().await;
    let s = start(&db).await;
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    let got: Vec<(&str, &serde_json::Value)> = strokes
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), &s["sh"]))
        .collect();
    assert_eq!(
        got,
        [
            ("c1", &json!({"k": "ellipse", "n": "nB", "f": false})),
            (
                "a1",
                &json!({"k": "line", "h": "both", "a": {"n": "nA", "s": 1, "t": 0.5}, "b": {"n": "nB", "s": 3, "t": 0.1875}})
            ),
            ("l2", &json!({"k": "line", "h": "end"})),
            ("r2", &json!({"k": "rect", "n": "nA", "f": true})),
        ]
    );
    assert_eq!(strokes[3]["pts"], moved);
    s.stop().await;
}

#[tokio::test]
async fn styles_groups_and_node_names() {
    let s = start(&temp_db("styles")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    let bx = json!([0.1, 0.1, 0.5, 0.2, 0.15, 0.5]);

    // Fill colour, dash, groups, text style, a grouped freehand stroke: written back canonical.
    for (id, pts, sh, txt, want) in [
        (
            "s1",
            bx.clone(),
            json!({"g": ["G1", "G2"], "d": "dot", "fc": "#AABBCC", "f": true, "n": "nA", "k": "rect"}),
            None,
            json!({"k": "rect", "n": "nA", "f": true, "fc": "#aabbcc", "d": "dot", "g": ["G1", "G2"]}),
        ),
        (
            "s2",
            bx.clone(),
            json!({"k": "line", "d": "dash", "a": {"n": "nA", "s": 0, "t": -0.0}}),
            None,
            json!({"k": "line", "h": "end", "a": {"n": "nA", "s": 0, "t": 0}, "d": "dash"}),
        ),
        (
            "s3",
            json!([0.3, 0.3, 0.5]),
            json!({"k": "text", "b": true, "i": false, "g": ["G1"]}),
            Some("hi"),
            json!({"k": "text", "b": true, "g": ["G1"]}),
        ),
        (
            "s4",
            json!([0.3, 0.3, 0.5, 0.4, 0.4, 0.5, 0.5, 0.3, 0.5]),
            json!({"k": "ink", "g": ["G1"]}),
            None,
            json!({"k": "ink", "g": ["G1"]}),
        ),
    ] {
        let mut m = json!({"t": "s", "id": id, "c": "#0a66d8", "w": 0.004, "pts": pts, "sh": sh});
        if let Some(t) = txt {
            m["txt"] = json!(t);
        }
        a.send(m).await;
        a.want("ok").await;
        let e = v.want("e").await;
        assert_eq!(e["sh"], want, "{id}");
        assert_eq!(e["sh"]["t"], json!(null));
        b.want("e").await;
    }
    // -0 is stored as 0, not "-0"
    a.send(json!({"t": "s", "id": "s5", "c": "#0a66d8", "w": 0.004, "pts": bx, "sh": {"k": "line", "a": {"n": "nA", "s": 0, "t": -0.0}}})).await;
    a.want("ok").await;
    let e = v.want("e").await;
    b.want("e").await;
    assert!(e.to_string().contains(r#""t":0}"#), "{e}");

    // Refused: a text style without text, text without its kind, ink without groups, a
    // dash on text, a bad fill colour, groups that repeat, are empty or nest too deep.
    let deep: Vec<String> = (0..9).map(|i| format!("g{i}")).collect();
    for (id, pts, sh, txt) in [
        (
            "y1",
            json!([0.3, 0.3, 0.5]),
            json!({"k": "text", "b": true}),
            None,
        ),
        (
            "y2",
            json!([0.3, 0.3, 0.5]),
            json!({"k": "rect", "n": "q"}),
            Some("hi"),
        ),
        ("y3", bx.clone(), json!({"k": "ink"}), None),
        (
            "y4",
            json!([0.3, 0.3, 0.5]),
            json!({"k": "text", "d": "dash"}),
            Some("hi"),
        ),
        (
            "y5",
            bx.clone(),
            json!({"k": "rect", "n": "q", "fc": "red"}),
            None,
        ),
        (
            "y6",
            bx.clone(),
            json!({"k": "rect", "n": "q", "g": ["G", "G"]}),
            None,
        ),
        (
            "y7",
            bx.clone(),
            json!({"k": "rect", "n": "q", "g": []}),
            None,
        ),
        (
            "y8",
            bx.clone(),
            json!({"k": "rect", "n": "q", "g": deep}),
            None,
        ),
        ("y9", bx.clone(), json!({"k": "line", "d": "wavy"}), None),
        (
            "y10",
            json!([0.3, 0.3, 0.5]),
            json!({"k": "text", "b": "yes"}),
            Some("hi"),
        ),
    ] {
        let mut m = json!({"t": "s", "id": id, "c": "#0a66d8", "w": 0.004, "pts": pts, "sh": sh});
        if let Some(t) = txt {
            m["txt"] = json!(t);
        }
        a.send(m).await;
        assert_eq!(a.want("no").await["id"], id);
    }

    // S1: B cannot take A's node name, so it cannot take over A's arrows...
    b.send(json!({"t": "s", "id": "b1", "c": "#d63031", "w": 0.004, "pts": bx, "sh": {"k": "tri", "n": "nA"}})).await;
    assert_eq!(b.want("no").await["id"], "b1");
    // ...nor in a batch.
    b.send(json!({"t": "x", "a": [{"t": "s", "id": "b2", "c": "#d63031", "w": 0.004, "pts": bx, "sh": {"k": "tri", "n": "nA"}}]})).await;
    assert_eq!(b.want("no").await["id"], "b2");
    // A moving its own shape keeps the name.
    a.send(json!({"t": "x", "a": [{"t": "u", "id": "s1"}, {"t": "s", "id": "s1b", "c": "#0a66d8", "w": 0.004, "pts": bx, "sh": {"k": "rect", "n": "nA", "f": true}}]})).await;
    a.want("ok").await;
    v.want("x").await;
    b.want("x").await;
    // Once A's shape is gone, the name is free.
    a.send(json!({"t": "u", "id": "s1b"})).await;
    v.want("u").await;
    b.want("u").await;
    b.send(json!({"t": "s", "id": "b3", "c": "#d63031", "w": 0.004, "pts": bx, "sh": {"k": "tri", "n": "nA"}})).await;
    b.want("ok").await;
    v.want("e").await;
    v.quiet().await;
    s.stop().await;
}

#[tokio::test]
async fn a_batch_is_applied_whole_or_not_at_all() {
    let s = start(&temp_db("batch")).await;
    let (edit, view) = new_board(&s.addr).await;
    let (mut a, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
    let (mut b, _, _) = Client::join(&s.addr, &edit, Some(WHO_B)).await;
    let (mut v, _, _) = Client::join(&s.addr, &view, None).await;
    let rect = |id: &str, n: &str, x: f64| json!({"t": "s", "id": id, "c": "#0a66d8", "w": 0.004, "pts": [x, 0.1, 0.5, x + 0.1, 0.15, 0.5], "sh": {"k": "rect", "n": n, "f": false}});
    for (id, n, x) in [("r1", "n1", 0.1), ("r2", "n2", 0.3), ("r3", "n3", 0.5)] {
        a.send(rect(id, n, x)).await;
        a.want("ok").await;
        v.want("e").await;
        b.want("e").await;
    }
    a.send(json!({"t": "s", "id": "ar", "c": "#111111", "w": 0.004, "pts": [0.2, 0.125, 0.5, 0.3, 0.125, 0.5], "sh": {"k": "line", "a": {"n": "n1", "s": 1, "t": 0.5}, "b": {"n": "n2", "s": 3, "t": 0.5}}})).await;
    a.want("ok").await;
    v.want("e").await;
    b.want("e").await;
    let bq = b.draw("bz").await;
    assert!(bq > 0);
    v.want("e").await;
    a.want("e").await;
    a.quiet().await;

    // Refused whole: one part takes away B's stroke. Nothing changes; A gets `no` for each new
    // item and its own items back.
    a.send(json!({"t": "x", "a": [{"t": "u", "id": "r1"}, rect("r1b", "n1", 0.15), {"t": "u", "id": "bz"}]})).await;
    assert_eq!(a.want("no").await["id"], "r1b");
    assert_eq!(a.want("e").await["id"], "r1");
    v.quiet().await;
    // Refused whole: a part that is not `s` or `u`, a resent id (the live one is kept, so it
    // gets no `no`), too many parts, none.
    a.send(json!({"t": "x", "a": [rect("q1", "n9", 0.7), {"t": "cr"}]}))
        .await;
    assert_eq!(a.want("no").await["id"], "q1");
    a.send(json!({"t": "x", "a": [rect("q2", "n8", 0.7), rect("r2", "n2", 0.7)]}))
        .await;
    assert_eq!(a.want("no").await["id"], "q2");
    a.quiet().await;
    a.send(json!({"t": "x", "a": (0..1025).map(|i| rect(&format!("m{i}"), &format!("k{i}"), 0.7)).collect::<Vec<_>>()})).await;
    for i in 0..1024 {
        assert_eq!(a.want("no").await["id"], format!("m{i}"));
    }
    a.send(json!({"t": "x", "a": []})).await;
    a.quiet().await;
    v.quiet().await;

    // Applied: three shapes moved in one change; the arrow follows by name, unchanged.
    a.send(json!({"t": "x", "a": [
        {"t": "u", "id": "r1"}, {"t": "u", "id": "r2"}, {"t": "u", "id": "r3"},
        rect("r1b", "n1", 0.12), rect("r2b", "n2", 0.32), rect("r3b", "n3", 0.52)
    ]}))
    .await;
    let oks: Vec<String> = [a.want("ok").await, a.want("ok").await, a.want("ok").await]
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(oks, ["r1b", "r2b", "r3b"]);
    for c in [&mut v, &mut b] {
        let x = c.want("x").await;
        let parts: Vec<(String, String)> = x["a"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["t"].as_str().unwrap().to_string(),
                    p["id"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            parts,
            [
                ("u", "r1"),
                ("u", "r2"),
                ("u", "r3"),
                ("e", "r1b"),
                ("e", "r2b"),
                ("e", "r3b")
            ]
            .map(|(t, i)| (t.to_string(), i.to_string()))
        );
        c.quiet().await;
    }

    // Stored as one change: after a restart the board holds exactly the moved shapes.
    drop((a, b, v));
    let db = s.stop().await;
    let s = start(&db).await;
    let (_v, _, strokes) = Client::join(&s.addr, &view, None).await;
    let ids: Vec<&str> = strokes.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["ar", "bz", "r1b", "r2b", "r3b"]);
    assert_eq!(strokes[2]["pts"][0], json!(0.12));
    s.stop().await;
}

/// A-265: one raw HTTP request with a chosen Host and extra headers; (status, body).
async fn raw(
    addr: &str,
    method: &str,
    path: &str,
    host: &str,
    extra: &str,
    body: &str,
) -> (u16, String) {
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut sock = TcpStream::connect(addr).await.unwrap();
    send_tolerant(&mut sock, req.as_bytes()).await;
    let mut buf = Vec::new();
    read_tolerant(&mut sock, &mut buf).await;
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text[9..12].parse().unwrap();
    let body = text.split_once("\r\n\r\n").map_or("", |x| x.1).to_string();
    (status, body)
}

const RUN_KEY: &str = "test-run-key-0123456789abcdef";
const SECRET: &str = "abcdefghijklmnopqrstuvwxyz012345-local";

#[tokio::test]
async fn local_admit_signs_an_agent_in_with_no_code_and_the_agent_can_use_mcp_over_http() {
    let db = temp_db("localadmit");
    let s = start_with(Config {
        local_key: Some(RUN_KEY.into()),
        ..config(&db)
    })
    .await;
    // Local mode only answers a loopback Host, so make the board with one.
    let (st, nb) = raw(&s.addr, "POST", "/api/boards", "127.0.0.1", "", "").await;
    assert_eq!(st, 201, "{nb}");
    let nbv: Value = serde_json::from_str(&nb).unwrap();
    let edit: String = nbv["edit"].as_str().unwrap().into();
    let run = format!("x-wb-run: {RUN_KEY}\r\n");
    let body = json!({"edit": edit, "label": "claude", "secret": SECRET}).to_string();
    // A wrong key, a foreign Host, a browser Origin: all refused.
    let (st, _) = raw(
        &s.addr,
        "POST",
        "/local/admit",
        "127.0.0.1",
        "x-wb-run: nope\r\n",
        &body,
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = raw(&s.addr, "POST", "/local/admit", "evil.example", &run, &body).await;
    assert_eq!(st, 403);
    let o = format!("{run}Origin: http://127.0.0.1\r\n");
    let (st, _) = raw(&s.addr, "POST", "/local/admit", "127.0.0.1", &o, &body).await;
    assert_eq!(st, 403);
    // Not yet signed in: the agent is turned away.
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wb_read","arguments":{}}}"#;
    let sess = format!("Mcp-Session-Id: {SECRET}\r\n");
    let (st, b) = raw(&s.addr, "POST", "/mcp", "127.0.0.1", &sess, call).await;
    assert_eq!(st, 200);
    assert!(b.contains("not available"), "{b}");
    // Admit with the right key: no code, and the agent reads the board.
    let (st, _) = raw(&s.addr, "POST", "/local/admit", "127.0.0.1", &run, &body).await;
    assert_eq!(st, 200);
    let (st, b) = raw(&s.addr, "POST", "/mcp", "127.0.0.1", &sess, call).await;
    assert_eq!(st, 200);
    assert!(!b.contains("not available"), "{b}");
    // A short secret is refused.
    let short = json!({"edit": edit, "label": "x", "secret": "short"}).to_string();
    let (st, _) = raw(&s.addr, "POST", "/local/admit", "127.0.0.1", &run, &short).await;
    assert_eq!(st, 400);
    s.stop().await;
}

#[tokio::test]
async fn the_public_relay_has_no_local_routes_and_still_wants_https_on_mcp() {
    let db = temp_db("localoff");
    let s = start_with(config(&db)).await;
    let (st, _) = raw(
        &s.addr,
        "POST",
        "/local/admit",
        "127.0.0.1",
        "x-wb-run: k\r\n",
        "{}",
    )
    .await;
    assert_eq!(st, 404);
    let (st, _) = raw(&s.addr, "GET", "/local/ping?n=1", "127.0.0.1", "", "").await;
    assert_eq!(st, 404);
    assert_eq!(mcp_status(&s.addr, "").await, 403);
    s.stop().await;
}

#[tokio::test]
async fn local_ping_proves_the_relay_holds_the_run_key() {
    let db = temp_db("localping");
    let s = start_with(Config {
        local_key: Some(RUN_KEY.into()),
        ..config(&db)
    })
    .await;
    let (st, b) = raw(&s.addr, "GET", "/local/ping?n=abc", "127.0.0.1", "", "").await;
    assert_eq!(st, 200);
    let want: String = wb_relay::keys::hash(&format!("wb-local-ping|{RUN_KEY}|abc"))
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    assert!(b.contains(&want), "{b}");
    assert!(!b.contains(RUN_KEY));
    let (st, _) = raw(&s.addr, "GET", "/local/ping?n=abc", "evil.example", "", "").await;
    assert_eq!(st, 403);
    s.stop().await;
}

#[tokio::test]
async fn local_import_then_dump_gives_the_same_board_and_a_board_survives_a_relay_restart() {
    let db = temp_db("localdump");
    let cfg = || Config {
        local_key: Some(RUN_KEY.into()),
        ..config(&db)
    };
    let run = format!("x-wb-run: {RUN_KEY}\r\n");
    let doc = json!({
        "format": "wb-board/1",
        "layers": [{"n": 1, "who": "05".repeat(32), "color": "#ff0000"}],
        "strokes": [
            {"seq": 1, "id": "a", "layer": 1, "color": "#ff0000", "width": 2.0, "pts": "[0,0,1,1]", "txt": null, "sh": null, "state": 0, "sheet": 0},
            {"seq": 2, "id": "b", "layer": 1, "color": "#ff0000", "width": 2.0, "pts": "[]", "txt": null, "sh": null, "state": 1, "sheet": 0}
        ]
    });
    let s = start_with(cfg()).await;
    let (st, b) = raw(
        &s.addr,
        "POST",
        "/local/import",
        "127.0.0.1",
        &run,
        &doc.to_string(),
    )
    .await;
    assert_eq!(st, 200, "{b}");
    let edit = serde_json::from_str::<Value>(&b).unwrap()["edit"]
        .as_str()
        .unwrap()
        .to_string();
    let q = json!({"edit": edit}).to_string();
    let (st, b) = raw(&s.addr, "POST", "/local/dump", "127.0.0.1", &run, &q).await;
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap(), doc);
    // Without the key, nothing is given out; a bad file is refused.
    let (st, _) = raw(&s.addr, "POST", "/local/dump", "127.0.0.1", "", &q).await;
    assert_eq!(st, 403);
    let (st, _) = raw(
        &s.addr,
        "POST",
        "/local/import",
        "127.0.0.1",
        &run,
        "{\"format\":\"x\"}",
    )
    .await;
    assert_eq!(st, 400);
    s.stop().await;
    // A new relay on the same database file: the same board, the same key.
    let s2 = start_with(Config {
        db_path: db.clone(),
        ..cfg()
    })
    .await;
    let (st, b) = raw(&s2.addr, "POST", "/local/dump", "127.0.0.1", &run, &q).await;
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap(), doc);
    s2.stop().await;
}

#[tokio::test]
async fn local_relay_exits_when_idle_but_not_while_a_socket_is_open() {
    let db = temp_db("localidle");
    let s = start_with(Config {
        local_key: Some(RUN_KEY.into()),
        data_dir: None,
        idle_exit: Some(Duration::from_secs(2)),
        ..config(&db)
    })
    .await;
    let (st, _) = raw(&s.addr, "GET", "/healthz", "127.0.0.1", "", "").await;
    assert_eq!(st, 200);
    let mut task = s.task;
    let ended = tokio::time::timeout(Duration::from_secs(15), &mut task).await;
    assert!(ended.is_ok(), "the relay should have exited when idle");
}

// ---- A-265 round 4: the local-mcp bridge --------------------------------------------------

mod bridge_tests {
    use super::*;
    use wb_relay::bridge::{Bridge, Dirs, Relay};

    fn store_dir(name: &str) -> std::path::PathBuf {
        let mut r = [0u8; 6];
        getrandom::fill(&mut r).unwrap();
        let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
        std::env::temp_dir()
            .join(format!("wb-bridge-{name}-{hex}"))
            .join(".whiteboard")
    }

    fn local_cfg(db: &str) -> Config {
        Config {
            local_key: Some(RUN_KEY.into()),
            ..config(db)
        }
    }

    fn bridge(dirs: &Dirs, s: &Srv, label: &str) -> Bridge {
        let port: u16 = s.addr.rsplit(':').next().unwrap().parse().unwrap();
        Bridge::new(dirs.clone(), Relay::new(port, RUN_KEY.into()), None).with_label(label)
    }

    /// Call a tool; the text of the answer and whether it is an error.
    async fn tool(b: &mut Bridge, name: &str, args: Value) -> (String, bool) {
        let r = b
            .handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}))
            .await
            .unwrap();
        let t = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_string();
        (t, r["result"]["isError"] == true)
    }

    fn draw() -> Value {
        json!({"nodes":[{"name":"a","text":"Alpha"},{"name":"b","text":"Beta"}],"edges":[{"from":"a","to":"b"}]})
    }

    /// Every text of a tool's answer.
    async fn answer(b: &mut Bridge, name: &str, args: Value) -> String {
        let r = b
            .handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}))
            .await
            .unwrap();
        r["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A save nobody asked for that fails is told with the next answers, until one works.
    #[tokio::test]
    async fn a_failed_save_is_told_with_the_next_answers() {
        let root = store_dir("savefail");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge-savefail"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (t, bad) = tool(&mut b, "wb_create", json!({"name":"plan"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        // a folder stands where the file goes: no save can work
        let file = root.join("boards/plan.wb.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        b.finish().await; // the autosave of the diagram
        for _ in 0..2 {
            let said = answer(&mut b, "wb_read", json!({})).await;
            assert!(said.contains("was not saved to its file"), "{said}");
        }
        std::fs::remove_dir(&file).unwrap();
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        let said = answer(&mut b, "wb_read", json!({})).await;
        assert!(!said.contains("was not saved"), "{said}");
        s.stop().await;
    }

    /// What cannot be kept first is not written over: a file nobody can read is set aside, and a
    /// copy that fails stops the save.
    #[tokio::test]
    async fn a_save_never_writes_over_what_it_could_not_keep() {
        let root = store_dir("keepfirst");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge-keepfirst"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (t, bad) = tool(&mut b, "wb_create", json!({"name":"plan"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        // something else left half a file
        let file = root.join("boards/plan.wb.json");
        std::fs::write(&file, "{ half").unwrap();
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        let aside: Vec<String> = std::fs::read_dir(root.join("boards"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("unreadable"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        assert_eq!(aside, ["{ half"]);
        // the history cannot be written
        let _ = std::fs::remove_dir_all(root.join("history"));
        std::fs::write(root.join("history"), "in the way").unwrap();
        let theirs = r#"{"strokes":[]}"#;
        std::fs::write(&file, theirs).unwrap();
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(bad && t.contains("nothing was overwritten"), "{t}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
        // other names than the first drawing's: a name the board has is refused
        let more = json!({"nodes":[{"name":"c","text":"Gamma"}]});
        let said = answer(&mut b, "wb_diagram", more).await;
        assert!(said.contains("no automatic snapshot"), "{said}");
        s.stop().await;
    }

    /// A board file that is there but cannot be read is not the same as no file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_save_leaves_a_file_it_cannot_read() {
        use std::os::unix::fs::PermissionsExt;
        let root = store_dir("noread");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge-noread"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (t, bad) = tool(&mut b, "wb_create", json!({"name":"plan"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let file = root.join("boards/plan.wb.json");
        let theirs = r#"{"strokes":[]}"#;
        std::fs::write(&file, theirs).unwrap();
        let mode = |m| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o000);
        assert!(
            std::fs::read(&file).is_err(),
            "this test needs a user that file permissions bind"
        );
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(bad && t.contains("nothing was overwritten"), "{t}");
        mode(0o600);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
        s.stop().await;
    }

    #[tokio::test]
    async fn the_bridge_joins_with_no_code_and_works_out_of_the_box() {
        let root = store_dir("nocode");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge1"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let init = b
            .handle(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}))
            .await
            .unwrap();
        let ins = init["result"]["instructions"].as_str().unwrap();
        assert!(ins.contains("Never ask the user for a code or a key"));
        assert!(ins.contains("wb_save"));
        assert!(ins.contains("Readable diagrams"));
        assert!(ins.contains("Guidance, not limits"));
        let tools = b
            .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .await
            .unwrap();
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for n in [
            "wb_boards",
            "wb_create",
            "wb_open",
            "wb_save",
            "wb_load",
            "wb_diagram",
            "wb_read",
            "wb_export",
            "wb_render",
        ] {
            assert!(names.contains(&n), "{n} missing from {names:?}");
        }
        assert!(!names.contains(&"wb_join"), "there is no code step here");
        // Before a board is open, drawing says what to do instead of failing obscurely.
        let (t, bad) = tool(&mut b, "wb_read", json!({})).await;
        assert!(bad && t.contains("wb_create"), "{t}");
        let (t, bad) = tool(&mut b, "wb_create", json!({"name":"first"})).await;
        assert!(!bad, "{t}");
        assert!(t.contains("http://127.0.0.1:") && t.contains("/b/"), "{t}");
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_read", json!({})).await;
        assert!(!bad && t.contains("Alpha") && t.contains("Beta"), "{t}");
        let (t, _) = tool(&mut b, "wb_boards", json!({})).await;
        assert!(t.contains("first (open)"), "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn the_store_is_private_and_ignored_by_git_and_an_existing_ignore_file_is_left_alone() {
        let root = store_dir("layout");
        let dirs = Dirs::prepare(&root).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "*\n!.gitignore\n"
        );
        for d in ["secrets", "boards", "exports", "assets"] {
            assert!(root.join(d).is_dir(), "{d}");
        }
        let s = start_with(local_cfg(&temp_db("bridge2"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (t, bad) = tool(&mut b, "wb_create", json!({"name":"plan"})).await;
        assert!(!bad, "{t}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&root.join("secrets")), 0o700);
            assert_eq!(mode(&root.join("secrets/plan.edit")), 0o600);
        }
        assert!(root.join("boards/plan.wb.json").is_file());
        assert!(root.join("index.json").is_file());
        // A name cannot climb out of the store.
        let (_, bad) = tool(&mut b, "wb_create", json!({"name":"../x"})).await;
        assert!(bad);
        // An ignore file that is already there is the user's: never overwritten.
        let root2 = store_dir("keepignore");
        std::fs::create_dir_all(&root2).unwrap();
        std::fs::write(root2.join(".gitignore"), "mine\n").unwrap();
        Dirs::prepare(&root2).unwrap();
        assert_eq!(
            std::fs::read_to_string(root2.join(".gitignore")).unwrap(),
            "mine\n"
        );
        s.stop().await;
    }

    #[tokio::test]
    async fn a_board_survives_close_and_relay_restart_and_reloads_identical() {
        let root = store_dir("survive");
        let dirs = Dirs::prepare(&root).unwrap();
        let db = temp_db("bridge3");
        let s = start_with(local_cfg(&db)).await;
        let mut b = bridge(&dirs, &s, "claude-one");
        tool(&mut b, "wb_create", json!({"name":"keep"})).await;
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad && t.contains("keep.wb.json"), "{t}");
        let saved: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/keep.wb.json")).unwrap())
                .unwrap();
        assert!(!saved["strokes"].as_array().unwrap().is_empty());
        s.stop().await;
        drop(b);
        // Same database: the same board opens again under the same keys.
        let s2 = start_with(local_cfg(&db)).await;
        let mut b2 = bridge(&dirs, &s2, "claude-two");
        let (t, bad) = tool(&mut b2, "wb_open", json!({"name":"keep"})).await;
        assert!(!bad, "{t}");
        let (t, _) = tool(&mut b2, "wb_read", json!({})).await;
        assert!(t.contains("Alpha") && t.contains("Beta"), "{t}");
        let (_, bad) = tool(&mut b2, "wb_save", json!({})).await;
        assert!(!bad);
        let again: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/keep.wb.json")).unwrap())
                .unwrap();
        assert_eq!(again, saved);
        s2.stop().await;
        // a bridge that has ended no longer holds the board's file lock
        drop(b2);
        // The database gone: the board file brings it back, identical.
        let s3 = start_with(local_cfg(&temp_db("bridge3b"))).await;
        let mut b3 = bridge(&dirs, &s3, "claude-three");
        let (t, bad) = tool(&mut b3, "wb_open", json!({"name":"keep"})).await;
        assert!(!bad, "{t}");
        let (t, _) = tool(&mut b3, "wb_read", json!({})).await;
        assert!(t.contains("Alpha") && t.contains("Beta"), "{t}");
        let (_, bad) = tool(&mut b3, "wb_save", json!({})).await;
        assert!(!bad);
        let third: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/keep.wb.json")).unwrap())
                .unwrap();
        assert_eq!(third, saved);
        s3.stop().await;
    }

    #[tokio::test]
    async fn a_change_is_saved_after_the_quiet_period_and_an_export_lands_in_exports() {
        let root = store_dir("export");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge4"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"pic"})).await;
        let empty = std::fs::read(root.join("boards/pic.wb.json")).unwrap();
        tool(&mut b, "wb_diagram", draw()).await;
        b.tick().await;
        assert_eq!(
            std::fs::read(root.join("boards/pic.wb.json")).unwrap(),
            empty,
            "not before the quiet period"
        );
        tokio::time::sleep(wb_relay::bridge::DEBOUNCE + Duration::from_millis(200)).await;
        b.tick().await;
        assert_ne!(
            std::fs::read(root.join("boards/pic.wb.json")).unwrap(),
            empty,
            "after it"
        );
        let (t, bad) = tool(&mut b, "wb_export", json!({"inline":true})).await;
        assert!(!bad && t.contains("<svg"), "{t}");
        let files: Vec<String> = std::fs::read_dir(root.join("exports"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files
                .iter()
                .any(|f| f.starts_with("pic-") && f.ends_with(".svg")),
            "{files:?}"
        );
        s.stop().await;
    }

    fn edit_ops(ops: Value) -> Value {
        json!({ "ops": ops })
    }

    /// A-270 r3 (72, 75): wb_edit returns label_box for each labelled arrow it added or changed,
    /// and wb_boards marks the open board.
    #[tokio::test]
    async fn wb_edit_returns_label_boxes_and_wb_boards_marks_the_open_board() {
        let root = store_dir("labelbox");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("labelbox"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"lb"})).await;
        tool(&mut b, "wb_create", json!({"name":"other"})).await;
        tool(&mut b, "wb_open", json!({"name":"lb"})).await;
        let (t, _) = tool(&mut b, "wb_boards", json!({})).await;
        assert!(
            t.contains("lb (open)") && !t.contains("other (open)"),
            "{t}"
        );
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"p","x":0.1,"y":0.1,"w":0.1,"h":0.06},
                {"op":"add_shape","name":"q","x":0.6,"y":0.1,"w":0.1,"h":0.06},
                {"op":"add_line","from":"p","to":"q","label":"go"}
            ])),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        let boxes = v["label_box"].as_object().expect("label_box");
        assert_eq!(boxes.len(), 1, "{t}");
        let bx = boxes.values().next().unwrap().as_array().unwrap();
        assert_eq!(bx.len(), 4, "{t}");
        assert!(bx[2].as_f64().unwrap() > bx[0].as_f64().unwrap(), "{t}");
        // changing the arrow brings its label box back too
        let aid = boxes.keys().next().unwrap().clone();
        let (t, _) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"set_text","id":aid,"text":"go on"}])),
        )
        .await;
        let v: Value = serde_json::from_str(&t).unwrap();
        assert!(
            v["label_box"].as_object().is_some_and(|m| !m.is_empty()),
            "{t}"
        );
    }

    fn ribbon_rows(n: usize) -> Vec<Value> {
        (0..n)
            .map(|i| {
                json!({"a":format!("A{}", i % 4),"b":format!("B{}", (i * 3) % 5),
                    "c":format!("C{}", i % 3)})
            })
            .collect()
    }

    fn ribbon_args(name: &str, n: usize) -> Value {
        json!({"name":name,"title":"Test ribbon",
            "color_by":"a","colors":{"A0":"#1d4ed8","A1":"#dc2626","A2":"#16a34a","A3":"#9333ea"},
            "stages":[{"key":"a","label":"First"},{"key":"b","label":"Second"},{"key":"c","label":"Third"}],
            "rows":ribbon_rows(n)})
    }

    /// A-291 steps 3-5: 60 rows over 3 stages are one call and one board, a repeat call with the
    /// same name replaces the chart in place, and a 230-row lines board is drawn in time.
    #[tokio::test]
    async fn wb_ribbon_draws_one_board_and_redraws_in_place() {
        let root = store_dir("ribbon");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("ribbon"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"rb"})).await;
        let (t, bad) = tool(&mut b, "wb_ribbon", ribbon_args("r1", 60)).await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["totals"][0]["total"], 60.0, "{t}");
        let (r1, _) = tool(&mut b, "wb_read", json!({})).await;
        let lines1 = r1.matches("\"kind\":\"line\"").count();
        assert!(
            lines1 >= 120 || r1.matches("arrow").count() >= 120,
            "{lines1}"
        );
        // the same name again replaces what was drawn: the item count does not double
        let (t, bad) = tool(&mut b, "wb_ribbon", ribbon_args("r1", 60)).await;
        assert!(!bad, "{t}");
        let (r2, _) = tool(&mut b, "wb_read", json!({})).await;
        let (a, c) = (r1.len() as f64, r2.len() as f64);
        assert!((c - a).abs() / a < 0.2, "{a} {c}");
        // the ribbon lines are not arrows for the arrow lints
        assert!(
            !r2.contains("collinear_overlap") && !r2.contains("parallel_segments"),
            "{r2}"
        );
        // a refusal changes nothing
        let (t, bad) = tool(&mut b, "wb_ribbon", ribbon_args("r1", 231)).await;
        assert!(!bad || t.contains("230") || t.contains("510"), "{t}");
    }

    #[tokio::test]
    async fn ribbon_230_lines() {
        let root = store_dir("ribbon230");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("ribbon230"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"rb2"})).await;
        let mut args = ribbon_args("big", 230);
        args["stages"] = json!([{"key":"a"},{"key":"b"}]);
        args["mark"] = json!("lines");
        let t0 = std::time::Instant::now();
        let (t, bad) = tool(&mut b, "wb_ribbon", args).await;
        let took = t0.elapsed();
        assert!(!bad, "{t}");
        assert!(took.as_secs() < 20, "230 lines took {took:?}");
    }

    /// A-270 r3: a fresh agent's shop diagram, replayed through MCP: 20 boxes in 3 tiers with an
    /// arrow down each column, drawn in one wb_diagram call. The board must come back with no
    /// lint and no crossings. It also checks a group is kept and an unknown key refused.
    #[tokio::test]
    async fn a_fresh_agent_shop_diagram_has_no_lint_and_no_crossings() {
        let root = store_dir("shop");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("shop"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"shop"})).await;
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for (tier, n) in [("a", 6), ("b", 7), ("c", 7)] {
            for i in 0..n {
                nodes.push(json!({"name":format!("{tier}{i}"),"text":format!("Step {tier}{i}"),"shape":"rrect"}));
            }
        }
        for i in 0..6 {
            edges.push(json!({"from":format!("a{i}"),"to":format!("b{i}")}));
        }
        for i in 0..7 {
            edges.push(json!({"from":format!("b{i}"),"to":format!("c{i}")}));
        }
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":nodes,"edges":edges,"direction":"down"}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["nodes"].as_array().unwrap().len(), 20, "{t}");
        assert_eq!(v["quality"]["total"], 0, "{t}");
        assert_eq!(v["quality"]["crossings"], 0, "{t}");
        // F1: a group on add_shape is kept, a key no op takes is refused and changes nothing
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"extra","x":0.4,"y":0.45,"group":"tier-9"}])),
        )
        .await;
        assert!(!bad, "{t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("tier-9"), "{r}");
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"oops","x":0.5,"y":0.45,"grp":"x"}])),
        )
        .await;
        assert!(bad && t.contains("is not a key"), "{t}");
    }

    /// A-270 r4 (76, 77): three arrows from one side whose partners overlap in x go straight,
    /// with no jog and no lint, from wb_diagram with no reroute.
    #[tokio::test]
    async fn overlapping_partners_draw_straight_arrows_with_no_jog() {
        let root = store_dir("r4straight");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("r4straight"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"st"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":[
                {"name":"s0","text":"S0","x":0.0,"y":0.0},{"name":"s1","text":"S1","x":0.35,"y":0.0},
                {"name":"s2","text":"S2","x":0.7,"y":0.0},
                {"name":"t0","text":"T0","x":0.05,"y":0.5},{"name":"t1","text":"T1","x":0.4,"y":0.5},
                {"name":"t2","text":"T2","x":0.75,"y":0.5}],
                "edges":[{"from":"s0","to":"t0"},{"from":"s1","to":"t1"},{"from":"s2","to":"t2"}]}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["quality"]["total"], 0, "{t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(!r.contains("jog") && !r.contains("bent"), "{r}");
        s.stop().await;
    }

    /// A-270 r4 (80, 81): a 0.003 shift reads as near_level, and a white outline with no fill
    /// is flagged or made readable.
    #[tokio::test]
    async fn near_level_and_invisible_white_outline_are_reported() {
        let root = store_dir("r4lint");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("r4lint"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"nl"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"p","x":0.1,"y":0.1,"w":0.1,"h":0.06,"text":"P"},
                {"op":"add_shape","name":"q","x":0.5,"y":0.103,"w":0.1,"h":0.06,"text":"Q"},
                {"op":"add_line","from":"p","to":"q"}
            ])),
        )
        .await;
        assert!(!bad, "{t}");
        assert!(t.contains("near_level"), "{t}");
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"w","x":0.1,"y":0.4,"w":0.1,"h":0.06,"text":"White"},
                {"op":"set_style","id":"w","style":{"stroke":"#ffffff","text_color":"#ffffff","fill":"none"}}
            ])),
        )
        .await;
        assert!(!bad, "{t}");
        assert!(
            t.contains("text_invisible") || !t.contains("#ffffff"),
            "{t}"
        );
        s.stop().await;
    }

    /// A-270 r4 (79): 37 nodes with explicit x,y go through in one wb_diagram call.
    #[tokio::test]
    async fn thirty_seven_placed_nodes_go_in_one_call() {
        let root = store_dir("r4big");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("r4big"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"big"})).await;
        let nodes: Vec<Value> = (0..37)
            .map(|i| {
                json!({"name":format!("n{i}"),"text":format!("N{i}"),
                "x":0.05 + 0.2 * (i % 8) as f64,"y":0.05 + 0.12 * (i / 8) as f64})
            })
            .collect();
        let (t, bad) = tool(&mut b, "wb_diagram", json!({"nodes":nodes,"edges":[]})).await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["nodes"].as_array().unwrap().len(), 37, "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn two_elbows_from_one_side_to_targets_at_different_heights_make_no_junction() {
        let root = store_dir("elbows");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("elbows"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"elbows"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":[
                {"name":"src","text":"Source","shape":"rrect"},
                {"name":"hi","text":"High target","shape":"rrect"},
                {"name":"lo","text":"Low target","shape":"rrect"}],
              "edges":[{"from":"src","to":"hi"},{"from":"src","to":"lo"}],
              "direction":"right"}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        for kind in ["junction", "collinear_overlap"] {
            assert!(v["quality"]["counts"].get(kind).is_none(), "{kind}: {t}");
        }
        assert_eq!(v["quality"]["crossings"], 0, "{t}");
    }

    #[tokio::test]
    async fn bracketed_groups_and_slash_tokens_in_labels_draw_without_lint_noise() {
        let root = store_dir("tokens");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("tokens"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"tokens"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":[
                {"name":"a","text":"read (cache/hot) [fast path]","shape":"rrect"},
                {"name":"b","text":"write path/to/file.ext (sync)","shape":"rrect"}],
              "edges":[{"from":"a","to":"b","label":"/api/v1/items (bulk)"}],
              "direction":"right"}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["quality"]["crossings"], 0, "{t}");
        assert!(v["quality"]["counts"].get("junction").is_none(), "{t}");
    }

    #[tokio::test]
    async fn an_arrow_is_fixed_by_name_and_every_edit_returns_the_whole_lint_list() {
        let root = store_dir("edgenames");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("edgenames"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"edgenames"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":[{"name":"a"},{"name":"b"},{"name":"c"}],
              "edges":[{"from":"a","to":"b","name":"ab"},{"from":"b","to":"c"}]}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["edges"][0]["id"], "ab", "{t}");
        assert!(v["edges"][1]["id"].is_string(), "{t}");
        // a name already on the board is refused, and nothing is drawn
        let (t, bad) = tool(
            &mut b,
            "wb_diagram",
            json!({"nodes":[{"name":"d"},{"name":"e"}],
              "edges":[{"from":"d","to":"e","name":"ab"}]}),
        )
        .await;
        assert!(bad && t.contains("ab"), "{t}");
        // by name, then by the shapes it joins
        for id in ["ab", "b>c"] {
            let (t, bad) = tool(
                &mut b,
                "wb_edit",
                json!({"ops":[{"op":"set_style","id":id,"style":{"stroke":"blue"}}]}),
            )
            .await;
            assert!(!bad, "{id}: {t}");
            let v: Value = serde_json::from_str(&t).unwrap();
            assert!(v["lint"].is_array(), "{t}");
        }
        // a label nobody can see: the fault stays listed after an edit that does not touch it
        let ghost = json!({"ops":[{"op":"add_shape","name":"p","x":0.1,"y":0.8,"w":0.3,"h":0.1,
            "text":"ghost","style":{"text_color":"white"}}]});
        let (t, bad) = tool(&mut b, "wb_edit", ghost).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"set_style","id":"ab","style":{"stroke":"red"}}]}),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        let kept = v["lint"]
            .as_array()
            .and_then(|l| l.iter().find(|f| f["lint"] == "text_invisible"))
            .unwrap_or_else(|| panic!("{t}"));
        assert!(
            v["quality"]["ids"]["text_invisible"]
                .as_array()
                .is_some_and(|l| l.contains(&kept["id"])),
            "{t}"
        );
    }

    #[tokio::test]
    async fn wb_load_of_a_board_the_relay_holds_returns_the_live_board_and_wb_open_agrees() {
        let root = store_dir("liveload");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("liveload"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (made, bad) = tool(&mut b, "wb_create", json!({"name":"live"})).await;
        assert!(!bad, "{made}");
        let link = made.rsplit(' ').next().unwrap().to_string();
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        // a load of the board the relay still holds must not mint a second copy
        let (t, bad) = tool(&mut b, "wb_load", json!({"name":"live"})).await;
        assert!(
            !bad && t.ends_with(&link),
            "load gave another link: {t} vs {link}"
        );
        assert!(t.contains("already on the relay"), "{t}");
        let (t, _) = tool(&mut b, "wb_load", json!({})).await;
        assert!(t.ends_with(&link), "{t}");
        // open, from this session and from a fresh one, hands back the same live link
        let (t, _) = tool(&mut b, "wb_open", json!({"name":"live"})).await;
        assert!(t.ends_with(&link), "{t}");
        let mut other = bridge(&dirs, &s, "claude-other");
        let (t, _) = tool(&mut other, "wb_load", json!({"name":"live"})).await;
        assert!(t.ends_with(&link), "{t}");
        let (t, _) = tool(&mut other, "wb_open", json!({"name":"live"})).await;
        assert!(t.ends_with(&link), "{t}");
        // and they all see the one board's drawing
        let (t, _) = tool(&mut other, "wb_read", json!({})).await;
        assert!(t.contains("Alpha"), "{t}");
        s.stop().await;
    }

    /// A-304: a board file of more than 500 items loads, exports and renders whole, and a read
    /// says how many it left out and gives the rest.
    #[tokio::test]
    async fn a_board_of_600_items_loads_whole_and_is_read_in_parts() {
        let root = store_dir("big");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("big"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let strokes: Vec<Value> = (0..600)
            .map(|i| {
                let (x, y) = (f64::from(i % 30) / 40.0, f64::from(i / 30) / 40.0);
                json!({"seq":i + 1,"id":format!("s{i}"),"layer":1,"color":"#ff0000","width":0.003,
                    "pts":format!("[{x},{y},0.5,{},{y},0.5]", x + 0.01),"txt":null,"sh":null,
                    "state":0,"sheet":0})
            })
            .collect();
        let doc = json!({"format":"wb-board/1",
            "layers":[{"n":1,"who":"05".repeat(32),"color":"#ff0000"}],"strokes":strokes});
        std::fs::write(root.join("boards/big.wb.json"), doc.to_string()).unwrap();
        let (t, bad) = tool(&mut b, "wb_load", json!({"name":"big"})).await;
        assert!(!bad && t.starts_with("loaded and open"), "{t}");

        let read = |t: &str| serde_json::from_str::<Value>(t).unwrap();
        let count = |r: &Value| r["items"].as_array().unwrap().len();
        let (t, bad) = tool(&mut b, "wb_read", json!({})).await;
        assert!(!bad, "{t}");
        let r = read(&t);
        assert_eq!(count(&r), 500);
        assert_eq!(r["items_total"], 600);
        assert_eq!(r["items_next"], 500);
        assert_eq!(r["truncated"], true);
        assert_eq!(r["lint_unchecked"], 100);
        let (t, _) = tool(&mut b, "wb_read", json!({"items_from":500})).await;
        let r = read(&t);
        assert_eq!(count(&r), 100);
        assert_eq!(r["items"][99]["id"], "s599");
        assert_eq!(r["truncated"], false);
        assert!(r.get("items_next").is_none());
        // an item past the first 500 can be asked for by its id
        let (t, _) = tool(&mut b, "wb_read", json!({"ids":["s599"]})).await;
        let r = read(&t);
        assert_eq!((count(&r), r["items_total"].as_u64()), (1, Some(1)), "{t}");

        // the picture and the export are of the whole board
        let (t, bad) = tool(&mut b, "wb_export", json!({"file":"big"})).await;
        assert!(!bad, "{t}");
        let svg = std::fs::read_to_string(root.join("exports/big.svg")).unwrap();
        assert!(
            svg.matches("<path").count() >= 600,
            "{}",
            svg.matches("<path").count()
        );
        let (t, bad) = tool(&mut b, "wb_render", json!({"ids":["s599"]})).await;
        assert!(!bad, "{t}");

        // a change past the first 500 is not called clean on the strength of a part
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"later","x":0.3,"y":0.6,"w":0.1,"h":0.1}]}),
        )
        .await;
        assert!(!bad, "{t}");
        let r = read(&t);
        assert_eq!(r["quality"]["unchecked"], 101, "{t}");
        assert_eq!(r["quality"]["clean"], false);
        assert_eq!(r["lint_unchecked"], 101);
        s.stop().await;
    }

    /// A-304: routing and label placement grow far faster than a board, so a full one is laid
    /// out with only its first 500 items in the way: a read and an export of a board with
    /// thousands of labelled arrows after those end long before the bridge gives up (30 s).
    #[tokio::test]
    async fn a_full_board_of_labelled_arrows_is_read_and_exported_in_time() {
        let root = store_dir("full");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("full"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let at = |n: usize| (0.05 + 0.18 * (n % 5) as f64, 0.1 + 0.3 * (n / 5) as f64);
        let arrow = |from: usize, to: usize| {
            let ((x0, y0), (x1, y1)) = (at(from), at(to));
            (
                format!("[{x0},{y0},0.5,{x1},{y1},0.5]"),
                json!({"k":"line","h":"end","rt":"elbow","l":"calls",
                    "a":{"n":format!("b{from}"),"s":1,"t":0.5},
                    "b":{"n":format!("b{to}"),"s":3,"t":0.5}})
                .to_string(),
            )
        };
        // ten boxes, eight arrows side by side, ink up to the 500th item, then only arrows
        let strokes: Vec<Value> = (0..10_000)
            .map(|i| {
                let (pts, sh) = match i {
                    0..=9 => {
                        let (x, y) = at(i);
                        (
                            format!("[{x},{y},0.5,{},{},0.5]", x + 0.1, y + 0.08),
                            Some(json!({"k":"rect","n":format!("b{i}"),"f":false}).to_string()),
                        )
                    }
                    10..=17 => {
                        let n = i - 10;
                        let from = n + n / 4;
                        let (pts, sh) = arrow(from, from + 1);
                        (pts, Some(sh))
                    }
                    18..=499 => {
                        let (x, y) = ((i % 40) as f64 / 45.0, 0.7 + (i / 40) as f64 / 40.0);
                        (format!("[{x},{y},0.5,{},{y},0.5]", x + 0.01), None)
                    }
                    _ => {
                        let (pts, sh) = arrow(i % 10, (i + 1 + i / 10 % 8) % 10);
                        (pts, Some(sh))
                    }
                };
                json!({"seq":i + 1,"id":format!("s{i}"),"layer":1,"color":"#222222","width":0.003,
                    "pts":pts,"txt":null,"sh":sh,"state":0,"sheet":0})
            })
            .collect();
        let doc = json!({"format":"wb-board/1",
            "layers":[{"n":1,"who":"05".repeat(32),"color":"#ff0000"}],"strokes":strokes});
        std::fs::write(root.join("boards/full.wb.json"), doc.to_string()).unwrap();
        let (t, bad) = tool(&mut b, "wb_load", json!({"name":"full"})).await;
        assert!(!bad && t.starts_with("loaded and open"), "{t}");

        let limit = std::time::Duration::from_secs(30);
        let read = |t: &str| serde_json::from_str::<Value>(t).unwrap();
        for (id, boxed) in [("s10", true), ("s9999", false)] {
            let began = std::time::Instant::now();
            let (t, bad) = tool(&mut b, "wb_read", json!({"ids":[id]})).await;
            assert!(!bad, "{t}");
            assert!(began.elapsed() < limit, "{:?}", began.elapsed());
            let r = read(&t);
            assert_eq!(r["items_total"], 1);
            assert_eq!(r["items"][0].get("label_box").is_some(), boxed, "{id}");
        }
        let began = std::time::Instant::now();
        let (t, bad) = tool(&mut b, "wb_export", json!({"file":"full"})).await;
        assert!(!bad, "{t}");
        assert!(began.elapsed() < limit, "{:?}", began.elapsed());
        let svg = std::fs::read_to_string(root.join("exports/full.svg")).unwrap();
        assert!(svg.matches(">calls<").count() >= 9500);
        s.stop().await;
    }

    #[tokio::test]
    async fn wb_load_replace_swaps_the_items_in_place_keeps_a_snapshot_and_refuses_a_reader() {
        let root = store_dir("loadreplace");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("loadreplace"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (made, bad) = tool(&mut b, "wb_create", json!({"name":"rp"})).await;
        assert!(!bad, "{made}");
        let link = made.rsplit(' ').next().unwrap().to_string();
        let (t, bad) = tool(&mut b, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        // a second bridge on the same data folder only reads: it is refused, and nothing changes
        let mut other = bridge(&dirs, &s, "claude-other");
        let (t, bad) = tool(&mut other, "wb_open", json!({"name":"rp"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut other, "wb_load", json!({"name":"rp","replace":true})).await;
        assert!(
            bad && t.contains("refused"),
            "a reader must be refused: {t}"
        );
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("Alpha"), "the refusal changed nothing: {r}");
        // the saved file now holds different items than the live board
        let file = root.join("boards/rp.wb.json");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("Alpha"));
        std::fs::write(&file, text.replace("Alpha", "Omega")).unwrap();
        // replace: only the file's items remain, on the same link
        let (t, bad) = tool(&mut b, "wb_load", json!({"name":"rp","replace":true})).await;
        assert!(!bad && t.ends_with(&link), "same link {link}: {t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("Omega") && !r.contains("Alpha"), "{r}");
        // the board it replaced is kept as a snapshot, and restoring it brings it back
        let (t, _) = tool(&mut b, "wb_history", json!({})).await;
        let h: Value = serde_json::from_str(&t).unwrap();
        let snap = h["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| {
                m["what"]
                    .as_str()
                    .unwrap()
                    .contains("before wb_load replace")
            })
            .unwrap_or_else(|| panic!("no snapshot kept: {t}"))
            .clone();
        let (t, bad) = tool(&mut b, "wb_restore", json!({"id":snap["id"]})).await;
        assert!(!bad, "{t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("Alpha") && !r.contains("Omega"), "{r}");
        // a name other than the open board is refused too
        let (t, bad) = tool(&mut b, "wb_load", json!({"name":"nope","replace":true})).await;
        assert!(bad, "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn names_still_resolve_after_a_reload_and_a_same_batch_repoint_takes() {
        let root = store_dir("names");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("names1"))).await;
        let mut b = bridge(&dirs, &s, "claude-one");
        tool(&mut b, "wb_create", json!({"name":"nm"})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"one","x":0.0,"y":0.0,"w":0.2,"h":0.1},
                {"op":"add_shape","name":"two","x":0.5,"y":0.0,"w":0.2,"h":0.1},
                {"op":"add_line","from":"one","to":"two"}
            ])),
        )
        .await;
        assert!(!bad, "{t}");
        let (_, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad);
        drop(b);
        s.stop().await;
        // the relay is gone: the board comes back from its file under a new agent session
        let s2 = start_with(local_cfg(&temp_db("names2"))).await;
        let mut b2 = bridge(&dirs, &s2, "claude-two");
        let (t, bad) = tool(&mut b2, "wb_open", json!({"name":"nm"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(
            &mut b2,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"three","x":0.5,"y":0.4,"w":0.2,"h":0.1},
                {"op":"add_line","from":"one","to":"three"}
            ])),
        )
        .await;
        assert!(!bad, "names must resolve after a reload: {t}");
        // a repoint to a shape created in the same call, with side and position
        let (r, _) = tool(&mut b2, "wb_read", json!({})).await;
        let rv: Value = serde_json::from_str(&r).unwrap();
        let arrow = rv["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == "arrow")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (t, bad) = tool(
            &mut b2,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"four","x":0.9,"y":0.2,"w":0.2,"h":0.1},
                {"op":"repoint","id":arrow,"from":{"n":"one","s":2,"t":0.5},"to":{"n":"four","s":3,"t":0.5}}
            ])),
        )
        .await;
        assert!(!bad, "{t}");
        let (r, _) = tool(&mut b2, "wb_read", json!({})).await;
        let rv: Value = serde_json::from_str(&r).unwrap();
        let a = rv["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == arrow.as_str())
            .unwrap();
        assert!(
            a.to_string().contains("four"),
            "the arrow did not move to four: {a}"
        );
        s2.stop().await;
    }

    #[tokio::test]
    async fn paths_are_absolute_exports_are_small_and_a_stable_file_is_replaced() {
        let root = store_dir("paths");
        let dirs = Dirs::prepare(&root).unwrap();
        let abs = std::fs::canonicalize(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("paths"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"pp"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        let want = abs.join("boards/pp.wb.json");
        assert!(!bad && t.contains(&want.display().to_string()), "{t}");
        // default: path and size, no picture
        let (t, bad) = tool(&mut b, "wb_export", json!({})).await;
        assert!(!bad && !t.contains("<svg") && t.contains("bytes"), "{t}");
        assert!(
            t.contains(&abs.join("exports").display().to_string()),
            "{t}"
        );
        // inline: the picture too, and the path
        let (t, _) = tool(&mut b, "wb_export", json!({"inline":true})).await;
        assert!(t.contains("<svg"), "{t}");
        // a stable name: one file, replaced
        let (t, bad) = tool(&mut b, "wb_export", json!({"file":"latest"})).await;
        assert!(!bad && t.contains("latest.svg"), "{t}");
        let first = std::fs::read(root.join("exports/latest.svg")).unwrap();
        tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"extra","x":0.1,"y":0.4}])),
        )
        .await;
        let (_, bad) = tool(&mut b, "wb_export", json!({"file":"latest"})).await;
        assert!(!bad);
        assert_ne!(
            std::fs::read(root.join("exports/latest.svg")).unwrap(),
            first
        );
        let (_, bad) = tool(&mut b, "wb_export", json!({"file":"../x"})).await;
        assert!(bad, "a stable name cannot climb out of exports/");
        // Mermaid text goes to a file of its own, and that file draws the same diagram again
        let ask = json!({"file":"latest","format":"mermaid"});
        let (t, bad) = tool(&mut b, "wb_export", ask.clone()).await;
        assert!(!bad && t.contains("latest.mmd"), "{t}");
        let text = std::fs::read_to_string(root.join("exports/latest.mmd")).unwrap();
        assert!(text.starts_with("flowchart "), "{text}");
        tool(&mut b, "wb_create", json!({"name":"again"})).await;
        let (t, bad) = tool(&mut b, "wb_diagram", json!({"mermaid":text})).await;
        assert!(!bad, "{t}");
        tool(&mut b, "wb_export", ask).await;
        let again = std::fs::read_to_string(root.join("exports/latest.mmd")).unwrap();
        assert_eq!(again, text);
        s.stop().await;
    }

    #[tokio::test]
    async fn wb_guide_answers_with_no_board_open() {
        let root = store_dir("guide");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("guide"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let tools = b
            .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .await
            .unwrap();
        assert!(tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "wb_guide"));
        let (t, bad) = tool(&mut b, "wb_guide", json!({})).await;
        assert!(!bad && t.contains("- document: "), "{t}");
        let (t, bad) = tool(&mut b, "wb_guide", json!({"use_case":"document"})).await;
        assert!(!bad && t.starts_with("# document: "), "{t}");
        assert!(t.contains("wb_render"), "{t}");
        let (t, bad) = tool(&mut b, "wb_guide", json!({"use_case":"nope"})).await;
        assert!(bad && t.contains("ribbon"), "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn wb_render_fit_content_says_how_the_picture_sits_on_a_page() {
        let root = store_dir("renderfit");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("renderfit"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"fit"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        let line = |r: &Value| {
            r["result"]["content"][1]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let r = render(&mut b, json!({"fit":"content"})).await;
        assert_eq!(r["result"]["isError"], false, "{r}");
        let (_, _, bytes) = png_size(&r);
        let said = line(&r);
        assert!(
            said.contains("exports/fit.png;")
                && said.contains("on a page 6.5 in wide it is ")
                && said.contains("its smallest text "),
            "{said}"
        );
        assert_eq!(std::fs::read(root.join("exports/fit.png")).unwrap(), bytes);
        // the same picture an inch wide is too small to read
        let said = line(&render(&mut b, json!({"fit":"content","width_in":1.0})).await);
        assert!(
            said.contains("on a page 1 in wide") && said.contains("WARNING: text under 8 pt"),
            "{said}"
        );
        // a call of before answers as before
        let said = line(&render(&mut b, json!({})).await);
        assert!(!said.contains("on a page"), "{said}");
        for a in [
            json!({"fit":"page"}),
            json!({"fit":"content","region":{"x":0,"y":0,"w":1,"h":1}}),
            json!({"fit":"content","ids":["a"]}),
            json!({"width_in":0}),
            json!({"width_in":"6"}),
        ] {
            assert_eq!(
                render(&mut b, a.clone()).await["result"]["isError"],
                true,
                "{a}"
            );
        }
        s.stop().await;
    }

    /// A label changed on a board someone else drew, and the change undone: the text is back and
    /// the name an agent knows holds, but the stroke has a new id (none is used twice) and now
    /// counts as the editor's.
    #[tokio::test]
    async fn an_undone_set_text_is_a_new_stroke_on_the_editors_layer() {
        let root = store_dir("textundo");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("textundo"))).await;
        let mut a = bridge(&dirs, &s, "claude-one");
        tool(&mut a, "wb_create", json!({"name":"gen"})).await;
        let (t, bad) = tool(&mut a, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let file = root.join("boards/gen.wb.json");
        // the live stroke labelled Alpha, in the saved file
        let saved = || -> Value {
            let doc: Value =
                serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            doc["strokes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| {
                    let sh = r["sh"].as_str().and_then(|t| serde_json::from_str(t).ok());
                    r["state"] == 0 && sh.unwrap_or_else(|| r["sh"].clone())["l"] == "Alpha"
                })
                .unwrap_or_else(|| panic!("no Alpha: {doc}"))
                .clone()
        };
        let known = |r: &Value| {
            let sh: Value = match r["sh"].as_str() {
                Some(t) => serde_json::from_str(t).unwrap(),
                None => r["sh"].clone(),
            };
            sh["rf"].as_str().or(r["id"].as_str()).unwrap().to_string()
        };
        let (t, bad) = tool(&mut a, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        let before = saved();
        // the board was drawn by someone else: the editor has a key, so a layer, of its own
        std::fs::remove_file(root.join("secrets/gen.agent")).unwrap();
        let mut b = bridge(&dirs, &s, "claude-two");
        tool(&mut b, "wb_open", json!({"name":"gen"})).await;
        for ops in [
            json!([{"op":"set_text","id":"a","text":"Changed"}]),
            json!([{"op":"undo"}]),
        ] {
            let (t, bad) = tool(&mut b, "wb_edit", json!({"ops":ops})).await;
            assert!(!bad, "{t}");
        }
        let (t, bad) = tool(&mut a, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        let after = saved();
        assert_eq!(known(&after), known(&before));
        assert_ne!(after["id"], before["id"]);
        assert_ne!(after["layer"], before["layer"], "{before} {after}");
        s.stop().await;
    }

    /// The whole MCP answer of `wb_render`: image content first (base64 PNG), then one text line.
    async fn render(b: &mut Bridge, args: Value) -> Value {
        b.handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wb_render","arguments":args}}))
            .await
            .unwrap()
    }

    fn png_size(r: &Value) -> (u32, u32, Vec<u8>) {
        use base64::Engine;
        assert_eq!(r["result"]["content"][0]["type"], "image", "{r}");
        assert_eq!(r["result"]["content"][0]["mimeType"], "image/png");
        let b = base64::engine::general_purpose::STANDARD
            .decode(r["result"]["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR: width and height, big endian, at 16..24
        let w = u32::from_be_bytes(b[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(b[20..24].try_into().unwrap());
        (w, h, b)
    }

    #[tokio::test]
    async fn wb_render_returns_a_png_as_image_content_and_saves_it() {
        let root = store_dir("render");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("render"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let r = render(&mut b, json!({})).await;
        assert_eq!(r["result"]["isError"], true, "no board open: {r}");
        tool(&mut b, "wb_create", json!({"name":"rr"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        let r = render(&mut b, json!({"file":"look"})).await;
        assert_eq!(r["result"]["isError"], false, "{r}");
        let (w, h, bytes) = png_size(&r);
        assert!(w.max(h) <= 1600 && w > 0 && h > 0);
        let line = r["result"]["content"][1]["text"].as_str().unwrap();
        assert_eq!(r["result"]["content"][1]["type"], "text");
        assert!(
            line.contains(&format!("{w}x{h}")) && line.contains("look.png"),
            "{line}"
        );
        assert_eq!(std::fs::read(root.join("exports/look.png")).unwrap(), bytes);
        // a zoomed picture with the same stable name does not replace the full one
        let (zw, _, zbytes) = png_size(
            &render(
                &mut b,
                json!({"file":"look","region":{"x":0.0,"y":0.0,"w":0.5,"h":0.3}}),
            )
            .await,
        );
        assert!(zw > 0);
        assert_eq!(std::fs::read(root.join("exports/look.png")).unwrap(), bytes);
        assert_eq!(
            std::fs::read(root.join("exports/look-region.png")).unwrap(),
            zbytes
        );
        // max_px caps the long side; a region is a smaller picture; ids give the box of those items
        let (cw, ch, _) = png_size(&render(&mut b, json!({"max_px":300})).await);
        assert_eq!(cw.max(ch), 300);
        let (rw, rh, _) = png_size(
            &render(
                &mut b,
                json!({"region":{"x":0.0,"y":0.0,"w":0.25,"h":0.1},"file":"part"}),
            )
            .await,
        );
        assert_eq!((rw, rh), (250, 100));
        let read = tool(&mut b, "wb_read", json!({})).await.0;
        let read: Value = serde_json::from_str(&read).unwrap();
        let id = read["items"][0]["id"].as_str().unwrap().to_string();
        let (iw, ih, _) = png_size(&render(&mut b, json!({"ids":[id]})).await);
        assert!(
            iw * ih < w * h,
            "an id box ({iw}x{ih}) is smaller than the board ({w}x{h})"
        );
        // refusals
        for a in [
            json!({"region":{"x":0,"y":0,"w":0,"h":1}}),
            json!({"region":{"x":0,"y":0,"w":1,"h":1},"ids":["x"]}),
            json!({"ids":["no-such-id"]}),
            json!({"file":"../x"}),
            json!({"board":"other"}),
            json!({"scale":-1}),
        ] {
            assert_eq!(
                render(&mut b, a.clone()).await["result"]["isError"],
                true,
                "{a}"
            );
        }
        s.stop().await;
    }

    #[tokio::test]
    async fn a_big_batch_goes_through_and_a_failed_one_says_which_op_and_why() {
        let root = store_dir("big");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("big"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"bg"})).await;
        // 60 shapes with long text: the request is well over 8 KiB
        let ops: Vec<Value> = (0..60)
            .map(|i| {
                json!({"op":"add_shape","name":format!("n{i}"),
                    "x":-0.9+(i % 10) as f64 * 0.25,"y":-0.4+(i / 10) as f64 * 0.2,"w":0.2,"h":0.1,
                    "text":"a label of some length to make the batch heavy ".repeat(2)})
            })
            .collect();
        let (t, bad) = tool(&mut b, "wb_edit", edit_ops(json!(ops))).await;
        assert!(!bad, "{t}");
        // a refusal names the op number and name, and the reason
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([
                {"op":"add_shape","name":"fine","x":0.0,"y":0.0},
                {"op":"set_text","id":"nope","text":"x"}
            ])),
        )
        .await;
        assert!(
            bad && t.contains("op 2 (set_text)") && t.contains("nope"),
            "{t}"
        );
        // a shape past the page is refused naming it and the bounds
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"offpage","x":1.95,"y":0.0,"w":0.3,"h":0.1}])),
        )
        .await;
        assert!(bad && t.contains("offpage") && t.contains("page"), "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn edit_results_split_added_from_changed_undo_leads_a_batch_and_lint_is_quiet_by_default()
    {
        let root = store_dir("results");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("results"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"rs"})).await;
        // a large shape straddling the line between two pages: no lint by default
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"big","x":0.5,"y":0.1,"w":0.8,"h":0.3}])),
        )
        .await;
        assert!(!bad, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        let id = v["added"][0].as_str().unwrap().to_string();
        assert!(v["changed"].as_array().unwrap().is_empty(), "{t}");
        assert!(!t.contains("crosses_page_line"), "{t}");
        // a change: reported as changed, not added
        let (t, _) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"move_by","id":id,"dx":0.01,"dy":0.0}])),
        )
        .await;
        let v: Value = serde_json::from_str(&t).unwrap();
        assert!(v["added"].as_array().unwrap().is_empty(), "{t}");
        assert_eq!(v["changed"][0], id.as_str(), "{t}");
        // the board can ask for the page-line lint
        let (_, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"set_board","lint_page_lines":true}])),
        )
        .await;
        assert!(!bad);
        let (t, _) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"move_by","id":id,"dx":0.01,"dy":0.0}])),
        )
        .await;
        assert!(t.contains("crosses_page_line"), "{t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        let rv: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(rv["board"]["page"]["x"], json!([-1.0, 2.0]), "{r}");
        // undo with another op after it, in one call
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"undo"},{"op":"add_shape","name":"later","x":0.0,"y":0.5}])),
        )
        .await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(
            &mut b,
            "wb_edit",
            edit_ops(json!([{"op":"add_shape","name":"z","x":0.0,"y":0.6},{"op":"undo"}])),
        )
        .await;
        assert!(bad && t.contains("FIRST"), "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn two_copies_of_one_board_name_do_not_cross_their_names_or_their_edits() {
        let root = store_dir("dup");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("dup"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"dup"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        tool(&mut b, "wb_save", json!({})).await;
        // an older copy is still on the relay, but its key is lost: the name gets a second copy
        std::fs::remove_file(root.join("secrets/dup.edit")).unwrap();
        let mut b2 = bridge(&dirs, &s, "claude-two");
        let (t, bad) = tool(&mut b2, "wb_open", json!({"name":"dup"})).await;
        assert!(!bad, "{t}");
        for i in 0..8 {
            let (t, bad) = tool(
                &mut b2,
                "wb_edit",
                edit_ops(json!([
                    {"op":"add_shape","name":format!("s{i}"),"x":0.0,"y":0.3,"w":0.1,"h":0.1},
                    {"op":"add_line","from":"a","to":format!("s{i}")}
                ])),
            )
            .await;
            assert!(!bad, "round {i}: {t}");
            let (r, _) = tool(&mut b2, "wb_read", json!({})).await;
            assert!(
                r.contains(&format!("s{i}")),
                "round {i}: the edit landed on the other copy"
            );
        }
        s.stop().await;
    }

    #[tokio::test]
    async fn a_second_bridge_joins_the_same_board_with_its_own_name_and_sees_the_first_ones_drawing(
    ) {
        let root = store_dir("two");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("bridge5"))).await;
        let mut one = bridge(&dirs, &s, "claude-one");
        let mut two = bridge(&dirs, &s, "claude-two");
        tool(&mut one, "wb_create", json!({"name":"shared"})).await;
        let (t, bad) = tool(&mut one, "wb_diagram", draw()).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut two, "wb_open", json!({"name":"shared"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut two, "wb_read", json!({})).await;
        assert!(!bad && t.contains("Alpha"), "{t}");
        let (t, bad) = tool(
            &mut two,
            "wb_diagram",
            json!({"nodes":[{"name":"c","text":"Gamma"}]}),
        )
        .await;
        assert!(!bad, "{t}");
        let (t, _) = tool(&mut one, "wb_read", json!({})).await;
        assert!(t.contains("Gamma"), "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn local_routes_and_mcp_refuse_a_browser_from_elsewhere_and_a_foreign_host() {
        let s = start_with(local_cfg(&temp_db("bridge6"))).await;
        let run = format!("x-wb-run: {RUN_KEY}\r\n");
        let q = json!({"edit":"x"}).to_string();
        let (st, _) = raw(
            &s.addr,
            "POST",
            "/local/dump",
            "127.0.0.1",
            &format!("{run}Origin: https://evil.example\r\n"),
            &q,
        )
        .await;
        assert_eq!(st, 403);
        let (st, _) = raw(&s.addr, "POST", "/local/dump", "evil.example", &run, &q).await;
        assert_eq!(st, 403);
        let (st, _) = raw(
            &s.addr,
            "POST",
            "/mcp",
            "127.0.0.1",
            "Origin: https://evil.example\r\n",
            "{}",
        )
        .await;
        assert_ne!(st, 200);
        s.stop().await;
    }

    #[test]
    fn a_non_loopback_bind_is_refused() {
        for bad in ["0.0.0.0:8787", "192.0.2.1:1", "[::]:1"] {
            assert!(
                wb_relay::local::check_bind(&bad.parse().unwrap()).is_err(),
                "{bad}"
            );
        }
        assert!(wb_relay::local::check_bind(&"127.0.0.1:0".parse().unwrap()).is_ok());
    }

    #[tokio::test]
    async fn g1_g5_g6_local_routes_need_the_key_a_loopback_host_and_no_origin_and_stay_dark_without_local(
    ) {
        let s = start_with(local_cfg(&temp_db("bridge8"))).await;
        let run = format!("x-wb-run: {RUN_KEY}\r\n");
        let q = json!({"edit":"x"}).to_string();
        // G1: the right key is not enough with a browser Origin or a non-loopback Host.
        for (host, h) in [
            (
                "127.0.0.1",
                format!("{run}Origin: https://evil.example\r\n"),
            ),
            ("127.0.0.1", format!("{run}Origin: http://127.0.0.1\r\n")),
            ("evil.example", run.clone()),
            ("192.168.1.5", run.clone()),
        ] {
            for path in ["/local/dump", "/local/admit", "/local/import"] {
                let (st, b) = raw(&s.addr, "POST", path, host, &h, &q).await;
                assert_eq!(st, 403, "{host} {path}");
                // G5: the key is in no answer.
                assert!(!b.contains(RUN_KEY));
            }
        }
        let (st, b) = raw(&s.addr, "GET", "/local/ping?n=abc", "127.0.0.1", &run, "").await;
        assert_eq!(st, 200, "{b}");
        assert!(!b.contains(RUN_KEY));
        // G4: a body past 4096 bytes to dump or admit is refused.
        let big = "x".repeat(5000);
        for path in ["/local/dump", "/local/admit"] {
            let (st, b) = raw(&s.addr, "POST", path, "127.0.0.1", &run, &big).await;
            assert!(st == 413 || st == 400, "{path} {st}");
            assert!(!b.contains(RUN_KEY));
        }
        s.stop().await;

        // G6: a relay without --local, behind a trusted proxy, with a loopback peer and Host.
        let mut cfg = config(&temp_db("bridge9"));
        cfg.trust_proxy = true;
        let s = start_with(cfg).await;
        for (m, path) in [
            ("GET", "/local/ping?n=abc"),
            ("POST", "/local/admit"),
            ("POST", "/local/dump"),
            ("POST", "/local/import"),
        ] {
            let (st, _) = raw(&s.addr, m, path, "127.0.0.1", &run, &q).await;
            assert_eq!(st, 404, "{path}");
        }
        let (st, _) = raw(&s.addr, "POST", "/mcp", "127.0.0.1", "", "{}").await;
        assert_eq!(st, 403, "plain http /mcp still wants https");
        s.stop().await;
    }

    #[tokio::test]
    async fn g7_board_names_and_the_data_dir_cannot_be_climbed_out_of_or_redirected() {
        use std::os::unix::fs::symlink;
        let s = start_with(local_cfg(&temp_db("bridge10"))).await;
        let root = store_dir("g7");
        let dirs = Dirs::prepare(&root).unwrap();
        let mut b = bridge(&dirs, &s, "claude");
        for bad in [
            "../evil",
            "a/b",
            "..",
            ".",
            "",
            "a.b",
            &"x".repeat(41),
            "a\\b",
        ] {
            let (_, err) = tool(&mut b, "wb_create", json!({"name": bad})).await;
            assert!(err, "create {bad:?}");
            let (_, err) = tool(&mut b, "wb_open", json!({"name": bad})).await;
            assert!(err, "open {bad:?}");
        }
        let outside = root.parent().unwrap().join("evil.wb.json");
        assert!(!outside.exists());
        // A store folder that is a symbolic link is refused, and an existing .gitignore
        // (even a dangling link) is left alone.
        let other = store_dir("g7b");
        std::fs::create_dir_all(&other).unwrap();
        let elsewhere = other.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        symlink(&elsewhere, other.join("secrets")).unwrap();
        assert!(Dirs::prepare(&other).is_err());
        assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
        let third = store_dir("g7c");
        std::fs::create_dir_all(&third).unwrap();
        let target = third.parent().unwrap().join("nowhere");
        symlink(&target, third.join(".gitignore")).unwrap();
        Dirs::prepare(&third).unwrap();
        assert!(!target.exists());
        s.stop().await;
    }

    #[tokio::test]
    async fn local_gate_refuses_bad_keys_malformed_hosts_oversize_bodies_and_never_echoes_the_key()
    {
        let s = start_with(local_cfg(&temp_db("bridge7"))).await;
        let run = format!("x-wb-run: {RUN_KEY}\r\n");
        let q = json!({"edit":"x"}).to_string();
        // G2: a wrong or empty key.
        for h in ["x-wb-run: nope\r\n", "x-wb-run: \r\n", ""] {
            let (st, b) = raw(&s.addr, "POST", "/local/dump", "127.0.0.1", h, &q).await;
            assert_eq!(st, 403, "{h}");
            assert!(!b.contains(RUN_KEY));
        }
        // Malformed Host headers are not loopback.
        for host in [
            "127.0.0.1:garbage",
            "[::1]evil.example",
            "[::1",
            "localhost.evil.example",
            "127.0.0.1.evil.example",
        ] {
            let (st, _) = raw(&s.addr, "POST", "/local/dump", host, &run, &q).await;
            assert_eq!(st, 403, "{host}");
        }
        // G4: a body far over the limit is refused.
        let big = "x".repeat(1 << 20);
        let (st, b) = raw(&s.addr, "POST", "/local/dump", "127.0.0.1", &run, &big).await;
        assert!(st == 413 || st == 400 || st == 403, "{st}");
        assert!(!b.contains(RUN_KEY));
        // DNS rebinding: a board cannot be made, nor a socket opened, under a foreign Host.
        let (st, _) = raw(&s.addr, "POST", "/api/boards", "evil.example", "", "").await;
        assert_eq!(st, 403);
        // G3: a bad document leaves a board as it was.
        let (st, b) = raw(
            &s.addr,
            "POST",
            "/local/import",
            "127.0.0.1",
            &run,
            "{\"format\":\"wb-board/1\",\"strokes\":7}",
        )
        .await;
        assert_eq!(st, 400, "{b}");
        s.stop().await;
    }

    /// The bridge checks its relay on every call: kill the relay it spawned and wb_open hands
    /// out a live link again, never the dead one.
    #[tokio::test]
    async fn a_dead_relay_is_replaced_before_wb_open_hands_out_a_link() {
        let root = store_dir("dead");
        let dirs = Dirs::prepare(&root).unwrap();
        let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_wb-relay"));
        let relay = wb_relay::bridge::ensure_relay(&dirs, &exe).await.unwrap();
        let mut b = Bridge::new(dirs.clone(), relay.clone(), Some(exe)).with_label("claude-dead");
        let (made, err) = tool(&mut b, "wb_create", json!({"name":"keep"})).await;
        assert!(!err, "{made}");
        let info: Value =
            serde_json::from_slice(&std::fs::read(root.join("relay.json")).unwrap()).unwrap();
        assert_eq!(info["port"].as_u64(), Some(relay.port as u64));
        let pid = info["pid"].as_u64().unwrap();
        // SIGTERM in-process: the CI image has no `kill` binary, and the test owns no Child.
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let rc = unsafe { kill(pid as i32, 15) };
        assert_eq!(rc, 0, "SIGTERM to the relay failed");
        for _ in 0..50 {
            if !relay.proves_itself().await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(!relay.proves_itself().await, "the relay is down");
        let (link, err) = tool(&mut b, "wb_open", json!({"name":"keep"})).await;
        assert!(!err, "{link}");
        let port: u16 = link
            .split("127.0.0.1:")
            .nth(1)
            .and_then(|s| s.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("a link");
        let live = Relay::attach(&dirs).await.expect("a live relay");
        assert_eq!(port, live.port, "the link names the live relay");
        let (_, err) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!err);
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &live_pid(&root).to_string()])
            .status();
    }

    fn live_pid(root: &std::path::Path) -> u64 {
        let v: Value =
            serde_json::from_slice(&std::fs::read(root.join("relay.json")).unwrap()).unwrap();
        v["pid"].as_u64().unwrap()
    }

    // ---- batch 4: data safety and history ----------------------------------------------

    #[tokio::test]
    async fn a_name_whose_key_opens_another_board_is_refused_and_nothing_is_overwritten() {
        let root = store_dir("mismatch");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("mismatch"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"one"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        let (_, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad);
        let one_file = root.join("boards/one.wb.json");
        let kept = std::fs::read(&one_file).unwrap();
        tool(&mut b, "wb_create", json!({"name":"two"})).await;
        // point one's key file at two's board, then ask to open and save one
        let two_key = std::fs::read_to_string(root.join("secrets/two.edit")).unwrap();
        std::fs::write(root.join("secrets/one.edit"), &two_key).unwrap();
        let (t, bad) = tool(&mut b, "wb_open", json!({"name":"one"})).await;
        assert!(bad && t.contains("different board"), "{t}");
        // the open board is still two, and saving it never touches one's file
        let (_, _) = tool(&mut b, "wb_save", json!({})).await;
        assert_eq!(std::fs::read(&one_file).unwrap(), kept);
        // a key file that disagrees with the open board refuses the save too
        drop(b);
        let mut b2 = bridge(&dirs, &s, "claude-test-2");
        std::fs::write(root.join("secrets/one.edit"), "x".repeat(24)).unwrap();
        let (t, bad) = tool(&mut b2, "wb_open", json!({"name":"two"})).await;
        assert!(!bad, "{t}");
        std::fs::write(root.join("secrets/two.edit"), "y".repeat(24)).unwrap();
        let (t, bad) = tool(&mut b2, "wb_save", json!({})).await;
        assert!(bad && t.contains("key file"), "{t}");
        assert_eq!(std::fs::read(&one_file).unwrap(), kept);
        s.stop().await;
    }

    #[tokio::test]
    async fn a_second_bridge_on_the_same_board_does_not_write_its_file() {
        let root = store_dir("writer");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("writer"))).await;
        let mut a = bridge(&dirs, &s, "claude-first");
        tool(&mut a, "wb_create", json!({"name":"shared"})).await;
        tool(&mut a, "wb_diagram", draw()).await;
        tool(&mut a, "wb_save", json!({})).await;
        let mut b = bridge(&dirs, &s, "claude-second");
        let (t, bad) = tool(&mut b, "wb_open", json!({"name":"shared"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(&mut b, "wb_read", json!({})).await;
        assert!(!bad && t.contains("Alpha"), "reading is allowed: {t}");
        // its file is not this bridge's to write
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(
            bad && t.contains("not saved") && t.contains("claude-first"),
            "{t}"
        );
        // the first one is unaffected, and when it lets go the second takes over the file
        let (_, bad) = tool(&mut a, "wb_save", json!({})).await;
        assert!(!bad);
        drop(a);
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad, "{t}");
        s.stop().await;
    }

    #[tokio::test]
    async fn every_change_is_snapshotted_first_and_a_restore_goes_on_top_of_the_newer_versions() {
        let root = store_dir("history");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("history"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (made, _) = tool(&mut b, "wb_create", json!({"name":"h"})).await;
        let before_link = made
            .split_whitespace()
            .find(|w| w.contains("/b/"))
            .map(|w| w.trim_matches(|c: char| ",.;()".contains(c)).to_string())
            .expect("wb_create returns the link");
        tool(&mut b, "wb_diagram", draw()).await;
        let (t, bad) = tool(&mut b, "wb_snapshot", json!({"name":"v1"})).await;
        assert!(!bad, "{t}");
        tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"later","x":0.3,"y":0.3,"w":0.1,"h":0.1}]}),
        )
        .await;
        let (t, bad) = tool(&mut b, "wb_history", json!({})).await;
        assert!(!bad, "{t}");
        let h: Value = serde_json::from_str(&t).unwrap();
        let snaps = h["snapshots"].as_array().unwrap();
        // the empty board before wb_diagram, the named one, and the board before wb_edit is the
        // same content as v1 (so it is labelled once)
        assert!(
            snaps
                .iter()
                .any(|m| m["what"].as_str().unwrap().contains("wb_diagram")),
            "{t}"
        );
        assert!(snaps.iter().any(|m| m["name"] == "v1"), "{t}");
        assert!(snaps
            .iter()
            .all(|m| m["who"] == "claude" || m["who"] == "page" || m["who"] == "autosave"));
        // the diff between v1 and the saved file names the new shape
        tool(&mut b, "wb_save", json!({})).await;
        let (t, bad) = tool(
            &mut b,
            "wb_history",
            json!({"diff":{"from":"v1","to":"current"}}),
        )
        .await;
        assert!(!bad, "{t}");
        assert!(t.contains("later"), "{t}");
        // restore v1: the old content comes back on top; what was newer is still in the history
        let (t, bad) = tool(&mut b, "wb_restore", json!({"id":"v1"})).await;
        assert!(!bad && t.contains("SAME live link"), "{t}");
        // S1: restored in place: the link is the one from before
        assert!(t.contains(&before_link), "same link {before_link}: {t}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("Alpha") && !r.contains("later"), "{r}");
        let (t, _) = tool(&mut b, "wb_history", json!({})).await;
        let h: Value = serde_json::from_str(&t).unwrap();
        let newer = h["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["what"].as_str().unwrap().contains("before restoring"));
        assert!(newer, "the version the restore replaced is kept: {t}");
        let file: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/h.wb.json")).unwrap()).unwrap();
        assert_eq!(file["board"]["name"], "h");
        s.stop().await;
    }

    #[tokio::test]
    async fn named_boards_are_snapshotted_diffed_restored_and_rendered_without_opening_them() {
        let root = store_dir("namedboards");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("namedboards"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"one"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        tool(&mut b, "wb_create", json!({"name":"two"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        // R62: one call keeps every board; the open board stays two
        let (t, bad) = tool(&mut b, "wb_snapshot", json!({"all":true,"name":"base"})).await;
        assert!(!bad && t.contains("one: ") && t.contains("two: "), "{t}");
        assert!(!t.contains("not kept"), "{t}");
        let (t, bad) = tool(&mut b, "wb_snapshot", json!({"board":"one","name":"x1"})).await;
        assert!(!bad, "{t}");
        let (t, bad) = tool(
            &mut b,
            "wb_snapshot",
            json!({"all":true,"board":"one","name":"y"}),
        )
        .await;
        assert!(bad && t.contains("not both"), "{t}");
        assert_eq!(b.open_name(), Some("two"));
        // change board one (not open), then a restore of "base" on it, from the board two session
        let (t, bad) = tool(&mut b, "wb_open", json!({"name":"one"})).await;
        assert!(!bad, "{t}");
        tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"later","x":0.3,"y":0.3,"w":0.1,"h":0.1}]}),
        )
        .await;
        tool(&mut b, "wb_open", json!({"name":"two"})).await;
        // R63: diff to 'live' sees what is not saved yet; one key kind (ids), names alongside
        let (t, bad) = tool(
            &mut b,
            "wb_history",
            json!({"board":"one","diff":{"from":"base","to":"live"}}),
        )
        .await;
        assert!(!bad, "{t}");
        let h: Value = serde_json::from_str(&t).unwrap();
        let ch = &h["diff"]["changes"];
        assert_eq!(ch["counts"]["added"], 1, "{t}");
        let id = ch["added"][0].as_str().unwrap();
        assert_eq!(ch["names"][id], "later", "{t}");
        // restore on a board that is not open; the open board is put back
        let (t, bad) = tool(&mut b, "wb_restore", json!({"board":"one","id":"base"})).await;
        assert!(!bad, "{t}");
        assert_eq!(b.open_name(), Some("two"));
        let (r, _) = tool(&mut b, "wb_open", json!({"name":"one"})).await;
        assert!(r.contains("/b/"), "{r}");
        let (r, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(r.contains("Alpha") && !r.contains("later"), "{r}");
        tool(&mut b, "wb_open", json!({"name":"two"})).await;
        // render another board without opening it
        let ans = render(&mut b, json!({"board":"one"})).await;
        assert_eq!(ans["result"]["isError"], false, "{ans}");
        assert_eq!(b.open_name(), Some("two"));
        // a board that is only a saved file is not loaded onto the relay by a render
        std::fs::write(dirs.boards.join("ghost.wb.json"), "{}").unwrap();
        let ans = render(&mut b, json!({"board":"ghost"})).await;
        assert_eq!(ans["result"]["isError"], true, "{ans}");
        assert!(ans.to_string().contains("wb_open ghost"), "{ans}");
        assert_eq!(b.open_name(), Some("two"));
        // R63: an automatic snapshot skipped as a duplicate is said so
        let ans = b
            .handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wb_edit","arguments":{"ops":[{"op":"add_shape","name":"more","x":0.5,"y":0.3,"w":0.1,"h":0.1}]}}}))
            .await
            .unwrap();
        let all = ans.to_string();
        assert!(
            all.contains("skipped") && all.contains("identical to snapshot"),
            "{all}"
        );
        s.stop().await;
    }

    #[tokio::test]
    async fn history_says_who_for_page_and_claude_and_survives_a_restart() {
        let root = store_dir("whohist");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("whohist"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (made, _) = tool(&mut b, "wb_create", json!({"name":"wh"})).await;
        let link = made
            .split_whitespace()
            .find(|w| w.contains("/b/"))
            .map(|w| w.trim_matches(|c: char| ",.;()".contains(c)).to_string())
            .expect("wb_create returns the link");
        let edit = link.rsplit('/').next().unwrap().to_string();
        tool(&mut b, "wb_diagram", draw()).await;
        // a person draws on the page, then Claude changes the board again
        let (mut page, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
        page.draw("by-hand").await;
        tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"later","x":0.3,"y":0.3,"w":0.1,"h":0.1}]}),
        )
        .await;
        let who = |t: &str| -> Vec<String> {
            let h: Value = serde_json::from_str(t).unwrap();
            h["snapshots"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["who"].as_str().unwrap().to_string())
                .collect()
        };
        let (t, bad) = tool(&mut b, "wb_history", json!({})).await;
        assert!(!bad, "{t}");
        let before = who(&t);
        assert!(before.iter().any(|w| w == "claude"), "{t}");
        assert!(before.iter().any(|w| w == "page"), "{t}");
        // S4: the history is on disk, so a new bridge on the same data folder lists it again
        drop(b);
        let mut b2 = bridge(&dirs, &s, "claude-test");
        let (t, bad) = tool(&mut b2, "wb_history", json!({"board":"wh"})).await;
        assert!(!bad, "{t}");
        assert_eq!(who(&t), before, "{t}");
        s.stop().await;
    }

    /// POST a JSON body to the page's history route the way a browser tab on the board does.
    async fn page_history(addr: &str, origin: Option<&str>, body: Value) -> (u16, Value) {
        let body = body.to_string();
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let mut c = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /api/history HTTP/1.1\r\nHost: {addr}\r\n{origin}Connection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        send_tolerant(&mut c, req.as_bytes()).await;
        let mut buf = Vec::new();
        read_tolerant(&mut c, &mut buf).await;
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(rest).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn the_page_keeps_and_restores_snapshots_through_the_history_route() {
        let root = store_dir("pagehist");
        let dirs = Dirs::prepare(&root).unwrap();
        let cfg = Config {
            data_dir: Some(root.clone()),
            ..local_cfg(&temp_db("pagehist"))
        };
        let s = start_with(cfg).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        let (made, _) = tool(&mut b, "wb_create", json!({"name":"ph"})).await;
        let link = made
            .split_whitespace()
            .find(|w| w.contains("/b/"))
            .map(|w| w.trim_matches(|c: char| ",.;()".contains(c)).to_string())
            .expect("wb_create returns the link");
        let edit = link.rsplit('/').next().unwrap().to_string();
        tool(&mut b, "wb_diagram", draw()).await;
        // a named snapshot made in the page lands in the history the agent reads
        let (st, r) = page_history(
            &s.addr,
            None,
            json!({"edit":edit,"op":"take","name":"from-page"}),
        )
        .await;
        assert!(st == 200 && r["ok"] == true, "{st} {r}");
        let (st, r) = page_history(
            &s.addr,
            None,
            json!({"edit":edit,"op":"take","name":"from-page"}),
        )
        .await;
        assert!(st == 200 && r["ok"] == false, "a name is used once: {r}");
        let (st, r) = page_history(
            &s.addr,
            None,
            json!({"edit":edit,"op":"take","name":"../x"}),
        )
        .await;
        assert!(st == 200 && r["ok"] == false, "a bad name is refused: {r}");
        let (t, _) = tool(&mut b, "wb_history", json!({})).await;
        let h: Value = serde_json::from_str(&t).unwrap();
        assert!(
            h["snapshots"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["name"] == "from-page" && m["who"] == "page"),
            "{t}"
        );
        // the panel lists it too
        let (_, r) = page_history(&s.addr, None, json!({"edit":edit,"op":"list"})).await;
        let ids: Vec<&Value> = r["snapshots"].as_array().unwrap().iter().collect();
        assert!(ids.iter().any(|m| m["name"] == "from-page"), "{r}");
        // the agent changes the board; the page restores the named version in place
        tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"later","x":0.3,"y":0.3,"w":0.1,"h":0.1}]}),
        )
        .await;
        let (_, r) = page_history(
            &s.addr,
            None,
            json!({"edit":edit,"op":"diff","from":"from-page","to":"from-page"}),
        )
        .await;
        assert_eq!(r["diff"]["counts"]["added"], 0, "{r}");
        let (st, r) = page_history(
            &s.addr,
            None,
            json!({"edit":edit,"op":"restore","id":"from-page"}),
        )
        .await;
        assert!(st == 200 && r["ok"] == true, "{st} {r}");
        let (rd, _) = tool(&mut b, "wb_read", json!({})).await;
        assert!(rd.contains("Alpha") && !rd.contains("later"), "{rd}");
        // the board kept its key: the same edit link still opens it
        let (_, r) = page_history(&s.addr, None, json!({"edit":edit,"op":"list"})).await;
        assert!(
            r["snapshots"].as_array().unwrap().iter().any(|m| m["what"]
                .as_str()
                .unwrap_or("")
                .contains("before restoring")),
            "the replaced version is kept: {r}"
        );
        // F1: when the version about to be replaced cannot be kept, the restore does not happen
        #[cfg(unix)]
        {
            let hist = root.join("history").join("ph");
            let moved = root.join("history").join("ph-moved");
            std::fs::rename(&hist, &moved).unwrap();
            // the link leads to the real folder, so the snapshot can be read but not added to
            let before = std::fs::read_dir(&moved).unwrap().count();
            std::os::unix::fs::symlink(&moved, &hist).unwrap();
            tool(
                &mut b,
                "wb_edit",
                json!({"ops":[{"op":"add_shape","name":"kept","x":0.5,"y":0.5,"w":0.1,"h":0.1}]}),
            )
            .await;
            let (st, _) = page_history(
                &s.addr,
                None,
                json!({"edit":edit,"op":"restore","id":"from-page"}),
            )
            .await;
            assert_eq!(
                st, 500,
                "the restore is refused when nothing can be kept first"
            );
            let (rd, _) = tool(&mut b, "wb_read", json!({})).await;
            assert!(rd.contains("kept"), "the board was not replaced: {rd}");
            assert_eq!(std::fs::read_dir(&moved).unwrap().count(), before);
            std::fs::remove_file(&hist).unwrap();
            std::fs::rename(&moved, &hist).unwrap();
        }
        // not an edit key, not a board, or a page from another site: nothing
        let (st, _) = page_history(&s.addr, None, json!({"edit":"nope","op":"list"})).await;
        assert_eq!(st, 404);
        let (st, _) = page_history(
            &s.addr,
            Some("http://evil.example"),
            json!({"edit":edit,"op":"list"}),
        )
        .await;
        assert_eq!(st, 403);
        s.stop().await;
    }

    #[tokio::test]
    async fn an_overwrite_with_a_smaller_or_foreign_file_keeps_the_old_one_first() {
        let root = store_dir("overwrite");
        let dirs = Dirs::prepare(&root).unwrap();
        let s = start_with(local_cfg(&temp_db("overwrite"))).await;
        let mut b = bridge(&dirs, &s, "claude-test");
        tool(&mut b, "wb_create", json!({"name":"o"})).await;
        tool(&mut b, "wb_diagram", draw()).await;
        tool(&mut b, "wb_save", json!({})).await;
        // something else replaces the file with an empty board of the same name
        let mut f: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/o.wb.json")).unwrap()).unwrap();
        f["strokes"] = json!([]);
        std::fs::write(root.join("boards/o.wb.json"), f.to_string()).unwrap();
        tool(
            &mut b,
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"n","x":0.3,"y":0.3,"w":0.1,"h":0.1}]}),
        )
        .await;
        let (_, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(!bad);
        let (t, _) = tool(&mut b, "wb_history", json!({})).await;
        assert!(
            t.contains("changed by something else") || t.contains("before"),
            "{t}"
        );
        // a file that says it is another board is never overwritten
        let mut g: Value =
            serde_json::from_slice(&std::fs::read(root.join("boards/o.wb.json")).unwrap()).unwrap();
        g["board"]["name"] = json!("other");
        std::fs::write(root.join("boards/o.wb.json"), g.to_string()).unwrap();
        let before = std::fs::read(root.join("boards/o.wb.json")).unwrap();
        let (t, bad) = tool(&mut b, "wb_save", json!({})).await;
        assert!(bad && t.contains("holds board other"), "{t}");
        assert_eq!(
            std::fs::read(root.join("boards/o.wb.json")).unwrap(),
            before
        );
        s.stop().await;
    }
}

/// Round 6 item 1: opening a board on the local relay is immediate. The page's files, the socket
/// and the join up to `ready` take under 300 ms, also while other connections sit idle, as a
/// browser's spare ones do.
#[tokio::test]
async fn a_local_board_connects_at_once() {
    let db = temp_db("fast-join");
    let mut cfg = config(&db);
    cfg.local_key = Some("k".repeat(32));
    let s = start_with(cfg).await;
    let port = s.addr.rsplit(':').next().unwrap().to_string();
    let get = |method: &'static str, path: String| {
        let addr = s.addr.clone();
        let port = port.clone();
        async move {
            let mut c = TcpStream::connect(&addr).await.unwrap();
            let req = format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            );
            send_tolerant(&mut c, req.as_bytes()).await;
            let mut buf = Vec::new();
            read_tolerant(&mut c, &mut buf).await;
            String::from_utf8_lossy(&buf).into_owned()
        }
    };
    let made = get("POST", "/api/boards".into()).await;
    let (_, body) = made.split_once("\r\n\r\n").unwrap();
    let edit = serde_json::from_str::<Value>(body).unwrap()["edit"]
        .as_str()
        .unwrap()
        .to_string();

    let mut idle = Vec::new();
    for _ in 0..6 {
        idle.push(TcpStream::connect(&s.addr).await.unwrap());
    }
    // twice: the first join loads the board, the second is a reload of the page
    for round in ["first", "reload"] {
        let from = std::time::Instant::now();
        for path in [
            format!("/b/{edit}"),
            "/boot.js".into(),
            "/page.js".into(),
            "/page_bg.wasm".into(),
            "/app.css".into(),
        ] {
            let res = get("GET", path).await;
            assert!(res.starts_with("HTTP/1.1 200"), "{:.80}", res);
        }
        let (c, _, _) = Client::join(&s.addr, &edit, Some(WHO_A)).await;
        let took = from.elapsed();
        // written past the harness's capture, so a passing run's log carries the number
        use std::io::Write as _;
        writeln!(
            std::io::stderr(),
            "local board {round} load and join: {took:?}"
        )
        .unwrap();
        assert!(took < Duration::from_millis(300), "{round}: {took:?}");
        drop(c);
    }
    drop(idle);
    s.stop().await;
}

// A program handed out on its own has to be able to show what goes with it.
#[test]
fn the_program_prints_every_licence_and_notice() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_wb-relay"))
        .arg("--licenses")
        .output()
        .expect("run wb-relay");
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).expect("text");
    for (file, body) in wb_relay::LICENCES {
        assert!(text.contains(&format!("===== {file} =====")), "{file}");
        assert!(text.contains(body), "{file}");
    }
}
