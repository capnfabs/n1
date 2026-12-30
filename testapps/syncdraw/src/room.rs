//! What everyone shares: the canvas, who is here, and whether it's about to be cleared.
use crate::canvas::{BLACK, COLORS, Canvas, FIRST_COLOR, PALETTE};
use axum::extract::ws::Utf8Bytes;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::broadcast;

const COUNTDOWN: u8 = 5;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Request {
    Line {
        from: (i32, i32),
        to: (i32, i32),
        /// Instead of the person's own colour.
        #[serde(default)]
        black: bool,
    },
    Clear,
    Cancel,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message<'a> {
    /// Everything a page needs to start, or to start over.
    Welcome { color: u8, palette: &'a [&'a str], cells: String, people: usize, clearing: Option<Clearing> },
    Pixels { color: u8, cells: Vec<usize> },
    People { count: usize },
    Clearing(Clearing),
    Cancelled,
    /// The canvas after clearing it.
    Canvas { cells: String },
}

impl Message<'_> {
    fn encode(&self) -> Utf8Bytes {
        serde_json::to_string(self).expect("messages can be written as JSON").into()
    }
}

#[derive(Serialize, Clone, Copy)]
struct Clearing {
    /// Tells countdowns apart, so that a cancelled one can't end a later one early.
    #[serde(skip)]
    id: u64,
    seconds: u8,
    /// Of whoever started it, even if they draw in black: `decisions/2026-12-30-syncdraw-server-draws.md`.
    color: u8,
}

struct State {
    canvas: Canvas,
    /// How many people have each colour.
    people: [usize; COLORS],
    clearing: Option<Clearing>,
    countdowns: u64,
}

pub struct Room {
    state: Mutex<State>,
    /// Only used while holding the lock, so everyone gets all changes in the same order.
    everyone: broadcast::Sender<Utf8Bytes>,
    second: Duration,
}

impl Room {
    /// `second` is the length of a step of the countdown; tests use a shorter one.
    pub fn new(second: Duration) -> Arc<Self> {
        let state = State { canvas: Canvas::new(), people: [0; COLORS], clearing: None, countdowns: 0 };
        Arc::new(Room { state: Mutex::new(state), everyone: broadcast::channel(1024).0, second })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn tell(&self, m: Message) {
        let _ = self.everyone.send(m.encode()); // fails if nobody is here, which is fine
    }

    /// Lets someone in, and returns their first message.
    pub fn join(self: &Arc<Self>) -> (Person, Utf8Bytes) {
        let mut state = self.lock();
        let slot = least_used(&state.people);
        state.people[slot] += 1;
        self.tell(Message::People { count: state.people.iter().sum() });
        let person = Person { room: self.clone(), slot, news: self.everyone.subscribe() };
        let welcome = person.welcome(&state);
        (person, welcome)
    }

    /// Moves a countdown on. Returns whether it continues.
    fn count_down(&self, id: u64) -> bool {
        let mut state = self.lock();
        let Some(clearing) = state.clearing.as_mut().filter(|c| c.id == id) else { return false };
        clearing.seconds -= 1;
        if clearing.seconds > 0 {
            self.tell(Message::Clearing(*clearing));
            return true;
        }
        state.clearing = None;
        state.canvas = Canvas::new();
        self.tell(Message::Canvas { cells: state.canvas.text() });
        false
    }
}

/// The colour that the fewest people have, at random if there are several.
fn least_used(people: &[usize; COLORS]) -> usize {
    let fewest = people.iter().min();
    let free: Vec<usize> = (0..COLORS).filter(|i| Some(&people[*i]) == fewest).collect();
    free[fastrand::usize(..free.len())]
}

/// Someone who is connected. Dropping it makes them leave.
pub struct Person {
    room: Arc<Room>,
    slot: usize,
    news: broadcast::Receiver<Utf8Bytes>,
}

impl Person {
    fn color(&self) -> u8 {
        FIRST_COLOR + self.slot as u8
    }

    fn welcome(&self, state: &State) -> Utf8Bytes {
        Message::Welcome {
            color: self.color(),
            palette: &PALETTE,
            cells: state.canvas.text(),
            people: state.people.iter().sum(),
            clearing: state.clearing,
        }
        .encode()
    }

    /// Waits for the next message to pass on.
    pub async fn news(&mut self) -> Utf8Bytes {
        match self.news.recv().await {
            Ok(m) => m,
            // Too slow, and missed something. (The channel can't be closed: `room` has the sender.)
            Err(_) => {
                let state = self.room.lock();
                self.news = self.room.everyone.subscribe();
                self.welcome(&state)
            }
        }
    }

    pub fn handle(&self, request: Request) {
        let mut state = self.room.lock();
        match request {
            Request::Line { from, to, black } if state.clearing.is_none() => {
                let color = if black { BLACK } else { self.color() };
                let cells = state.canvas.line(from, to, color);
                if !cells.is_empty() {
                    self.room.tell(Message::Pixels { color, cells });
                }
            }
            Request::Clear if state.clearing.is_none() => {
                state.countdowns += 1;
                let clearing = Clearing { id: state.countdowns, seconds: COUNTDOWN, color: self.color() };
                state.clearing = Some(clearing);
                self.room.tell(Message::Clearing(clearing));
                let room = self.room.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(room.second).await;
                        if !room.count_down(clearing.id) {
                            break;
                        }
                    }
                });
            }
            Request::Cancel if state.clearing.is_some() => {
                state.clearing = None;
                self.room.tell(Message::Cancelled);
            }
            // Sent before the page knew that a countdown started or ended
            Request::Line { .. } | Request::Clear | Request::Cancel => {}
        }
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let mut state = self.room.lock();
        state.people[self.slot] -= 1;
        self.room.tell(Message::People { count: state.people.iter().sum() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn colors_are_shared_out_evenly() {
        let room = Room::new(Duration::from_secs(1));
        let mut people: Vec<Person> = (0..COLORS).map(|_| room.join().0).collect();
        assert_eq!(people.iter().map(Person::color).collect::<BTreeSet<_>>().len(), COLORS);
        let ninth = room.join().0;
        assert!(people.iter().any(|p| p.color() == ninth.color()));
        drop(ninth);
        let left = people.remove(3).color();
        assert_eq!(room.join().0.color(), left);
    }

    #[tokio::test]
    async fn falling_behind_means_starting_over() {
        let room = Room::new(Duration::from_secs(1));
        let (mut slow, _) = room.join();
        let (other, _) = room.join();
        for i in 0..3000 {
            other.handle(Request::Line { from: (i % 200, i / 200), to: (i % 200, i / 200), black: false });
            other.handle(Request::Clear);
            other.handle(Request::Cancel);
        }
        assert!(slow.news().await.contains(r#""type":"welcome""#));
        other.handle(Request::Clear);
        assert!(slow.news().await.contains(r#""type":"clearing""#));
    }
}
