//! A shared canvas, for trying out n1. Everything is in memory: a restart starts over.
//!
//! Why browsers only show what the server drew: `decisions/2026-12-30-syncdraw-server-draws.md`.
mod canvas;
mod room;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::{Html, Response};
use axum::routing::get;
use room::Room;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, interval_at, timeout};

const PING_EVERY: Duration = Duration::from_secs(20);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let port = std::env::var("PORT").map_or(8080, |p| p.parse().expect("PORT is not a port number"));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("can't listen on the port");
    println!("Listening on http://localhost:{port}");
    axum::serve(listener, app(Room::new(Duration::from_secs(1)))).await.unwrap();
}

fn app(room: Arc<Room>) -> Router {
    Router::new()
        .route("/", get(|| async { Html(include_str!("index.html")) }))
        .route("/ws", get(connect))
        .with_state(room)
}

async fn connect(ws: WebSocketUpgrade, State(room): State<Arc<Room>>) -> Response {
    ws.max_message_size(1024).on_upgrade(|socket| async move {
        let _ = talk(socket, room).await; // connections end all the time
    })
}

/// Serves one page until it leaves, stops answering, or sends nonsense.
async fn talk(mut socket: WebSocket, room: Arc<Room>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (mut person, welcome) = room.join();
    send(&mut socket, Message::Text(welcome)).await?;
    // Phones that go to sleep don't say goodbye
    let mut ping = interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let mut answered = true;
    loop {
        tokio::select! {
            received = socket.recv() => {
                answered = true;
                match received {
                    Some(Ok(Message::Text(text))) => person.handle(serde_json::from_str(&text)?),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => return Ok(()),
                }
            }
            news = person.news() => send(&mut socket, Message::Text(news)).await?,
            _ = ping.tick() => {
                if !answered {
                    return Ok(());
                }
                answered = false;
                send(&mut socket, Message::Ping(Default::default())).await?;
            }
        }
    }
}

