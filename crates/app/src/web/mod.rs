//! Web mode: the phone shows our own screens; Spotify's web player runs hidden as the engine.
//! `script.js` is the only code that knows Spotify's markup; `schema` validates what it says.

pub mod backend;
pub mod life;
pub mod notices;
pub mod pageinput;
pub mod pageview;
mod radio;
pub mod run;
pub mod schema;

pub use backend::WebBackend;
