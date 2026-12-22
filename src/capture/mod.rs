//! Capture chain: Java agent transport, WebSocket consumer, log file tail
//! (T4-1~T4-5), and the zero-configuration Run-console source (API 1.21).
//!
//! Lane L7 owns this directory; see `docs/TASKS.md` P4.
//!
//! - [`ws`] consumes the loopback WebSocket the Java agent exposes (T4-1/T4-3);
//! - [`run_output`] subscribes to `run-output` and reads the Run console
//!   directly, which needs no logback file and no agent (API 1.21);
//! - [`file_tail`] incrementally follows an exported log file when no agent is
//!   attached (T4-5).
//!
//! [`refresh`] holds the pure throttling / pause-anchor policy the panel view
//! (lane L5) applies when new events arrive (T4-4).
//!
//! [`bridge`] (lane L12) connects the transport to the commands and the panel:
//! it owns the one live consumer, converts frames to panel text and drives the
//! throttled refresh.
//!
//! [`retry`] (lane L1 / API 1.21) paces the retry of a refused capture start on
//! the host's `schedule` instead of a page `setTimeout`.
//!
//! [`follow`] (W2-14) paces the incremental re-read of an opened capture log on
//! the host's `schedule`: the same beat that `retry` uses, so the page starts no
//! timer and the file is caught up on screen while it grows.
//!
//! Precedence between the sources is `agent > run console > log file`: while the
//! agent socket is up, [`run_output`] counts its chunks instead of feeding them,
//! because the agent already reports the same statements with real parameters
//! and timings and the console copy would be a duplicate row.

pub mod bridge;
pub mod file_tail;
pub mod follow;
pub mod refresh;
pub mod retry;
pub mod run_output;
pub mod ws;
