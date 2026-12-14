//! Automatic connection to a favorite at startup.
//!
//! This is a pure state machine: it never touches the network or the clock.
//! The application feeds it the current time and what discovery sees, and it
//! answers which favorite to connect to, if any. The rules are those of
//! DuoVoice 1.4.8:
//!
//! * the setting is read once at launch; enabling it later applies at the next
//!   launch, disabling it cancels pending attempts but leaves a call running;
//! * only one peer at a time: the first available favorite in the order added;
//!   an offline favorite never blocks the others;
//! * a favorite that is not announcing itself is waited for silently;
//! * a device error allows at most three attempts per favorite, spaced by 5 s
//!   then 15 s;
//! * any manual connect or disconnect disarms it until the next launch, even if
//!   the manual attempt fails;
//! * a successful automatic connection ends the session, and it never
//!   reconnects after a disconnection or switches to another favorite.

use std::collections::HashMap;
use std::time::Duration;

/// Delays before the second and third attempt on the same favorite.
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];
/// Attempts allowed per favorite after device errors.
const MAX_ATTEMPTS: usize = RETRY_DELAYS.len() + 1;

/// Result of an automatic connection attempt, reported by the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The call is running.
    Connected,
    /// The favorite stopped announcing itself before the attempt started.
    Unavailable,
    /// Opening the audio devices failed.
    DeviceError,
}

#[derive(Debug, Default)]
struct Attempts {
    failures: usize,
    retry_at: Duration,
}

/// Decides when to connect to a favorite after the application starts.
#[derive(Debug)]
pub struct StartupConnector {
    armed: bool,
    favorites: Vec<String>,
    attempts: HashMap<String, Attempts>,
    in_flight: Option<String>,
}

impl StartupConnector {
    /// Creates the connector at launch. It is armed only if `enabled`.
    pub fn new(enabled: bool, favorites: Vec<String>) -> Self {
        Self {
            armed: enabled,
            favorites,
            attempts: HashMap::new(),
            in_flight: None,
        }
    }

    /// Replaces the favorites, in the order they were added.
    pub fn set_favorites(&mut self, favorites: Vec<String>) {
        self.favorites = favorites;
    }

    /// Whether automatic connection can still happen during this launch.
    pub fn is_armed(&self) -> bool {
        self.armed
    }

    /// Stops automatic connection for the rest of this launch.
    ///
    /// Call it on any manual connect or disconnect (even a failed one) and when
    /// the setting is turned off. A call already running is not affected.
    pub fn disarm(&mut self) {
        self.armed = false;
        self.in_flight = None;
    }

    /// Returns the favorite to connect to now, if any.
    ///
    /// `ready` is true once discovery has run and audio settings are restored.
    /// `connected` is true while a call is running. `is_available` tells whether
    /// a favorite is currently announcing itself on the network.
    pub fn next_attempt(
        &mut self,
        now: Duration,
        ready: bool,
        connected: bool,
        is_available: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if !self.armed {
            return None;
        }
        if connected {
            self.disarm();
            return None;
        }
        if !ready || self.in_flight.is_some() {
            return None;
        }
        let chosen = self.favorites.iter().find(|favorite| {
            let allowed = self.attempts.get(favorite.as_str()).is_none_or(|attempts| {
                attempts.failures < MAX_ATTEMPTS && now >= attempts.retry_at
            });
            allowed && is_available(favorite)
        })?;
        let chosen = chosen.clone();
        self.in_flight = Some(chosen.clone());
        Some(chosen)
    }

