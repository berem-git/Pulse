//! Warnings near the clock: the pump or a fan stood still, the processor or the graphics card is too hot, Windows logged a hardware error.
//! Only readings that are taken anyway: nothing is read for a warning.
use crate::fans::{Fan, SPINNING};
use std::collections::HashMap;

const HOLD: u8 = 5; // passes in a row (10 s): one odd reading, or a fan that is just starting, is no alarm
const QUIET: i64 = 600_000; // ms before the same warning comes again
const CPU_HOT: f32 = 95.0;
const CARD_HOT: f32 = 85.0;
const COOLED: f32 = 10.0; // so far below the limit the heat is over
const DRIVEN: f32 = 30.0; // % from which any fan turns; below it a fan may stand by its curve

#[derive(Default)]
struct Alarm {
    held: u8,
    told: bool,
    last: Option<i64>,
    spun: bool, // a fan: seen turning, so its header is not an empty one
}

impl Alarm {
    /// True once for a trouble that lasts. `trouble`: None when the reading cannot tell.
    fn rings(&mut self, now: i64, trouble: Option<bool>) -> bool {
        match trouble {
            Some(true) => self.held = self.held.saturating_add(1),
            Some(false) => (self.held, self.told) = (0, false),
            None => self.held = 0,
        }
        let rings = self.held >= HOLD && !self.told && self.last.is_none_or(|last| now - last >= QUIET);
        if rings {
            (self.told, self.last) = (true, Some(now));
        }
        rings
    }

    /// The temperature to tell: at the limit for a while. Between the limit and `COOLED` below it, it is still the same heat.
    fn hot(&mut self, now: i64, degrees: Option<f32>, limit: f32) -> Option<f32> {
        let degrees = degrees.filter(|t| t.is_finite());
        let rings = self.rings(now, degrees.and_then(|t| if t >= limit { Some(true) } else if t < limit - COOLED { Some(false) } else { None }));
        degrees.filter(|_| rings)
    }
}

#[derive(Default)]
pub struct Alerts {
    fans: HashMap<String, Alarm>,
    cpu: Alarm,
    card: Alarm,
    counted: u32, // hardware errors already told, and when
    counted_at: Option<i64>,
}

