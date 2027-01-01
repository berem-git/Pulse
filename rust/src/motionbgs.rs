//! Free films from motionbgs.com. The site has nothing for programs: its ordinary pages are read, one for each press of a button,
//! and one for each film of a list while the user hides some kinds: only the page of a film names them.
use crate::feeds::{escape, get};
use crate::shared::Res;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

const SITE: &str = "https://motionbgs.com";
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Film {
    pub page: String, // its path on the site
    pub title: String,
    pub picture: String,
    pub preview: String, // where the page plays it from; empty: it is found by the picture
}

/// The path of the first page: the newest films or what is found by the words.
pub fn first(words: &str) -> String {
    if words.trim().is_empty() { "/".into() } else { format!("/search?q={}", escape(words.trim())) }
}

/// The films on a page of the site and the path of the page after it.
pub fn list(path: &str) -> Res<(Vec<Film>, Option<String>)> {
    Ok(parse(&page(path)?))
}

/// One list of several pages: a film of each in turn, every film once. The pages after them have a space between their paths.
pub fn mix(pages: Vec<(Vec<Film>, Option<String>)>) -> (Vec<Film>, Option<String>) {
    let mut films: Vec<Film> = vec![];
    for i in 0..pages.iter().map(|(films, _)| films.len()).max().unwrap_or(0) {
        for film in pages.iter().filter_map(|(films, _)| films.get(i)) {
            if !films.iter().any(|known| known.page == film.page) {
                films.push(film.clone());
            }
        }
    }
    let next: Vec<_> = pages.into_iter().filter_map(|(_, next)| next).collect();
    (films, (!next.is_empty()).then(|| next.join(" ")))
}

/// The page comes from the window of Pulse: nothing but a path on this site.
fn address(path: &str) -> Res<String> {
    if path.starts_with('/') && path.bytes().all(|c| c.is_ascii_graphic()) { Ok(format!("{SITE}{path}")) } else { Err("Неизвестный адрес каталога.".into()) }
}

fn page(path: &str) -> Res<String> {
    let url = address(path)?;
    const LIMIT: usize = 8 << 20;
    let mut body = vec![];
    get(&url, "", TIMEOUT, |part, _| {
        body.extend_from_slice(part);
        body.len() <= LIMIT
    }).map_err(|status| failure(&url, status))?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn failure(url: &str, status: u32) -> String {
    let site = url.split('/').nth(2).unwrap_or_default().trim_start_matches("www.");
    if status == 0 { format!("Нет связи с {site}. Проверьте интернет.") } else { format!("{site} ответил ошибкой {status}. Попробуйте позже.") }
}

/// The value of an attribute, with quotes or without.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let value = tag.split_once(&format!(" {name}="))?.1;
    match value.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => value.split([' ', '>']).next(),
    }
}

fn plain(text: &str) -> String {
    [("&quot;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")].iter().fold(text.to_string(), |text, (from, to)| text.replace(from, to))
}

fn parse(html: &str) -> (Vec<Film>, Option<String>) {
    let (mut films, mut last, mut next) = (vec![], 1, None);
    for link in html.split("<a ").skip(1) {
        let link = format!(" {}", link.split("</a>").next().unwrap_or_default());
        let Some(path) = attribute(&link, "href").filter(|path| path.starts_with('/')) else { continue };
        let title = attribute(&link, "title").and_then(|title| title.strip_suffix(" live wallpaper"));
        if let (Some(title), Some(picture)) = (title, attribute(&link, "src").filter(|picture| picture.starts_with('/'))) {
            let film = Film { page: path.into(), title: plain(title), picture: format!("{SITE}{picture}"), preview: String::new() };
            if !films.contains(&film) {
                films.push(film);
            }
        } else if let Some(number) = path.trim_end_matches('/').rsplit('/').next().and_then(|number| number.parse::<u32>().ok()) {
            // The only numbered links are the pages: the next one is the highest, unless this is the last page.
            if number > last {
                (last, next) = (number, Some(path.to_string()));
            }
        }
    }
    (films, next)
}

