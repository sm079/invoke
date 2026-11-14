//! Platform-free core of Invoke: the home folder model, validation, input
//! parsing, templates, plans and ranking. Nothing here starts processes or
//! touches Windows APIs, so all of it is tested with plain `cargo test`.

pub mod diag;
pub mod history;
pub mod input;
pub mod load;
pub mod matcher;
pub mod model;
pub mod params;
pub mod paths;
pub mod plan;
pub mod settings;
pub mod starter;
pub mod template;
pub mod text;
pub mod tools;

pub use diag::Diagnostic;
pub use load::{LoadResult, load};
pub use model::{Entry, EntryKind, Home, Mode};
pub use params::{Args, ParseError, Value};
pub use plan::{Context, Plan, PlanError};
