//! Streams in the workbench, drawn without a window, from a server in the test process.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use craft::egui::{self, Shape};

use apicraft_engine::{EngineCommand, RunResult, StreamEnd};

use crate::state::{NoticeKind, ResponseSection, RunTicket, Workbench};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LONG: Duration = Duration::from_secs(30);

/// Serves one connection with `answer`. The receiver hears when it has ended.
fn serve(
    answer: impl FnOnce(&mut TcpStream) + Send + 'static,
) -> std::io::Result<(u16, Receiver<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (over, ended) = channel();
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
            answer(&mut socket);
            // The other side closes when it stops.
            let _ = socket.read(&mut byte);
            let _ = over.send(());
        }
    });
    Ok((port, ended))
}

struct Setup {
    dir: PathBuf,
    wb: Workbench,
    ctx: egui::Context,
}

impl Setup {
    fn new(tag: &str, port: u16) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"S"}"#)?;
        std::fs::write(
            dir.join("a.bru"),
            format!(
                "meta {{\n  name: A\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/\n  auth: none\n}}\n"
            ),
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        Ok(Self {
            dir,
            wb,
            ctx: egui::Context::default(),
        })
    }

    /// Sends the open request on another thread, as the app does.
    fn send(&mut self) -> Result<Receiver<(RunTicket, RunResult)>, &'static str> {
        let (ticket, plan) = self.wb.start_run().ok_or("no plan")?;
        let transport = self.wb.session.transport();
        let (done, result) = channel();
        std::thread::spawn(move || {
            let _ = done.send((ticket, plan.execute(transport.as_ref())));
        });
        Ok(result)
    }

    /// The texts of one frame.
    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = self.ctx.run_ui(input, |ui| {
            let palette = crate::theme::apply(ui);
            let mut req = crate::view::Requests::default();
            crate::view::workbench(ui, &mut self.wb, &palette, &mut req);
            if req.stop {
                self.wb.stop_active();
            }
        });
        shown.textures_delta.clear();
        let mut out = Vec::new();
        for shape in &shown.shapes {
            collect(&shape.shape, &mut out);
        }
        out
    }

    /// Draws until `text` shows.
    fn wait_for(&mut self, text: &str) -> Result<egui::Pos2, String> {
        let started = Instant::now();
        while started.elapsed() < LONG {
            let shown = self.frame(Vec::new());
            if let Some((_, at)) = shown.iter().find(|(t, _)| t.contains(text)) {
                return Ok(*at);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(format!("no '{text}' in {:?}", self.frame(Vec::new())))
    }

    fn click(&mut self, at: egui::Pos2) {
        let at = at + egui::vec2(4.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn collect(shape: &Shape, out: &mut Vec<(String, egui::Pos2)>) {
    match shape {
        Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos)),
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
        _ => {}
    }
}

#[test]
fn events_show_while_the_stream_goes_on_and_cancel_ends_it() -> TestResult {
    let (go, wait) = channel::<()>();
    let (port, ended) = serve(move |socket| {
        let _ = socket.write_all(b": connected\n\n");
        let _ = wait.recv_timeout(LONG);
        let _ = socket.write_all(b"event: greeting\nid: 7\ndata: {\"hello\":\"world\"}\n\n");
    })?;
    let mut s = Setup::new("live", port)?;
    let result = s.send()?;
    s.wait_for("Waiting for the first event")?;
    go.send(())?;
    // The stream is still open while the event shows, and a click shows all of it.
    let row = s.wait_for("greeting  {\"hello\":\"world\"}")?;
    s.wait_for("1 event")?;
    s.click(row);
    s.wait_for("id 7")?;
    assert!(s.wb.active().is_some_and(|t| t.running));

    let cancel = s.wait_for("Cancel")?;
    s.click(cancel);
    let (ticket, result) = result.recv_timeout(LONG)?;
    ended.recv_timeout(LONG)?;
    s.wb.finish_run(&ticket, result);
    let tab = s.wb.active().ok_or("no tab")?;
    assert!(!tab.running);
    assert_eq!(tab.response_section, ResponseSection::Events);
    let notice = s.wb.notice.take().ok_or("no notice")?;
    assert_eq!(notice.text, "200 OK · 1 event · cancelled");
    // The events stay.
    s.wait_for("greeting  {\"hello\":\"world\"}")?;
    s.wait_for("Send")?;
    Ok(())
}

#[test]
fn a_fast_stream_does_not_hold_up_the_window() -> TestResult {
    let (port, ended) = serve(|socket| {
        let many = "data: {\"n\": 1}\n\n".repeat(500);
        while socket.write_all(many.as_bytes()).is_ok() {}
    })?;
    let mut s = Setup::new("fast", port)?;
    let result = s.send()?;
    s.wait_for("message  ")?;
    let mut slowest = Duration::ZERO;
    let mut most = 0;
    let (ticket, result) = loop {
        let started = Instant::now();
        most = most.max(s.frame(Vec::new()).len());
        slowest = slowest.max(started.elapsed());
        if let Ok(done) = result.try_recv() {
            break done;
        }
    };
    ended.recv_timeout(LONG)?;
    s.wb.finish_run(&ticket, result);
    let started = Instant::now();
    let texts = s.frame(Vec::new());
    slowest = slowest.max(started.elapsed());
    // Ten thousand events, of which the window lays out those in view.
    assert_eq!(
        s.wb.active().ok_or("no tab")?.live.received().events.len(),
        10_000
    );
    assert!(most < 200 && texts.len() < 200, "{most}, {}", texts.len());
    assert!(slowest < Duration::from_secs(2), "{slowest:?}");
    assert!(
        texts
            .iter()
            .any(|(t, _)| t.contains("stopped at the event limit"))
    );
    Ok(())
}

#[test]
fn closing_a_tab_or_the_collection_ends_its_stream() -> TestResult {
    for how in ["tab", "collection", "again", "app"] {
        let (port, ended) = serve(|socket| {
            let _ = socket.write_all(b"data: 1\n\n");
        })?;
        let mut s = Setup::new(&format!("close_{how}"), port)?;
        let result = s.send()?;
        s.wait_for("message  1")?;
        match how {
            "tab" => s.wb.close_tab(0),
            "collection" => s.wb.close_collection(),
            "again" => {
                s.wb.start_run().ok_or("no plan")?;
            }
            _ => s.wb.stop_runs(),
        }
        s.wb.notice = None;
        ended.recv_timeout(LONG)?;
        let (ticket, result) = result.recv_timeout(LONG)?;
        let stream = result.report.response.as_ref().and_then(|r| r.stream);
        assert_eq!(stream.map(|s| s.end), Some(StreamEnd::Cancelled), "{how}");
        s.wb.finish_run(&ticket, result);
        // Nobody asked about it any more.
        assert_eq!(s.wb.notice.is_some(), how == "app", "{how}");
        assert_eq!(s.wb.active().is_some_and(|t| t.running), how == "again");
    }
    Ok(())
}

#[test]
fn a_broken_stream_is_an_error_and_keeps_its_events() -> TestResult {
    let (port, _ended) = serve(|_| {})?;
    let mut s = Setup::new("broken", port)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://127.0.0.1:{}/", listener.local_addr()?.port());
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let _ = socket.read(&mut [0; 4096]);
            let _ = socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 90\r\n\r\ndata: 1\n\n",
            );
        }
    });
    s.wb.active_mut().ok_or("no tab")?.draft.url = url;
    let (ticket, result) = s.send()?.recv_timeout(LONG)?;
    s.wb.finish_run(&ticket, result);
    let notice = s.wb.notice.take().ok_or("no notice")?;
    assert_eq!(notice.kind, NoticeKind::Bad);
    s.wait_for("the connection broke before the stream ended")?;
    s.wait_for("message  1")?;
    Ok(())
}

