//! Native browser agent tools. Names preserve existing permissions and conversation compatibility.
pub(crate) mod navigation;
pub mod service;
pub mod sites;
pub mod tools;
pub use service::BridgeState;
