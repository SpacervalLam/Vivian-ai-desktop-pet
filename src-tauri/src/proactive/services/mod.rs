//! 生活服务子模块

pub mod health;
pub mod stress;

pub use health::HealthReminder;
pub use stress::{StressLevel, StressMonitor};