/// Serves WebSockets that send everything back, `greeting` first.
fn echo(greeting: &'static str) -> std::io::Result<(u16, Receiver<String>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (out, heard) = channel();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let Ok(mut socket) = tungstenite::accept(socket) else {
                continue;
            };
            let _ = socket.send(tungstenite::Message::text(greeting));
            while let Ok(message) = socket.read() {
                if let tungstenite::Message::Text(text) = &message {
                    let _ = out.send(text.to_string());
                    let _ = socket.send(message);
                }
            }
        }
    });
    Ok((port, heard))
}

/// Writes `file` in place of the request of `Setup`, and opens it.
fn websocket(s: &mut Setup, port: u16, messages: &str) -> TestResult {
    let text = format!(
        "meta {{\n  name: A\n  type: ws\n  seq: 1\n}}\n\nws {{\n  url: ws://127.0.0.1:{port}/\n  body: ws\n  auth: none\n}}\n{messages}"
    );
    std::fs::write(s.dir.join("a.bru"), text)?;
    s.wb.close_collection();
    assert!(s.wb.open_collection(s.dir.clone()));
    Ok(())
}

#[test]
fn messages_are_shown_and_written_while_the_websocket_is_open() -> TestResult {
    let (port, heard) = echo("{\"hello\":\"you\"}")?;
    let mut s = Setup::new("ws", port)?;
    websocket(
        &mut s,
        port,
        "\nbody:ws {\n  name: one\n  type: text\n  content: '''\n    ping\n  '''\n}\n",
    )?;
    s.wait_for("Connect")?;
    s.wb.active_mut().ok_or("no tab")?.section = crate::state::RequestSection::Body;
    s.wait_for("Add message")?;
    let result = s.send()?;
    s.wait_for("received  {\"hello\":\"you\"}")?;
    s.wait_for("sent  ping")?;
    s.wait_for("received  ping")?;
    assert_eq!(heard.recv_timeout(LONG)?, "ping");

    // One of the request's messages again, then one written by hand.
    let again = s.wait_for("Send now")?;
    s.click(again);
    assert_eq!(heard.recv_timeout(LONG)?, "ping");
    s.wb.active_mut().ok_or("no tab")?.message = String::from("by hand");
    let send = s.wait_for("Send message")?;
    s.click(send);
    assert_eq!(heard.recv_timeout(LONG)?, "by hand");
    s.wait_for("received  by hand")?;
    assert!(s.wb.active().is_some_and(|t| t.message.is_empty()));

    let stop = s.wait_for("Disconnect")?;
    s.click(stop);
    let (ticket, result) = result.recv_timeout(LONG)?;
    s.wb.finish_run(&ticket, result);
    let notice = s.wb.notice.take().ok_or("no notice")?;
    assert_eq!(notice.kind, NoticeKind::Good);
    assert_eq!(
        notice.text,
        "101 Switching Protocols · 4 messages · disconnected"
    );
    s.wait_for("received  by hand")?;
    assert!(!s.wb.active().ok_or("no tab")?.is_dirty());
    Ok(())
}

