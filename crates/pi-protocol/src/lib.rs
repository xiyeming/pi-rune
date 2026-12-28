//! Wire types and framing for `pi --mode rpc`.
//!
//! pi speaks strict JSONL over stdin/stdout: commands in, three record families out (`response`,
//! session events, `extension_ui_request`). This crate owns the parts that must be exactly right —
//! LF-only framing, tolerant decoding, and the shape of everything the client sends or reads — and
//! nothing else. It has no I/O, no threads, and no UI dependency, so it is cheap to test and can
//! be reused by a future TUI, a web bridge, or a test harness.
//!
//! ```no_run
//! use pi_protocol::{command::Command, frame::Decoder, record::{Record, decode}};
//!
//! let mut decoder = Decoder::new();
//! decoder.feed(b"{\"type\":\"agent_start\"}\n", &mut |frame| {
//!     let line = frame.expect("valid utf-8 frame");
//!     match decode(line) {
//!         Ok(Record::Event(event)) => println!("{}", event.ty()),
//!         Ok(_) => {}
//!         Err(err) => eprintln!("bad record: {err}"),
//!     }
//! });
//!
//! let line = pi_protocol::command::frame(&Command::prompt("hi"), Some("req-1"));
//! assert!(line.ends_with('\n'));
//! ```
//!
//! # Why the framing rules matter
//!
//! `U+2028` and `U+2029` are valid unescaped inside JSON strings, so any reader that treats them
//! as line breaks (Node's `readline`, Python's `readline` on some text modes) will split a record
//! in half. A pipe chunk can also end mid-UTF-8. [`frame::Decoder`] handles both.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod command;
pub mod event;
pub mod frame;
pub mod record;
pub mod response;
pub mod symbol_defs;
pub mod ui;

pub use command::Command;
pub use event::{Event, EventKind};
pub use record::{ProtocolError, Record, Response};

/// Everything a caller usually needs.
pub mod prelude {
    pub use crate::Command;
    pub use crate::command::{ImageContent, QueueMode, StreamingBehavior};
    pub use crate::event::{AssistantEventKind, Event, EventKind};
    pub use crate::frame::{Decoder, FrameError};
    pub use crate::record::{ProtocolError, Record, Response, decode};
    pub use crate::ui::{UiBody, UiRequest, UiResponse};
}
