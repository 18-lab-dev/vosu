//! Chart-resource projection. No paths or private parsed-map payload are used.
mod cache;
mod projection;
mod worker;
pub use cache::ChartKey;
pub(crate) use cache::Job;
pub use projection::DerivedChart;
pub use worker::{ChartWorker, Counts};
#[cfg(test)]
mod tests;