impl Alerts {
    /// One pass of the fan loop, `now` in ms: the warnings to show. `fans` is empty while the fan check runs them down on purpose.
    pub fn pass(&mut self, now: i64, fans: &[Fan], cpu: Option<f32>, card: Option<f32>, errors: Option<u32>) -> Vec<String> {
        let mut told = vec![];
        for fan in fans {
            let alarm = self.fans.entry(fan.id.clone()).or_default();
            let duty = fan.duty.unwrap_or(0.0);
            let stands = fan.rpm.filter(|rpm| rpm.is_finite()).map(|rpm| {
                alarm.spun |= rpm >= SPINNING;
                alarm.spun && rpm < SPINNING && (fan.pump || duty >= DRIVEN)
            });
            if alarm.rings(now, stands) {
                told.push(if fan.pump {
                    format!("Помпа остановилась: {}. Процессор быстро перегреется, проверьте водянку.", fan.name)
                } else {
                    format!("Кулер остановился: {}, хотя ему задано {duty:.0} %.", fan.name)
                });
            }
        }
        if let Some(t) = self.cpu.hot(now, cpu, CPU_HOT) {
            told.push(format!("Процессор нагрелся до {t:.0} °C."));
        }
        if let Some(t) = self.card.hot(now, card, CARD_HOT) {
            told.push(format!("Видеокарта нагрелась до {t:.0} °C."));
        }
        // No waiting here: an error is in the log or it is not. A storm of corrected ones is told once in a while.
        if let Some(count) = errors.filter(|&count| count > self.counted) && self.counted_at.is_none_or(|last| now - last >= QUIET) {
            (self.counted, self.counted_at) = (count, Some(now));
            told.push(format!("Windows записала ошибки железа (WHEA): {count} с её запуска. Частая причина — нестабильный разгон или андервольт."));
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fan(name: &str, rpm: f32, duty: f32) -> Fan {
        Fan { id: name.into(), name: name.into(), rpm: Some(rpm), duty: Some(duty), curve_mode: false, sensor: String::new(), curve: String::new(), error: None, pump: name == "Pump" }
    }

    /// So many passes two seconds apart with the same readings: what they told.
    fn passes(alerts: &mut Alerts, from: i64, count: i64, fans: &[Fan], cpu: f32, card: Option<f32>, errors: u32) -> Vec<String> {
        (0..count).flat_map(|i| alerts.pass(from + i * 2000, fans, Some(cpu), card, Some(errors))).collect()
    }

    #[test]
    fn a_pump_that_stood_still_is_told_once() {
        let mut alerts = Alerts::default();
        assert!(passes(&mut alerts, 0, 10, &[fan("Pump", 2800.0, 100.0)], 50.0, None, 0).is_empty());
        assert!(passes(&mut alerts, 20_000, 4, &[fan("Pump", 0.0, 100.0)], 50.0, None, 0).is_empty()); // not yet: it may be one odd reading
        let told = passes(&mut alerts, 28_000, 20, &[fan("Pump", 0.0, 100.0)], 50.0, None, 0);
        assert!(told.len() == 1 && told[0].contains("Помпа"), "{told:?}");
    }

    #[test]
    fn a_fan_is_told_only_when_it_is_driven_and_was_seen_turning() {
        let mut alerts = Alerts::default();
        // An empty header, and a fan its curve has stopped.
        assert!(passes(&mut alerts, 0, 10, &[fan("Empty", 0.0, 60.0), fan("Case", 900.0, 40.0)], 50.0, None, 0).is_empty());
        assert!(passes(&mut alerts, 20_000, 10, &[fan("Empty", 0.0, 60.0), fan("Case", 0.0, 0.0)], 50.0, None, 0).is_empty());
        let told = passes(&mut alerts, 40_000, 10, &[fan("Empty", 0.0, 60.0), fan("Case", 0.0, 40.0)], 50.0, None, 0);
        assert!(told.len() == 1 && told[0].contains("Case") && told[0].contains("40 %"), "{told:?}");
        // It turns again and stops again within ten minutes: the same warning waits.
        assert!(passes(&mut alerts, 60_000, 10, &[fan("Case", 900.0, 40.0)], 50.0, None, 0).is_empty());
        assert!(passes(&mut alerts, 80_000, 10, &[fan("Case", 0.0, 40.0)], 50.0, None, 0).is_empty());
        assert_eq!(passes(&mut alerts, 40_000 + QUIET, 10, &[fan("Case", 0.0, 40.0)], 50.0, None, 0).len(), 1);
    }

    #[test]
    fn heat_is_told_when_it_lasts_and_again_only_after_cooling() {
        let mut alerts = Alerts::default();
        assert!(passes(&mut alerts, 0, 4, &[], 97.0, Some(70.0), 0).is_empty());
        assert!(passes(&mut alerts, 8000, 1, &[], 80.0, Some(70.0), 0).is_empty()); // a spike
        let told = passes(&mut alerts, 10_000, 30, &[], 97.0, Some(86.0), 0);
        assert!(told.len() == 2 && told[0].contains("Процессор") && told[0].contains("97 °C") && told[1].contains("Видеокарта"), "{told:?}");
        // Hot, a little cooler, hot again: still the same heat.
        assert!(passes(&mut alerts, QUIET * 2, 10, &[], 90.0, None, 0).is_empty());
        assert!(passes(&mut alerts, QUIET * 2 + 20_000, 10, &[], 97.0, None, 0).is_empty());
        assert!(passes(&mut alerts, QUIET * 2 + 40_000, 10, &[], 60.0, None, 0).is_empty());
        assert_eq!(passes(&mut alerts, QUIET * 2 + 60_000, 10, &[], 97.0, None, 0).len(), 1);
    }

    #[test]
    fn hardware_errors_are_told_at_once_but_not_every_pass() {
        let mut alerts = Alerts::default();
        assert!(passes(&mut alerts, 0, 5, &[], 50.0, None, 0).is_empty());
        let told = passes(&mut alerts, 10_000, 1, &[], 50.0, None, 3);
        assert!(told.len() == 1 && told[0].contains("WHEA") && told[0].contains('3'), "{told:?}");
        // A storm of corrected errors: the next word comes ten minutes later, with the new count.
        assert!((1..100).all(|i| passes(&mut alerts, 10_000 + i * 2000, 1, &[], 50.0, None, 3 + i as u32).is_empty()));
        let told = passes(&mut alerts, 10_000 + QUIET, 1, &[], 50.0, None, 500);
        assert!(told.len() == 1 && told[0].contains("500"), "{told:?}");
        assert!(alerts.pass(QUIET * 3, &[], Some(50.0), None, None).is_empty()); // the log does not answer
    }
}
