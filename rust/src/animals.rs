//! The animals of the weather landscapes: who is there and where each of them is now.
//! `panel.rs` draws them on the AIO screen, `studio.js` does the same in the examples.
use serde::Serialize;

// Rows of animals-*.png.
const BEAR: usize = 0;
const PENGUIN: usize = 1;
const FOX: usize = 2;
const DEER: usize = 3;
const OWL: usize = 4;
const GULL: usize = 5;
const DUCK: usize = 6;
const DUCKLING: usize = 7;
/// Pixels that one round of the 12 frames takes an animal forward. For the walkers this is what their feet do, so they do not slide.
const STEPS: [f64; 8] = [19.6, 9.8, 18.1, 18.1, 45., 50., 20., 20.];
/// The way across the picture, from behind one edge to behind the other.
const WAY: f64 = 480.;

#[derive(Serialize)]
pub struct Animal {
    pub row: usize,
    x: f64,     // the middle of its way
    pub y: f64,     // the ground or the water under it
    pub size: f64,
    speed: f64, // pixels a second
    span: f64,  // how far it goes from `x` to both sides, 0 = across the whole picture
    late: f64,  // seconds behind the first of its group
    step: f64,
}

fn animal(row: usize, [x, y]: [f64; 2], size: f64, speed: f64, span: f64, late: f64) -> Animal {
    Animal { row, x, y, size, speed, span, late, step: STEPS[row] * size }
}

/// Who crosses the frozen lake. `y`, `k`: near and big or far and small.
fn on_ice(group: i32, y: f64, k: f64) -> Vec<Animal> {
    let walk = |row, size: f64, speed: f64, late| animal(row, [160., y], size * k, speed * k, 0., late);
    match group % 4 {
        0 => vec![walk(BEAR, 0.55, 13., 4.2), walk(BEAR, 1., 13., 0.)], // with a cub
        1 => [7.8, 5.2, 2.6, 0.].map(|late| walk(PENGUIN, 0.8, 9., late)).into(),
        2 => vec![walk(FOX, 0.85, 22., 0.)],
        _ => vec![walk(DEER, 0.72, 15., 3.6), walk(DEER, 1., 15., 0.)],
    }
}

/// The animals of a landscape (`screen::weather_index`), the far ones first.
pub fn animals(index: i32, ice: bool) -> Vec<Animal> {
    let (weather, hour) = (index / 4, index % 4);
    let (storm, snow, night) = (weather == 3, weather == 4, hour == 3);
    let mut all = vec![];
    if matches!(weather, 0 | 1 | 5) {
        if night {
            all.push(animal(OWL, [160., 100.], 0.9, 24., 0., 0.));
        } else if weather != 5 && !ice {
            all.extend([(64., 0.), (82., 1.8), (56., 3.2)].map(|(y, late)| animal(GULL, [160., y], 0.7, 24., 0., late)));
        }
    }
    if ice {
        // The bears are the near ones on a clear day.
        let group = weather + hour + 3;
        all.extend(on_ice(group + 2, 180., 0.7));
        all.extend(on_ice(group, 229., 1.35));
        return all;
    }
    // On the banks: the left one is for the fox, the right one for the deer.
    if storm || snow || hour >= 2 {
        all.push(animal(FOX, [42., 203.], 0.75, 9., 18., 0.));
    }
    if storm || snow || hour == 0 {
        all.push(animal(DEER, [288., 224.], 0.9, 7., 12., 0.));
    }
    if !storm && !night {
        all.extend([(190., 8.), (193., 6.), (196., 4.)].map(|(y, late)| animal(DUCKLING, [178., y], 0.5, 10., 42., late)));
        all.push(animal(DUCK, [178., 203.], 1., 10., 42., 0.));
    }
    all
}

impl Animal {
    /// Its middle, where it looks (1 = right, -1 = left, between them it turns) and the frame.
    pub fn place(&self, t: f64) -> (f64, f64, i32) {
        let t = t - self.late;
        let (x, way, look) = if self.span > 0. {
            let (sin, cos) = (t * self.speed / self.span).sin_cos();
            (self.x + self.span * sin, self.span * sin * cos.signum(), (cos * 5.).clamp(-1., 1.))
        } else {
            let (lap, way) = ((t * self.speed / WAY).floor(), (t * self.speed).rem_euclid(WAY));
            let look = if lap.rem_euclid(2.) < 1. { 1. } else { -1. }; // there, then back
            (self.x + look * (way - WAY / 2.), way, look)
        };
        (x, look, ((way / self.step).rem_euclid(1.) * 12.) as i32 % 12)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_landscape_has_animals_that_keep_to_their_place() {
        for (index, ice) in (0..24).flat_map(|i| [(i, false), (i, true)]) {
            let all = animals(index, ice);
            let moments = || (0..3000).map(|i| 50_000. + i as f64 * 0.08);
            let seen = |t: f64| all.iter().any(|a| (0. ..320.).contains(&a.place(t).0));
            assert!(moments().filter(|&t| seen(t)).count() > 2400, "{index} {ice}: mostly there is someone to see");
            for a in &all {
                assert!(!matches!(a.row, BEAR | PENGUIN) || ice, "they need ice");
                assert!(!matches!(a.row, DUCK | DUCKLING) || !ice, "they need water");
                for (x, look, frame) in moments().map(|t| a.place(t)) {
                    assert!((0..12).contains(&frame) && look.abs() <= 1.);
                    assert!(!matches!(a.row, DUCK | DUCKLING) || (130. ..230.).contains(&x), "a duck stays in the water");
                }
            }
        }
    }

    #[test]
    fn a_bear_crosses_the_ice_on_a_clear_winter_day() {
        assert!(animals(1, true).iter().any(|a| a.row == BEAR && a.size > 1.));
    }

    #[test]
    fn a_walker_goes_one_step_in_a_round_and_comes_back() {
        let bear = animal(BEAR, [160., 200.], 1., 13., 0., 0.);
        let round = STEPS[BEAR] / 13.;
        let (from, to) = (bear.place(15.), bear.place(15. + round));
        assert!((to.0 - from.0 - STEPS[BEAR]).abs() < 1e-9 && from.1 == 1. && (from.2 - to.2).abs() <= 1);
        let back = (bear.place(50.), bear.place(51.));
        assert!(back.0.1 == -1. && back.1.0 < back.0.0, "it looks where it goes");
    }
}
