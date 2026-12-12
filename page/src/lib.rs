//! The Plasma Whiteboard page, ported from `web/app.js`. Every module here is tested on the
//! host by `cargo test` (and so by `make test`): `json`, `proto`, `model`, `view`, `geom`,
//! `local`, `input` and `net` know nothing of the browser, and `render` draws through a
//! [`render::Surface`] trait that the browser's 2D context implements and the tests record.
//! `tests/parity.rs` checks `geom` and `view` against app.js itself. `names` holds the people
//! labels' pure helpers, `hold` the timing of a press and hold on the toolbar, and `lag` the pen
//! lag meter's bookkeeping. `web` (wasm only) is the glue that wires these to the DOM, the socket
//! and storage; `fx` is the crumple animation's WebGL.

pub mod ask;
pub mod colour;
#[cfg(target_arch = "wasm32")]
pub mod fx;
pub mod geom;
pub mod guides;
pub mod hold;
pub mod import;
pub mod input;
pub mod json;
pub mod label;
pub mod lag;
pub mod local;
pub mod model;
pub mod names;
pub mod net;
pub mod proto;
pub mod render;
pub mod shape;
pub mod svg;
pub mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;
