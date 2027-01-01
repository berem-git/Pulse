//! The films Thermalright keeps for its screens, for the catalogue of the AIO. The addresses and numbers are the ones trcc-linux names.
use crate::feeds::PLAIN;
use crate::motionbgs::{Film, keep};
use crate::shared::Res;
use std::path::Path;

/// The letter on the server, a name and how many there are. The group "y" is left out: plain colours without movement.
const GROUPS: [(&str, &str, usize); 5] = [("a", "Технологии", 82), ("b", "Прибор", 25), ("c", "Неон", 72), ("d", "Космос и природа", 55), ("e", "Светлая", 54)];
const AT_ONCE: usize = 12;

/// The films of the groups (their letters: "ac"), or of all, from the number `from`. Several groups take turns. They are on this PC only after `save`.
pub fn list(groups: &str, from: usize, (width, height): (u64, u64)) -> (Vec<Film>, Option<String>) {
    let mut all: Vec<_> = GROUPS.iter().filter(|(letter, ..)| groups.is_empty() || groups.contains(letter))
        .flat_map(|(letter, name, count)| (1..=*count).map(move |i| (i, format!("{letter}{i:03}"), format!("{name} {i}")))).collect();
    if groups.len() > 1 {
        all.sort_by_key(|(i, ..)| *i);
    }
    let films = all.iter().skip(from).take(AT_ONCE).map(|(_, id, title)| Film {
        page: format!("theme-{id}"), title: title.clone(), picture: String::new(), preview: format!("https://lcd.local/themes/{width}x{height}/{id}.mp4"),
    }).collect();
    let next = from + AT_ONCE;
    (films, (next < all.len()).then(|| next.to_string()))
}

/// `film`: one of `list`. The file gets the name its preview has.
pub fn save(film: &Film, (width, height): (u64, u64), folder: &Path, stopped: &dyn Fn() -> bool) -> Res<()> {
    let name = film.preview.rsplit('/').next().unwrap_or_default();
    let file = folder.join(format!("{width}x{height}")).join(name);
    if file.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(file.parent().unwrap_or(folder)).map_err(|e| e.to_string())?;
    keep(&format!("{PLAIN}tr/bj{width}{height}/{name}"), &file, &|_, _| {}, stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_once() {
        let (mut seen, mut from) = (vec![], Some("0".to_string()));
        while let Some(at) = from {
            let (films, next) = list("", at.parse().unwrap(), (320, 240));
            seen.extend(films.into_iter().map(|film| film.page));
            from = next;
        }
        assert_eq!((seen.len(), seen[0].as_str(), seen[287].as_str()), (288, "theme-a001", "theme-e054"));
        seen.dedup();
        assert_eq!(seen.len(), 288);
        let (last, next) = list("b", 24, (480, 480));
        assert_eq!((last.len(), last[0].title.as_str(), last[0].preview.as_str(), next), (1, "Прибор 25", "https://lcd.local/themes/480x480/b025.mp4", None));
        assert_eq!(list("zz", 0, (320, 240)), (vec![], None));
        let (both, next) = list("cb", 48, (320, 240));
        assert_eq!((both[0].page.as_str(), both[1].page.as_str(), both[2].page.as_str(), both[3].page.as_str(), next.as_deref()), ("theme-b025", "theme-c025", "theme-c026", "theme-c027", Some("60")));
    }

    /// cargo test --lib themes -- --ignored
    #[test]
    #[ignore = "asks the server of Thermalright"]
    fn the_server_still_answers() {
        let folder = std::env::temp_dir().join(format!("pulse-themes-{}", std::process::id()));
        let (films, _) = list("e", 0, (320, 240));
        save(&films[3], (320, 240), &folder, &|| false).unwrap();
        assert!(std::fs::metadata(folder.join("320x240").join("e004.mp4")).unwrap().len() > 100_000);
        assert!(save(&films[3], (1, 1), &folder, &|| false).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