#[test]
fn a_fast_websocket_does_not_hold_up_the_window() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        if let Ok((socket, _)) = listener.accept()
            && let Ok(mut socket) = tungstenite::accept(socket)
        {
            while socket
                .send(tungstenite::Message::text("{\"n\": 1}"))
                .is_ok()
            {}
        }
    });
    let mut s = Setup::new("ws_fast", port)?;
    websocket(&mut s, port, "")?;
    let result = s.send()?;
    let mut slowest = Duration::ZERO;
    let (ticket, result) = loop {
        let started = Instant::now();
        assert!(s.frame(Vec::new()).len() < 200);
        slowest = slowest.max(started.elapsed());
        if let Ok(done) = result.try_recv() {
            break done;
        }
    };
    s.wb.finish_run(&ticket, result);
    assert!(slowest < Duration::from_secs(2), "{slowest:?}");
    s.wait_for("stopped at the message limit")?;
    assert_eq!(
        s.wb.active().ok_or("no tab")?.live.received().events.len(),
        10_000
    );
    Ok(())
}

#[test]
fn switching_to_a_websocket_and_back_loses_nothing() -> TestResult {
    let mut s = Setup::new("ws_switch", 1)?;
    let body = apicraft_core::RequestBody::Json(String::from("{}"));
    s.wb.active_mut().ok_or("no tab")?.draft.body = body.clone();
    s.frame(Vec::new());
    for (from, to) in [("GET", "WS"), ("WS", "GET")] {
        // The sidebar and the tab show the method too, further to the left.
        let shown = s.frame(Vec::new());
        let bar = shown
            .iter()
            .filter(|(t, _)| t == from)
            .max_by(|a, b| a.1.x.total_cmp(&b.1.x).then(a.1.y.total_cmp(&b.1.y)))
            .ok_or("no method")?
            .1;
        s.click(bar);
        s.frame(Vec::new());
        let shown = s.frame(Vec::new());
        let item = shown
            .iter()
            .filter(|(t, at)| t == to && at.y > bar.y && at.x > bar.x - 20.0)
            .map(|(_, at)| *at)
            .next()
            .ok_or_else(|| format!("no {to} in {shown:?}"))?;
        s.click(item);
        let draft = &s.wb.active().ok_or("no tab")?.draft;
        assert_eq!(draft.is_websocket(), to == "WS");
    }
    let draft = &s.wb.active().ok_or("no tab")?.draft;
    assert_eq!(
        (&draft.body, draft.meta.request_type.as_str()),
        (&body, "http")
    );
    Ok(())
}

#[test]
fn work_beside_an_open_stream_is_not_undone() -> TestResult {
    let (port, _ended) = serve(|socket| {
        let _ = socket.write_all(b"data: one\n\n");
    })?;
    let mut s = Setup::new("beside", port)?;
    let command = |s: &mut Setup, id: &str, args: serde_json::Value| -> TestResult {
        s.wb.session
            .dispatch(EngineCommand::from_json(id, &args)?)?;
        Ok(())
    };
    for (name, url) in [
        ("local", "http://localhost:1"),
        ("prod", "https://prod.invalid"),
    ] {
        command(&mut s, "env.create", serde_json::json!({"name": name}))?;
        let base = serde_json::json!({"name": name, "key": "baseUrl", "value": url});
        command(&mut s, "env.set_var", base)?;
    }
    command(&mut s, "env.select", serde_json::json!({"name": "prod"}))?;
    let result = s.send()?;
    s.wait_for("one")?;
    let token = serde_json::json!({"key": "token", "value": "from-login"});
    command(&mut s, "vars.set", token)?;
    s.wb.select_environment(Some(String::from("local")));
    // The tab follows its request, and still gets the answer.
    s.wb.rename_request(&PathBuf::from("a.bru"), String::from("Renamed"));
    s.wb.stop_active();
    let (ticket, result) = result.recv_timeout(LONG)?;
    s.wb.finish_run(&ticket, result);
    assert_eq!(s.wb.session.active_vars()["baseUrl"], "http://localhost:1");
    let token = s.wb.session.runtime_vars().get("token");
    assert_eq!(token.map(String::as_str), Some("from-login"));
    let tab = s.wb.active().ok_or("no tab")?;
    assert_ne!(tab.path, PathBuf::from("a.bru"));
    assert!(!tab.running && tab.report.is_some());
    Ok(())
}