    /// Reports how the attempt returned by [`Self::next_attempt`] ended.
    pub fn report(&mut self, favorite: &str, outcome: Outcome, now: Duration) {
        if self.in_flight.as_deref() != Some(favorite) {
            // The attempt was cancelled meanwhile: ignore its late result.
            return;
        }
        self.in_flight = None;
        match outcome {
            Outcome::Connected => self.armed = false,
            Outcome::Unavailable => {}
            Outcome::DeviceError => {
                let attempts = self.attempts.entry(favorite.to_string()).or_default();
                attempts.failures += 1;
                let delay = RETRY_DELAYS
                    .get(attempts.failures - 1)
                    .copied()
                    .unwrap_or_default();
                attempts.retry_at = now + delay;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn favorites() -> Vec<String> {
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    }

    fn everyone(_: &str) -> bool {
        true
    }

    #[test]
    fn does_nothing_when_disabled_at_launch() {
        let mut connector = StartupConnector::new(false, favorites());
        assert_eq!(connector.next_attempt(secs(0), true, false, everyone), None);
        assert!(!connector.is_armed());
    }

    #[test]
    fn waits_until_the_app_is_ready() {
        let mut connector = StartupConnector::new(true, favorites());
        assert_eq!(
            connector.next_attempt(secs(0), false, false, everyone),
            None
        );
        assert_eq!(
            connector.next_attempt(secs(1), true, false, everyone),
            Some("a".to_string())
        );
    }

    #[test]
    fn picks_the_first_available_favorite_in_order() {
        let mut connector = StartupConnector::new(true, favorites());
        let only_b_and_c = |name: &str| name != "a";
        assert_eq!(
            connector.next_attempt(secs(0), true, false, only_b_and_c),
            Some("b".to_string())
        );
    }

    #[test]
    fn waits_silently_when_nobody_is_available() {
        let mut connector = StartupConnector::new(true, favorites());
        for second in 0..60 {
            assert_eq!(
                connector.next_attempt(secs(second), true, false, |_| false),
                None
            );
        }
        assert!(connector.is_armed());
        assert_eq!(
            connector.next_attempt(secs(61), true, false, everyone),
            Some("a".to_string())
        );
    }

    #[test]
    fn only_one_attempt_runs_at_a_time() {
        let mut connector = StartupConnector::new(true, favorites());
        assert!(
            connector
                .next_attempt(secs(0), true, false, everyone)
                .is_some()
        );
        assert_eq!(connector.next_attempt(secs(1), true, false, everyone), None);
    }

    #[test]
    fn a_successful_connection_ends_the_session() {
        let mut connector = StartupConnector::new(true, favorites());
        let favorite = connector
            .next_attempt(secs(0), true, false, everyone)
            .unwrap();
        connector.report(&favorite, Outcome::Connected, secs(1));
        assert!(!connector.is_armed());
        // After a later disconnection it does not reconnect.
        assert_eq!(
            connector.next_attempt(secs(100), true, false, everyone),
            None
        );
    }

    #[test]
    fn device_errors_retry_after_five_then_fifteen_seconds_then_give_up() {
        let mut connector = StartupConnector::new(true, vec!["a".to_string()]);

        assert!(
            connector
                .next_attempt(secs(0), true, false, everyone)
                .is_some()
        );
        connector.report("a", Outcome::DeviceError, secs(0));
        assert_eq!(connector.next_attempt(secs(4), true, false, everyone), None);
        assert!(
            connector
                .next_attempt(secs(5), true, false, everyone)
                .is_some()
        );

        connector.report("a", Outcome::DeviceError, secs(5));
        assert_eq!(
            connector.next_attempt(secs(19), true, false, everyone),
            None
        );
        assert!(
            connector
                .next_attempt(secs(20), true, false, everyone)
                .is_some()
        );

        connector.report("a", Outcome::DeviceError, secs(20));
        assert_eq!(
            connector.next_attempt(secs(10_000), true, false, everyone),
            None
        );
        assert!(connector.is_armed());
    }

    #[test]
    fn a_failing_favorite_does_not_block_the_next_one() {
        let mut connector = StartupConnector::new(true, favorites());
        let first = connector
            .next_attempt(secs(0), true, false, everyone)
            .unwrap();
        assert_eq!(first, "a");
        connector.report("a", Outcome::DeviceError, secs(0));
        // "a" is waiting for its retry: "b" is tried right away.
        assert_eq!(
            connector.next_attempt(secs(1), true, false, everyone),
            Some("b".to_string())
        );
    }

    #[test]
    fn an_unavailable_result_is_not_counted_as_a_failure() {
        let mut connector = StartupConnector::new(true, vec!["a".to_string()]);
        for round in 0..10 {
            assert!(
                connector
                    .next_attempt(secs(round), true, false, everyone)
                    .is_some()
            );
            connector.report("a", Outcome::Unavailable, secs(round));
        }
        assert!(
            connector
                .next_attempt(secs(11), true, false, everyone)
                .is_some()
        );
    }

    #[test]
    fn a_manual_action_disarms_until_the_next_launch() {
        let mut connector = StartupConnector::new(true, favorites());
        connector.disarm();
        assert_eq!(connector.next_attempt(secs(0), true, false, everyone), None);
        assert!(!connector.is_armed());
    }

    #[test]
    fn a_result_arriving_after_a_disarm_is_ignored() {
        let mut connector = StartupConnector::new(true, favorites());
        let favorite = connector
            .next_attempt(secs(0), true, false, everyone)
            .unwrap();
        connector.disarm();
        connector.report(&favorite, Outcome::DeviceError, secs(1));
        assert_eq!(
            connector.next_attempt(secs(60), true, false, everyone),
            None
        );
    }

    #[test]
    fn an_existing_call_cancels_the_automatic_connection() {
        let mut connector = StartupConnector::new(true, favorites());
        assert_eq!(connector.next_attempt(secs(0), true, true, everyone), None);
        assert!(!connector.is_armed());
    }

    #[test]
    fn changing_the_favorites_takes_effect_on_the_next_attempt() {
        let mut connector = StartupConnector::new(true, vec!["a".to_string()]);
        connector.set_favorites(vec!["z".to_string()]);
        assert_eq!(
            connector.next_attempt(secs(0), true, false, everyone),
            Some("z".to_string())
        );
    }
}