/// The sections of the site a film belongs to: "anime", "cat"…
pub fn tags(path: &str) -> Res<Vec<String>> {
    own_tags(&page(path)?).ok_or("На странице нет меток.".into())
}

/// The page links to every section there is, the ones of the film are in a list of their own.
fn own_tags(html: &str) -> Option<Vec<String>> {
    let list = html.split_once("class=\"subtags")?.1.split("</ul>").next()?;
    Some(list.split("<a ").skip(1).filter_map(|link| Some(attribute(&format!(" {link}"), "href")?.strip_prefix("/tag:")?.trim_end_matches('/').to_string())).collect())
}

/// Where the film itself is: in 4K (`sharp`) or in HD, when there is such a one.
fn film(html: &str, sharp: bool) -> Option<&str> {
    let links: Vec<_> = html.split(" href=").skip(1).filter_map(|rest| rest.trim_start_matches('"').split(['"', ' ', '>']).next()).filter(|path| path.starts_with("/dl/")).collect();
    links.iter().find(|path| path.starts_with(if sharp { "/dl/4k/" } else { "/dl/hd/" })).or(links.first()).copied()
}

/// Downloads the film of a page. The file gets its name only when it is whole.
pub fn save(path: &str, sharp: bool, file: &Path, progress: &dyn Fn(u64, u64), stopped: &dyn Fn() -> bool) -> Res<()> {
    let html = page(path)?;
    let url = address(film(&html, sharp).ok_or("На странице нет ссылки на видео. Попробуйте другое.")?)?;
    keep(&url, file, progress, stopped)
}