async fn send(socket: &mut WebSocket, m: Message) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    Ok(timeout(SEND_TIMEOUT, socket.send(m)).await??)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite};

    /// Long enough that a countdown doesn't move during a test.
    const NEVER: Duration = Duration::from_secs(1000);

    async fn start(second: Duration) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move { axum::serve(listener, app(Room::new(second))).await.unwrap() });
        address
    }

    struct Page(WebSocketStream<MaybeTlsStream<TcpStream>>);

    impl Page {
        /// Connects, and returns the first message too.
        async fn open(address: &str) -> (Self, Value) {
            let mut page = Page(connect_async(format!("ws://{address}/ws")).await.unwrap().0);
            let welcome = page.next().await;
            assert_eq!(welcome["type"], "welcome");
            (page, welcome)
        }
        async fn send(&mut self, v: Value) {
            self.0.send(tungstenite::Message::text(v.to_string())).await.unwrap();
        }
        async fn line(&mut self, from: (i32, i32), to: (i32, i32)) {
            self.send(json!({"type": "line", "from": from, "to": to})).await;
        }
        async fn next(&mut self) -> Value {
            let m = timeout(Duration::from_secs(5), self.0.next()).await.expect("no message").unwrap().unwrap();
            serde_json::from_str(m.to_text().unwrap()).unwrap()
        }
        #[track_caller]
        fn expect(&mut self, wanted: Value) -> impl Future<Output = ()> {
            let caller = std::panic::Location::caller();
            async move { assert_eq!(self.next().await, wanted, "at {caller}") }
        }
    }

    fn pixel(cells: &Value, x: usize, y: usize) -> u8 {
        cells.as_str().unwrap().as_bytes()[y * 256 + x] - b'0'
    }
    fn people(count: usize) -> Value {
        json!({"type": "people", "count": count})
    }
    fn clearing(seconds: u8, color: &Value) -> Value {
        json!({"type": "clearing", "seconds": seconds, "color": color})
    }

    #[tokio::test]
    async fn the_page_loads() {
        let address = start(NEVER).await;
        let mut s = TcpStream::connect(&address).await.unwrap();
        s.write_all(format!("GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200") && reply.contains("text/html") && reply.contains("syncdraw"));
    }

    #[tokio::test]
    async fn drawings_reach_everyone() {
        let address = start(NEVER).await;
        let (mut a, hello) = Page::open(&address).await;
        assert_eq!(hello["people"], 1);
        let (mut b, hello_b) = Page::open(&address).await;
        assert_eq!(hello_b["people"], 2);
        assert_ne!(hello["color"], hello_b["color"]);
        a.expect(people(2)).await;

        a.line((10, 10), (40, 10)).await;
        let pixels = a.next().await;
        assert_eq!((&pixels["type"], &pixels["color"]), (&json!("pixels"), &hello["color"]));
        assert_eq!(pixels["cells"].as_array().unwrap().len(), 33 * 3);
        b.expect(pixels).await;

        let (c, hello_c) = Page::open(&address).await;
        assert_eq!(pixel(&hello_c["cells"], 25, 10), hello["color"]);
        a.expect(people(3)).await;
        drop(c);
        a.expect(people(2)).await;
    }

    #[tokio::test]
    async fn black_erases_but_people_keep_their_color() {
        let address = start(NEVER).await;
        let (mut a, hello) = Page::open(&address).await;
        let (mut b, _) = Page::open(&address).await;
        a.expect(people(2)).await;
        b.line((10, 10), (40, 10)).await;
        for page in [&mut a, &mut b] {
            assert_eq!(page.next().await["type"], "pixels");
        }

        a.send(json!({"type": "line", "from": [20, 10], "to": [20, 10], "black": true})).await;
        let pixels = a.next().await;
        assert_eq!((&pixels["type"], &pixels["color"]), (&json!("pixels"), &json!(0)));
        assert_eq!(pixels["cells"].as_array().unwrap().len(), 9);
        b.expect(pixels).await;
        let (_c, hello_c) = Page::open(&address).await;
        assert_eq!(pixel(&hello_c["cells"], 20, 10), 0);
        assert_ne!(pixel(&hello_c["cells"], 30, 10), 0);
        a.expect(people(3)).await;

        a.send(json!({"type": "clear"})).await;
        a.expect(clearing(5, &hello["color"])).await;
    }

    #[tokio::test]
    async fn nonsense_ends_the_connection() {
        let address = start(NEVER).await;
        let (mut a, _) = Page::open(&address).await;
        for bad in [json!({"type": "dance"}), json!("x".repeat(2000))] {
            let (mut b, _) = Page::open(&address).await;
            a.expect(people(2)).await;
            b.send(bad).await;
            a.expect(people(1)).await;
        }
    }

    #[tokio::test]
    async fn clearing_counts_down_and_starts_over() {
        let address = start(Duration::from_millis(50)).await;
        let (mut a, hello) = Page::open(&address).await;
        let (mut b, _) = Page::open(&address).await;
        a.expect(people(2)).await;
        a.line((10, 10), (10, 10)).await;
        assert_eq!(a.next().await["type"], "pixels");
        assert_eq!(b.next().await["type"], "pixels");

        a.send(json!({"type": "clear"})).await;
        for seconds in (1..=5).rev() {
            a.expect(clearing(seconds, &hello["color"])).await;
            b.expect(clearing(seconds, &hello["color"])).await;
        }
        for page in [&mut a, &mut b] {
            page.expect(json!({"type": "canvas", "cells": hello["cells"]})).await;
        }
        b.line((10, 10), (10, 10)).await;
        assert_eq!(a.next().await["type"], "pixels");
    }

    #[tokio::test]
    async fn anyone_can_cancel_and_drawing_pauses_meanwhile() {
        let address = start(NEVER).await;
        let (mut a, hello) = Page::open(&address).await;
        a.line((10, 10), (10, 10)).await;
        assert_eq!(a.next().await["type"], "pixels");
        a.send(json!({"type": "clear"})).await;
        a.expect(clearing(5, &hello["color"])).await;

        // Someone who joins now sees the countdown, and it goes on without whoever started it
        let (mut b, hello_b) = Page::open(&address).await;
        assert_eq!(hello_b["clearing"], json!({"seconds": 5, "color": hello["color"]}));
        drop(a);
        b.expect(people(1)).await;
        b.line((100, 10), (100, 10)).await;
        b.send(json!({"type": "clear"})).await;
        b.send(json!({"type": "cancel"})).await;
        b.expect(json!({"type": "cancelled"})).await; // so the line and the second clear did nothing

        let (_, after) = Page::open(&address).await;
        assert_eq!(after["clearing"], Value::Null);
        assert_eq!(pixel(&after["cells"], 10, 10), hello["color"]);
        assert_eq!(pixel(&after["cells"], 100, 10), 0);
    }

    #[tokio::test]
    async fn a_cancelled_countdown_does_not_shorten_the_next() {
        let second = Duration::from_millis(100);
        let address = start(second).await;
        let (mut a, hello) = Page::open(&address).await;
        a.send(json!({"type": "clear"})).await;
        for seconds in [5, 4] {
            a.expect(clearing(seconds, &hello["color"])).await;
        }
        a.send(json!({"type": "cancel"})).await;
        a.expect(json!({"type": "cancelled"})).await;
        a.send(json!({"type": "clear"})).await;
        let started = Instant::now();
        for seconds in (1..=5).rev() {
            a.expect(clearing(seconds, &hello["color"])).await;
        }
        assert_eq!(a.next().await["type"], "canvas");
        assert!(started.elapsed() > second * 9 / 2, "{:?}", started.elapsed());
    }
}
