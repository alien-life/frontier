//! The Cosmodrome's day and night (XeniaDestiny cosmo_roam_x360 `day_cycle`, PT1 A3 / REL2; FR22-2 `xdr_day_cycle_scenarios`):
//! the time of day follows the wall clock - phase = (wall mod period) / period, a piecewise linear curve maps the phase to the
//! time of day, quantised to `step`. The Python wrapped `Engine._time_of_day` and every link's tick compared the value
//! (`_time_of_day_change`, ~1 Hz per console: 5,326 time_of_day bodies in V2's prod sample); here ONE feature timer per
//! instance stands at the next quantised change and `set_time_of_day` sends each member whose value moved its Lifetime delta.
//!
//! Settings: `xdr_cosmo` {"features": [.., "day_cycle"], "day_cycle": {"enabled", "period_s", "step", "curve"}} for the
//! Cosmodrome scenarios (cosmo_patrols_1, act_cosmo_*, cosmo_portal_*), and `xdr_day_cycle_scenarios` {"<scenario>": {curve /
//! period_s / step overrides}} for others named exactly. An admin's time-of-day override (Command::TimeOfDay) wins: the cycle
//! stands aside while the instance's override is not the cycle's own value.
//! FR22-2's "pin_bubbles" (bubbles that keep ah_time_of_day inside a cycling scenario; moon_day.txt: moon_patrols_1 [7, 8]) go to the
//! instance once (`InstanceApi::set_time_of_day_pins`): a Lifetime for a pinned bubble carries the pin (X5-4).

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LogNote, Millis};
use serde_json::{Map, Value};

use crate::json;

const TIMER: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct DayCycle {
    pub period_s: f64,
    pub step: f64,
    /// (phase, unwrapped time of day), sorted
    pub curve: Vec<(f64, f64)>,
    last: Option<f32>,
    notes: u32,
    /// FR22-2 pin_bubbles of this scenario
    pub pins: std::collections::BTreeSet<u8>,
    pins_sent: bool,
}

/// `is_cosmodrome(base_name(scenario))`
pub fn is_cosmodrome(scenario: &str) -> bool {
    let base = scenario
        .split('@')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("");
    base == "cosmo_patrols_1" || base.starts_with("act_cosmo_") || base.starts_with("cosmo_portal_")
}

impl DayCycle {
    /// The cycle for this instance's scenario from the settings, or None (off, not a cycling scenario, a bad curve).
    pub fn from_settings(
        settings: &Map<String, Value>,
        scenario: &str,
    ) -> Result<Option<DayCycle>, String> {
        let Some(cosmo) = settings.get("xdr_cosmo").and_then(Value::as_object) else {
            return Ok(None);
        };
        let on = cosmo
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|f| f.iter().any(|x| x.as_str() == Some("day_cycle")));
        let Some(dc) = cosmo
            .get("day_cycle")
            .and_then(Value::as_object)
            .filter(|_| on)
        else {
            return Ok(None);
        };
        if dc.get("enabled") == Some(&Value::Bool(false)) {
            return Ok(None);
        }
        let mut cfg = dc.clone();
        let mut pins = std::collections::BTreeSet::new();
        if !is_cosmodrome(scenario) {
            let base = scenario
                .split('@')
                .next()
                .unwrap_or("")
                .split('#')
                .next()
                .unwrap_or("");
            let Some(over) = settings
                .get("xdr_day_cycle_scenarios")
                .and_then(Value::as_object)
                .and_then(|m| m.get(base))
            else {
                return Ok(None);
            };
            if over.get("enabled") == Some(&Value::Bool(false)) {
                return Ok(None);
            }
            for k in ["period_s", "step", "curve"] {
                if let Some(v) = over.get(k) {
                    cfg.insert(k.into(), v.clone());
                }
            }
            pins = over
                .get("pin_bubbles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(json::int)
                .filter_map(|b| u8::try_from(b).ok())
                .collect();
        }
        let period_s = cfg
            .get("period_s")
            .and_then(json::float)
            .filter(|p| *p != 0.0)
            .unwrap_or(2400.0);
        if period_s <= 0.0 {
            return Err("period_s must be positive".into());
        }
        let step = cfg
            .get("step")
            .and_then(json::float)
            .filter(|s| *s > 0.0)
            .unwrap_or(0.01);
        let mut curve: Vec<(f64, f64)> = match cfg.get("curve").and_then(Value::as_array) {
            Some(c) => c
                .iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some((json::float(p.first()?)?, json::float(p.get(1)?)?))
                })
                .collect(),
            None => vec![(0.0, 0.0), (1.0, 1.0)],
        };
        curve.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let ok = curve.len() >= 2
            && curve[0].0 == 0.0
            && curve[curve.len() - 1].0 == 1.0
            && ((curve[curve.len() - 1].1 - curve[0].1) - 1.0).abs() <= 1e-9
            && curve.windows(2).all(|w| w[1].1 >= w[0].1);
        if !ok {
            return Err("a day curve runs from phase 0 to 1 and its time of day rises by exactly 1 (non-decreasing)".into());
        }
        Ok(Some(DayCycle {
            period_s,
            step,
            curve,
            last: None,
            notes: 0,
            pins,
            pins_sent: false,
        }))
    }

    /// `curve_at`: phase 0..1 -> unwrapped time of day
    fn curve_at(&self, phase: f64) -> f64 {
        for w in self.curve.windows(2) {
            let ((p0, t0), (p1, t1)) = (w[0], w[1]);
            if p0 <= phase && phase <= p1 {
                return if p1 == p0 {
                    t0
                } else {
                    t0 + (t1 - t0) * (phase - p0) / (p1 - p0)
                };
            }
        }
        self.curve[self.curve.len() - 1].1
    }

    fn steps(&self) -> i64 {
        ((1.0 / self.step).round() as i64).max(1)
    }

    /// `day_value`: the quantised time of day at a wall time (seconds), in [0, 1)
    pub fn value(&self, wall_s: f64) -> f32 {
        let phase = wall_s.rem_euclid(self.period_s) / self.period_s;
        let v = self.curve_at(phase);
        let n = ((v / self.step).round_ties_even() as i64).rem_euclid(self.steps());
        ((n as f64 * self.step) * 10_000.0).round() as f32 / 10_000.0
    }

    /// The wall time (s) after `wall_s` at which the quantised value next changes: the curve crossing the next half step.
    pub fn next_change(&self, wall_s: f64) -> f64 {
        let cycle0 = (wall_s / self.period_s).floor() * self.period_s;
        let phase = (wall_s - cycle0) / self.period_s;
        let v = self.curve_at(phase);
        let boundary = ((v / self.step).round_ties_even() + 0.5) * self.step;
        for w in self.curve.windows(2) {
            let ((p0, t0), (p1, t1)) = (w[0], w[1]);
            if p1 < phase || t1 <= t0 || t1 < boundary {
                continue;
            }
            let p = (p0 + (boundary - t0) * (p1 - p0) / (t1 - t0)).max(phase);
            return cycle0 + p * self.period_s;
        }
        cycle0 + self.period_s
    }
}

