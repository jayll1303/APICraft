//! Streams in the workbench, drawn without a window, from a server in the test process.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use craft::egui::{self, Shape};

use apicraft_engine::{RunResult, StreamEnd};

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