pub(crate) fn keep(url: &str, file: &Path, progress: &dyn Fn(u64, u64), stopped: &dyn Fn() -> bool) -> Res<()> {
    let part = file.with_extension("part");
    let done = fetch(url, &part, progress, stopped).and_then(|()| fs::rename(&part, file).map_err(|e| e.to_string()));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

pub const STOPPED: &str = "Загрузка остановлена";

fn fetch(url: &str, part: &Path, progress: &dyn Fn(u64, u64), stopped: &dyn Fn() -> bool) -> Res<()> {
    let mut file = File::create(part).map_err(|e| format!("Не удалось записать в папку Pulse: {e}"))?;
    let (mut start, mut done, mut shown, mut error) = (vec![], 0, Instant::now(), None);
    let answer = get(url, "", TIMEOUT, |bytes, total| {
        if stopped() {
            error = Some(STOPPED.to_string());
        } else if let Err(e) = file.write_all(bytes) {
            error = Some(format!("Не удалось записать файл: {e}"));
        }
        if start.len() < 12 {
            start.extend_from_slice(&bytes[..bytes.len().min(12)]);
        }
        done += bytes.len() as u64;
        if shown.elapsed() > Duration::from_millis(250) {
            shown = Instant::now();
            progress(done, total);
        }
        error.is_none()
    });
    if let Some(error) = error {
        return Err(error);
    }
    answer.map_err(|status| failure(url, status))?;
    if start.get(4..8) != Some(b"ftyp") {
        return Err("Сайт вместо видео прислал другой файл. Попробуйте позже.".into());
    }
    file.sync_all().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<a href=/tag:dota-2/>Dota</a><a href="https://other.com/5/">x</a><div class=tmb><a title="Tom &amp; Jerry&#39;s Rain live wallpaper" href=/tom-rain> <figure><picture>
        <source srcset=/i/c/364x205/media/9/tom.jpg.webp type=image/webp><img alt="tom" src=/i/c/364x205/media/9/tom.jpg width=364></picture></figure></a>
        <a title="Tom &amp; Jerry&#39;s Rain live wallpaper" href=/tom-rain><img src=/i/c/364x205/media/9/tom.jpg></a><a title="About us" href=/about>About</a>"#;

    #[test]
    fn films_of_a_page() {
        let (films, next) = parse(PAGE);
        assert_eq!(films, [Film { page: "/tom-rain".into(), title: "Tom & Jerry's Rain".into(), picture: "https://motionbgs.com/i/c/364x205/media/9/tom.jpg".into(), preview: String::new() }]);
        assert_eq!(next, None);
        assert_eq!(parse(&format!("{PAGE}<a href=/tag:rain/1/>1</a><a href=/tag:rain/2/ rel=next>2</a>")).1.as_deref(), Some("/tag:rain/2/"));
        assert_eq!(parse("<p>nothing").0, []);
        assert_eq!((first(" "), first("ночь & rain")), ("/".into(), "/search?q=%D0%BD%D0%BE%D1%87%D1%8C%20%26%20rain".into()));
    }

    #[test]
    fn several_sections_in_one_list() {
        let page = |names: &str, next: Option<&str>| (names.chars().map(|name| Film { page: name.into(), title: String::new(), picture: String::new(), preview: String::new() }).collect(), next.map(String::from));
        let mixed = |pages| { let (films, next) = mix(pages); (films.into_iter().map(|film| film.page).collect::<String>(), next) };
        assert_eq!(mixed(vec![page("abcd", Some("/tag:cat/2/")), page("xb", None), page("y", Some("/tag:dog/2/"))]), ("axybcd".into(), Some("/tag:cat/2/ /tag:dog/2/".into())));
        assert_eq!(mixed(vec![page("ab", None)]), ("ab".into(), None));
        assert_eq!(mixed(vec![]), (String::new(), None));
    }

    #[test]
    fn the_right_film_of_its_own_site() {
        let both = "<a href=/dl/4k/7 rel=nofollow><a href=/dl/hd/7 rel=nofollow>";
        assert_eq!((film(both, true), film(both, false)), (Some("/dl/4k/7"), Some("/dl/hd/7")));
        assert_eq!(film(r#"<a class=x href="/dl/hd/7">"#, true), Some("/dl/hd/7"));
        assert_eq!(film("<a href=/dl/4k/7>", false), Some("/dl/4k/7"));
        assert_eq!(film("<a href=/about>", true), None);
        assert!(address("//evil.com/x").is_ok_and(|url| url.starts_with("https://motionbgs.com//")));
        for bad in ["https://evil.com/", ".evil.com/", "/a b", "/a\r\nb", ""] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_tags_of_the_film() {
        let html = r#"<a href=/tag:cat/>Cat</a><ul class="subtags mb-8"><li><a href=/tag:games/> <img></a></li><li><a class=x href="/tag:anime/">Anime</a></li></ul><a href=/tag:car/>Car</a>"#;
        assert_eq!(own_tags(html).unwrap(), ["games", "anime"]);
        assert_eq!(own_tags("<a href=/tag:cat/>Cat</a>"), None);
    }

    /// cargo test --lib motionbgs -- --ignored
    #[test]
    #[ignore = "asks motionbgs.com"]
    fn the_site_still_answers() {
        let (films, next) = list(&first("")).unwrap();
        assert!(films.len() > 20, "{films:?}");
        let (more, after) = list(&next.unwrap()).unwrap();
        assert!(more.len() > 20 && more[0] != films[0] && after.is_some());
        let (found, next) = list(&first("rain")).unwrap();
        assert!(found.len() > 20 && next.is_some_and(|next| list(&next).is_ok_and(|(more, _)| more[0] != found[0])));
        assert_eq!(list(&first("zzqqxx")).unwrap(), (vec![], None));
        let (cats, next) = list("/tag:cat/").unwrap();
        assert!(cats.len() > 20 && next.as_deref() == Some("/tag:cat/2/"));
        assert!(tags(&cats[0].page).unwrap().contains(&"cat".to_string()));
        let html = page(&films[0].page).unwrap();
        assert!(film(&html, true).is_some_and(|url| url.starts_with("/dl/4k/")) && film(&html, false).is_some_and(|url| url.starts_with("/dl/hd/")));
        // Stopped after the first part: the file is not left behind.
        let file = std::env::temp_dir().join(format!("pulse-film-{}.mp4", std::process::id()));
        let asked = std::cell::Cell::new(0);
        let stop = || { asked.set(asked.get() + 1); asked.get() > 3 };
        assert_eq!(save(&films[0].page, true, &file, &|_, _| {}, &stop), Err(STOPPED.into()));
        assert!(!file.exists() && !file.with_extension("part").exists());
    }
}