impl Feature for DayCycle {
    fn name(&self) -> &'static str {
        "day_cycle"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } | InstanceEvent::Spawned { .. } => {}
            InstanceEvent::Timer { key } if *key == TIMER => {}
            _ => return,
        }
        if !self.pins_sent {
            self.pins_sent = true;
            if !self.pins.is_empty() {
                api.set_time_of_day_pins(self.pins.clone());
                api.log(
                    LogNote::new("day_extra")
                        .l("pin_bubbles", self.pins.iter().map(|b| *b as i64).collect())
                        .s("why", "pin_bubble"),
                );
            }
        }
        let wall_ms = api.view().wall_ms();
        let wall_s = wall_ms as f64 / 1000.0;
        let value = self.value(wall_s);
        // an admin's override (sandbox time) wins while it stands
        let current = api.view().time_of_day_override();
        let overridden = current.is_some() && current != self.last;
        if !overridden && self.last != Some(value) {
            self.last = Some(value);
            api.set_time_of_day(Some(value));
            if self.notes < 40 {
                self.notes += 1;
                api.log(LogNote::new("cosmo_day").s("time_of_day", format!("{value}")));
            }
        }
        let next_ms = (self.next_change(wall_s) * 1000.0).ceil() as i64 + 1;
        let at = api.now() as i64 + (next_ms - wall_ms).max(1);
        api.schedule_at(TIMER, at as Millis);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cycle(step: f64) -> DayCycle {
        let s = json!({"xdr_cosmo": {"features": ["day_cycle"], "day_cycle": {"enabled": true, "period_s": 2400.0, "step": step,
            "curve": [[0.0, 0.88], [0.2, 1.08], [0.3, 1.18], [0.9, 1.78], [1.0, 1.88]]}}});
        DayCycle::from_settings(s.as_object().unwrap(), "cosmo_patrols_1")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn values_and_next_change() {
        let c = cycle(0.01);
        assert_eq!(c.value(0.0), 0.88);
        // phase 0.5 -> 1.38 -> 0.38
        assert_eq!(c.value(1200.0), 0.38);
        // the value changes exactly at the next change, not before
        let mut t = 100.0;
        for _ in 0..50 {
            let n = c.next_change(t);
            assert!(n > t);
            assert_eq!(
                c.value((n - 0.01).max(t)),
                c.value(t),
                "no change before {n}"
            );
            assert_ne!(c.value(n + 0.001), c.value(t), "a change at {n}");
            t = n + 0.001;
        }
        // REL2's step 0.0005: one change every 1.2 s on a slope-1 segment
        let c = cycle(0.0005);
        let n = c.next_change(600.0);
        assert!(n - 600.0 <= 1.21, "{}", n - 600.0);
        assert!(DayCycle::from_settings(
            json!({"xdr_cosmo": {"features": []}}).as_object().unwrap(),
            "cosmo_patrols_1"
        )
        .unwrap()
        .is_none());
        assert!(DayCycle::from_settings(
            json!({"xdr_cosmo": {"features": ["day_cycle"], "day_cycle": {}}})
                .as_object()
                .unwrap(),
            "venus_raid_1"
        )
        .unwrap()
        .is_none());
    }
}
