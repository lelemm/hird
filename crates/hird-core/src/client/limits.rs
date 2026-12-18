//! The client's side of the rate-limit panel (D161): the hub's list of accounts, read once on
//! attaching and kept current by `hub/rateLimits/changed`; while the panel is drawn, a refresh
//! is asked at most every [`limits::REFRESH_SECS`] (the hub and `hirdd` hold their own limits
//! too). Never a poll of its own: the window calls [`Client::rate_limits_shown`] when it draws.

use serde_json::{Value, json};
use hird_protocol::attach::{self, RateLimitsResult};

use super::{Call, Client};
use crate::limits;

impl Client {
    /// Reads the accounts (after attaching).
    pub(super) fn load_rate_limits(&mut self) {
        // Nothing is known about this hub's limits until it answers: not the last hub's either.
        self.state.rate_limits.accounts.clear();
        self.state.rate_limits.known.clear();
        self.request(attach::names::RATE_LIMITS_GET, json!({ "refresh": false }), Call::RateLimits);
    }

    /// The hub's answer or notification.
    pub(super) fn on_rate_limits(&mut self, value: Value) {
        if let Ok(r) = serde_json::from_value::<RateLimitsResult>(value) {
            self.state.rate_limits.accounts = r.accounts;
            self.state.rate_limits.known = r.known;
        }
    }

    /// The panel is drawn at `now` (seconds): asks for fresh values when the last ask is
    /// [`limits::REFRESH_SECS`] old. Cheap to call every frame.
    pub fn rate_limits_shown(&mut self, now: i64) {
        if !self.state.hub.attached {
            return;
        }
        // Read first: a mutable borrow of the state moves its revision (`Tracked`), and this
        // runs every frame the limits are on screen.
        let Some(asked) = self.state.rate_limits.asked else {
            self.state.rate_limits.asked = Some(now);
            return;
        };
        if now - asked >= limits::REFRESH_SECS {
            self.state.rate_limits.asked = Some(now);
            self.request(attach::names::RATE_LIMITS_GET, json!({ "refresh": true }), Call::RateLimits);
        }
    }
}
