//! Draws the 320x240 picture of the AIO screen: a landscape, a scene or a frame of a file, with the widgets over it.
use crate::animals::{Animal, animals};
use crate::gdi::gdi_start;
use crate::screen::{Folders, Layout, Shot, Widget};
use crate::shared::{Moment, PanelData, Res, Sky, clock, date, day_ms};
use std::collections::HashMap;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::result::Result::Ok; // not the status of GDI+
use std::sync::{Arc, Mutex, PoisonError};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{HBITMAP, HPALETTE};
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::Com::{STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, HSTRING, w};

const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;
const JPEG: GUID = GUID::from_u128(0x557cf401_1a04_11d3_9a73_0000f81ef32e);
const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
const QUALITY: GUID = GUID::from_u128(0x1d5be4b5_fa4a_452d_9cdd_5db35105e7eb);
const RGB24: i32 = 0x21808;
const ARGB32: i32 = 0x26200A;
const PREMULTIPLIED32: i32 = 0xE200B;
const WHITE: u32 = 0xFFFFFF; // with alpha 0: transparent, as in System.Drawing

const WEEKDAYS: [&str; 7] = ["вс", "пн", "вт", "ср", "чт", "пт", "сб"];
const MONTHS: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];

/// Each struct owns one GDI+ object.
macro_rules! owners {
    ($($name:ident $kind:ident $free:ident;)*) => { $(
        pub(crate) struct $name(pub(crate) *mut $kind);
        impl Drop for $name {
            fn drop(&mut self) {
                unsafe { $free(self.0.cast()) };
            }
        }
    )* };
}
owners! {
    Bitmap GpImage GdipDisposeImage;
    Graphics GpGraphics GdipDeleteGraphics;
    Brush GpSolidFill GdipDeleteBrush;
    Gradient GpPathGradient GdipDeleteBrush;
    Pen GpPen GdipDeletePen;
    Family GpFontFamily GdipDeleteFontFamily;
    Font GpFont GdipDeleteFont;
    Format GpStringFormat GdipDeleteStringFormat;
    Outline GpPath GdipDeletePath;
    Attributes GpImageAttributes GdipDisposeImageAttributes;
}
// Any thread may use a picture, one at a time.
unsafe impl Send for Bitmap {}

/// The texts of System.Drawing.
pub(crate) fn check(status: Status) -> Res<()> {
    match status.0 {
        0 => Ok(()),
        2 => Err("Parameter is not valid.".into()),
        3 => Err("Out of memory.".into()),
        _ => Err("A generic error occurred in GDI+.".into()),
    }
}

pub(crate) fn made<T>(create: impl FnOnce(*mut *mut T) -> Status) -> Res<*mut T> {
    let mut object = null_mut();
    check(create(&mut object))?;
    Ok(object)
}

pub(crate) fn argb(alpha: i32, rgb: u32) -> u32 {
    (alpha as u32) << 24 | rgb
}

impl Bitmap {
    fn new(width: i32, height: i32, format: i32) -> Res<Self> {
        gdi_start();
        Ok(Self(made(|b| unsafe { GdipCreateBitmapFromScan0(width, height, 0, format, None, b) })?.cast()))
    }

    /// Over the pixels of someone else, who must outlive it: transparent ones, as a layered window wants them. Null: its own.
    pub(crate) fn over(width: i32, height: i32, bits: *mut u8) -> Res<Self> {
        gdi_start();
        let bits = (!bits.is_null()).then_some(bits.cast_const());
        Ok(Self(made(|b| unsafe { GdipCreateBitmapFromScan0(width, height, width * 4, PREMULTIPLIED32, bits, b) })?.cast()))
    }

    pub(crate) fn of_windows(bitmap: HBITMAP) -> Res<Self> {
        gdi_start();
        Self::decoded(made(|b| unsafe { GdipCreateBitmapFromHBITMAP(bitmap, HPALETTE::default(), b) })?)
    }

    pub(crate) fn png(&self) -> Res<Vec<u8>> {
        self.saved(&PNG, null())
    }

    /// Validation decodes the picture once, else every drawing would.
    fn decoded(bitmap: *mut GpBitmap) -> Res<Self> {
        let bitmap = Self(bitmap.cast());
        check(unsafe { GdipImageForceValidation(bitmap.0) })?;
        Ok(bitmap)
    }

    fn open(file: &Path) -> Res<Self> {
        gdi_start();
        Self::decoded(made(|b| unsafe { GdipCreateBitmapFromFile(&HSTRING::from(file), b) })?)
    }

    fn read(bytes: &[u8]) -> Res<Self> {
        gdi_start();
        let stream = unsafe { SHCreateMemStream(Some(bytes)) }.ok_or("Out of memory.")?;
        Self::decoded(made(|b| unsafe { GdipCreateBitmapFromStream(&stream, b) })?)
    }

    fn size(&self) -> Res<(i32, i32)> {
        let (mut width, mut height) = (0, 0);
        check(unsafe { GdipGetImageWidth(self.0, &mut width) })?;
        check(unsafe { GdipGetImageHeight(self.0, &mut height) })?;
        Ok((width as i32, height as i32))
    }

    fn scaled(&self, width: i32, height: i32) -> Res<Self> {
        let copy = Self::new(width, height, ARGB32)?;
        let g = copy.graphics()?;
        g.clear(WHITE)?;
        g.image(self, 0., 0., width as f32, height as f32)?;
        Ok(copy)
    }

    fn copy(&self) -> Res<Self> {
        Ok(Self(made(|b| unsafe { GdipCloneImage(self.0, b) })?))
    }

    /// The result must go before the picture does.
    pub(crate) fn graphics(&self) -> Res<Graphics> {
        Ok(Graphics(made(|g| unsafe { GdipGetImageGraphicsContext(self.0, g) })?))
    }

    fn turn_over(&self) -> Res<()> {
        check(unsafe { GdipImageRotateFlip(self.0, Rotate180FlipNone) })
    }

    fn jpeg(&self, options: *const EncoderParameters) -> Res<Vec<u8>> {
        self.saved(&JPEG, options)
    }

    fn saved(&self, format: &GUID, options: *const EncoderParameters) -> Res<Vec<u8>> {
        let text = |e: windows::core::Error| e.message();
        unsafe {
            let stream = SHCreateMemStream(None).ok_or("Out of memory.")?;
            check(GdipSaveImageToStream(self.0, &stream, format, options))?;
            let mut length = 0;
            stream.Seek(0, STREAM_SEEK_END, Some(&mut length)).map_err(text)?;
            stream.Seek(0, STREAM_SEEK_SET, None).map_err(text)?;
            let mut bytes = vec![0; length as usize];
            stream.Read(bytes.as_mut_ptr().cast(), length as u32, None).ok().map_err(text)?;
            Ok(bytes)
        }
    }
}

impl Brush {
    pub(crate) fn new(color: u32) -> Res<Self> {
        Ok(Self(made(|b| unsafe { GdipCreateSolidFill(color, b) })?))
    }

    fn color(&self, color: u32) -> Res<()> {
        check(unsafe { GdipSetSolidFillColor(self.0, color) })
    }
}

impl Pen {
    pub(crate) fn new(color: u32, width: f32) -> Res<Self> {
        Ok(Self(made(|p| unsafe { GdipCreatePen1(color, width, UnitWorld, p) })?))
    }
}

impl Graphics {
    pub(crate) fn clear(&self, color: u32) -> Res<()> {
        check(unsafe { GdipGraphicsClear(self.0, color) })
    }

    /// Nothing is drawn outside of `place` until `unclip`.
    pub(crate) fn clip(&self, place: RECT) -> Res<()> {
        check(unsafe { GdipSetClipRectI(self.0, place.left, place.top, place.right - place.left, place.bottom - place.top, CombineModeReplace) })
    }

    pub(crate) fn unclip(&self) -> Res<()> {
        check(unsafe { GdipResetClip(self.0) })
    }

    fn sharp(&self) -> Res<()> {
        check(unsafe { GdipSetInterpolationMode(self.0, InterpolationModeHighQualityBicubic) })
    }

    pub(crate) fn text_hint(&self) -> Res<()> {
        check(unsafe { GdipSetTextRenderingHint(self.0, TextRenderingHintAntiAliasGridFit) })
    }

    fn unscaled(&self, image: &Bitmap) -> Res<()> {
        check(unsafe { GdipDrawImageI(self.0, image.0, 0, 0) })
    }

    fn image(&self, image: &Bitmap, x: f32, y: f32, width: f32, height: f32) -> Res<()> {
        check(unsafe { GdipDrawImageRect(self.0, image.0, x, y, width, height) })
    }

    /// `to`, `from`: x, y, width, height.
    fn part(&self, image: &Bitmap, to: [i32; 4], from: [i32; 4], attributes: *const GpImageAttributes) -> Res<()> {
        check(unsafe {
            GdipDrawImageRectRectI(self.0, image.0, to[0], to[1], to[2], to[3], from[0], from[1], from[2], from[3], UnitPixel, attributes, 0, null_mut())
        })
    }

    /// Each animal from its row of the sheet: cells of 128x96 for 64x48 pixels, the ground is 4 above the lower edge.
    fn animals(&self, sheet: &Bitmap, all: &[Animal], t: f64) -> Res<()> {
        check(unsafe { GdipSetInterpolationMode(self.0, InterpolationModeHighQualityBilinear) })?;
        for a in all {
            let (x, look, frame) = a.place(t);
            if look.abs() < 0.05 {
                continue; // in the middle of a turn
            }
            let (width, height) = ((64. * a.size * look) as f32, (48. * a.size) as f32); // a negative width turns it to the left
            let (left, top) = (x as f32 - width / 2., (a.y - 44. * a.size) as f32);
            let from = [frame as f32 * 128., a.row as f32 * 96.];
            check(unsafe { GdipDrawImageRectRect(self.0, sheet.0, left, top, width, height, from[0], from[1], 128., 96., UnitPixel, null(), 0, null_mut()) })?;
        }
        check(unsafe { GdipSetInterpolationMode(self.0, InterpolationModeDefault) })
    }

    /// The whole picture of the screen over this one.
    fn blend(&self, image: &Bitmap, alpha: f32) -> Res<()> {
        let attributes = Attributes(made(|a| unsafe { GdipCreateImageAttributes(a) })?);
        let mut matrix = ColorMatrix::default();
        for (i, value) in [1., 1., 1., alpha, 1.].into_iter().enumerate() {
            matrix.m[i * 6] = value;
        }
        check(unsafe { GdipSetImageAttributesColorMatrix(attributes.0, ColorAdjustTypeDefault, true, &matrix, null(), ColorMatrixFlagsDefault) })?;
        self.part(image, [0, 0, WIDTH, HEIGHT], [0, 0, WIDTH, HEIGHT], attributes.0)
    }

    pub(crate) fn rectangle(&self, brush: &Brush, x: f32, y: f32, width: f32, height: f32) -> Res<()> {
        check(unsafe { GdipFillRectangle(self.0, brush.0.cast(), x, y, width, height) })
    }

    fn ellipse(&self, brush: &Brush, x: f32, y: f32, width: f32, height: f32) -> Res<()> {
        check(unsafe { GdipFillEllipse(self.0, brush.0.cast(), x, y, width, height) })
    }
}

/// Turns a JPEG frame clockwise and fits it into width x height (black bars when 90/270 changes the aspect).
pub(crate) fn rotate(jpeg: &[u8], degrees: i32, width: i32, height: i32) -> Res<Vec<u8>> {
    let from = Bitmap::read(jpeg)?;
    let to = Bitmap::new(width, height, ARGB32)?;
    let g = to.graphics()?;
    g.clear(argb(255, 0))?;
    g.sharp()?;
    let (w, h) = (width as f32, height as f32);
    let (sw, sh) = from.size()?;
    let (sw, sh) = (sw as f32, sh as f32);
    let k = if degrees % 180 == 0 { (w / sw).min(h / sh) } else { (w / sh).min(h / sw) };
    check(unsafe { GdipTranslateWorldTransform(g.0, w / 2., h / 2., MatrixOrderPrepend) })?;
    check(unsafe { GdipRotateWorldTransform(g.0, degrees as f32, MatrixOrderPrepend) })?;
    check(unsafe { GdipScaleWorldTransform(g.0, k, k, MatrixOrderPrepend) })?;
    g.image(&from, -sw / 2., -sh / 2., sw, sh)?;
    drop(g);
    let mut quality = 90u32;
    let quality = EncoderParameter { Guid: QUALITY, NumberOfValues: 1, Type: EncoderParameterValueTypeLong.0 as u32, Value: (&raw mut quality).cast() };
    to.jpeg(&EncoderParameters { Count: 1, Parameter: [quality] })
}

/// How much of the track has played, 0..1.
pub(crate) fn fraction(data: &PanelData, ticks: i64) -> f64 {
    if data.duration <= 0 {
        return 0.;
    }
    let elapsed = if data.playing_since == 0 { 0 } else { ticks - data.playing_since };
    ((data.position + elapsed) as f64 / data.duration as f64).clamp(0., 1.)
}

fn filled(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|t| !t.trim().is_empty())
}

/// The clock of the city, or of this PC while the city is unknown.
fn city(sky: Option<&Sky>, now: Moment) -> i64 {
    sky.map_or(now.local, |s| now.utc + s.offset as i64 * 1000)
}

/// Winter and below zero in the city: snow lies on the ground and the lake is frozen.
pub fn frozen(sky: Option<&Sky>, now: Moment) -> bool {
    sky.is_some_and(|s| s.temperature < 0.) && matches!(date(city(sky, now)).month, 12 | 1 | 2)
}

/// Row (the weather) * 4 + column (the time of day) of the sheet.
pub fn weather_index(sky: Option<&Sky>, now: Moment) -> i32 {
    let minute = (day_ms(city(sky, now)) / 60_000) as i32;
    // Around the real sunrise and sunset; fixed hours until they are known.
    let (morning, day, evening, night) = match sky {
        Some(s) if s.sunset > s.sunrise => (s.sunrise - 30, s.sunrise + 90, s.sunset - 90, s.sunset + 30),
        _ => (6 * 60, 10 * 60, 18 * 60, 21 * 60),
    };
    let column = if minute < morning || minute >= night { 3 } else if minute >= evening { 2 } else if minute >= day { 1 } else { 0 };
    let row = match sky.map_or("", |s| &s.condition) {
        "Облачно" => 1,
        "Дождь" => 2,
        "Гроза" => 3,
        "Снег" => 4,
        "Туман" => 5,
        _ => 0,
    };
    row * 4 + column
}

/// Milliseconds between the frames of a landscape, 0 = it does not move.
pub(crate) fn weather_delay(index: i32, animals: bool) -> i64 {
    match index {
        8..20 => 80, // rain, lightning and snow
        0..24 if animals => 80,
        0..24 => 200,
        _ => 0,
    }
}

/// Column and row edges of landscapes.png: the approved sheet has uneven column widths.
pub const WEATHER_X: [i32; 5] = [0, 284, 591, 873, 1182];
pub const WEATHER_Y: [i32; 7] = [0, 221, 443, 665, 887, 1109, 1330];

/// A copy of a background made for the screen. The big files are read once per background, not kept.
fn master(name: String, make: impl FnOnce() -> Res<Bitmap>) -> Res<Bitmap> {
    static MASTERS: Mutex<Option<HashMap<String, Bitmap>>> = Mutex::new(None);
    let mut masters = MASTERS.lock().unwrap_or_else(PoisonError::into_inner);
    let masters = masters.get_or_insert_default();
    if let Some(ready) = masters.get(&name) {
        return ready.copy();
    }
    let new = make()?;
    let copy = new.copy();
    masters.insert(name, new);
    copy
}

fn scene(assets: &Path, id: &str) -> Res<Bitmap> {
    master(id.into(), || Bitmap::open(&assets.join("scenes").join(format!("{id}.png")))?.scaled(WIDTH, HEIGHT))
}

fn tile(assets: &Path, index: i32, ice: bool) -> Res<Bitmap> {
    // winter.png is the same grid with lying snow and a frozen lake. Only the clean rows asked for here are filled.
    let sheet = if ice { "winter.png" } else { "landscapes.png" };
    master(format!("{sheet} {index}"), || {
        let (x, y) = (index as usize % 4, index as usize / 4);
        let tile = Bitmap::new(WIDTH, HEIGHT, RGB24)?;
        let g = tile.graphics()?;
        g.sharp()?;
        // Skip the thin separators on all sides.
        let from = [WEATHER_X[x] + 3, WEATHER_Y[y] + 3, WEATHER_X[x + 1] - WEATHER_X[x] - 6, WEATHER_Y[y + 1] - WEATHER_Y[y] - 6];
        g.part(&Bitmap::open(&assets.join("weather").join(sheet))?, [0, 0, WIDTH, HEIGHT], from, null())?;
        Ok(tile)
    })
}

/// Draws the widgets.
struct Writer {
    format: Format,
    fonts: Vec<(i32, Font)>,
    cover: Option<(Arc<Vec<u8>>, Bitmap)>,
}

impl Writer {
    fn new() -> Res<Self> {
        let typographic = made(|f| unsafe { GdipStringFormatGetGenericTypographic(f) })?; // belongs to GDI+
        let format = Format(made(|f| unsafe { GdipCloneStringFormat(typographic, f) })?);
        check(unsafe { GdipSetStringFormatFlags(format.0, StringFormatFlagsNoWrap.0) })?;
        check(unsafe { GdipSetStringFormatTrimming(format.0, StringTrimmingEllipsisCharacter) })?;
        let family = made(|f| unsafe { GdipCreateFontFamilyFromName(w!("Segoe UI"), null_mut(), f) })
            .or_else(|_| made(|f| unsafe { GdipGetGenericFontFamilySansSerif(f) }))?;
        let family = Family(family);
        let fonts = [12, 14, 16, 19, 24, 43].into_iter().map(|size| {
            let style = if size >= 13 { FontStyleBold } else { FontStyleRegular };
            Ok((size, Font(made(|f| unsafe { GdipCreateFont(family.0, size as f32, style.0, UnitPixel, f) })?)))
        }).collect::<Res<_>>()?;
        Ok(Self { format, fonts, cover: None })
    }

    fn widget(&mut self, g: &Graphics, widget: &Widget, data: &PanelData, now: Moment, ticks: i64, ice: bool) -> Res<()> {
        let color = widget.color.strip_prefix('#').and_then(|c| u32::from_str_radix(c, 16).ok()).ok_or("Проверьте настройки виджетов.")?;
        let ink = Brush::new(argb(255, color))?;
        let shade = Brush::new(argb(191, 0x0B0A1A))?;
        let mut state = 0;
        check(unsafe { GdipSaveGraphics(g.0, &mut state) })?;
        check(unsafe { GdipTranslateWorldTransform(g.0, widget.x, widget.y, MatrixOrderPrepend) })?;
        check(unsafe { GdipScaleWorldTransform(g.0, widget.scale, widget.scale, MatrixOrderPrepend) })?;
        let text = |value: &str, size: i32, x: f32, y: f32, width: f32, right: bool| -> Res<()> {
            let value: Vec<u16> = value.encode_utf16().collect();
            if value.is_empty() {
                return Ok(());
            }
            let font = &self.fonts.iter().find(|f| f.0 == size).ok_or("Parameter is not valid.")?.1;
            check(unsafe { GdipSetStringFormatAlign(self.format.0, if right { StringAlignmentFar } else { StringAlignmentNear }) })?;
            let draw = |brush: &Brush, dx: f32, dy: f32| {
                let place = RectF { X: x + dx, Y: y + dy, Width: width, Height: size as f32 * 1.6 };
                check(unsafe { GdipDrawString(g.0, windows::core::PCWSTR(value.as_ptr()), value.len() as i32, font.0, &place, self.format.0, brush.0.cast()) })
            };
            // White text over bright snow needs an outline, not just a drop shadow.
            let around: &[(f32, f32)] = if ice { &[(1., 1.), (-1., 0.), (0., -1.), (1., 0.), (0., 1.)] } else { &[(1., 1.)] };
            for &(dx, dy) in around {
                draw(&shade, dx, dy)?;
            }
            draw(&ink, 0., 0.)
        };
        match widget.kind.as_str() {
            "clock" => {
                let day = date(now.local);
                text(&clock(now.local), 43, 0., -5., 142., false)?;
                text(&format!("{}, {} {}", WEEKDAYS[day.weekday], day.day, MONTHS[day.month as usize - 1]), 12, 3., 45., 140., false)?;
            }
            "weather" => {
                let weather = data.weather.as_deref().unwrap_or("—|Загрузка…");
                let (first, second) = weather.split_once('|').unwrap_or((weather, ""));
                let size = match first.encode_utf16().count() { 12.. => 14, 10.. => 16, _ => 19 };
                text(first, size, 0., 0., 123., true)?;
                text(second, 12, 0., 28., 123., true)?;
            }
            "music" => if let Some(track) = filled(&data.track) {
                if let Some(art) = data.art.as_ref().filter(|a| !a.is_empty()) {
                    if self.cover.as_ref().is_none_or(|c| c.0 != *art) {
                        let decoded = Bitmap::read(art)?;
                        let (width, height) = decoded.size()?;
                        self.cover = Some((art.clone(), decoded.scaled(width, height)?));
                    }
                    if let Some((_, cover)) = &self.cover {
                        g.image(cover, 8., 8., 44., 44.)?;
                    }
                } else {
                    text("♫", 24, 17., 11., 34., false)?;
                }
                text(track, 14, 61., 6., 221., false)?;
                if let Some(artist) = filled(&data.artist) {
                    text(artist, 12, 61., 26., 221., false)?;
                }
                g.rectangle(&Brush::new(argb(255, 0x696969))?, 61., 49., 217., 2.)?;
                g.rectangle(&ink, 61., 49., fraction(data, ticks) as f32 * 217., 2.)?;
            },
            _ => {}
        }
        check(unsafe { GdipRestoreGraphics(g.0, state) })
    }
}

/// One layout. A plain file on the screen needs no renderer.
pub(crate) struct Renderer {
    layout: Layout,
    folders: Folders,
    canvas: Bitmap,
    still: Option<Bitmap>,
    writer: Writer,
    animate: bool,
    layer: Option<Bitmap>,
    previous: Option<Bitmap>,
    music: Option<PanelData>,
    last: i64,
    entrance: f32,
    volume: f32,
    pub fading: bool,
    weather: Option<Bitmap>,
    storm: Option<Bitmap>,
    index: i32,
    ice: bool,
    mist: Option<Bitmap>,
    animals: Option<(Bitmap, Vec<Animal>)>,
    pub show_animals: bool,
    pub match_lighting: bool,
    /// What the PC lighting takes from the landscape: the colour of its lake (0xRRGGBB).
    pub accent: Option<u32>,
}

impl Renderer {
    /// `live`: for the screen, frames of a file come with each `draw`. Otherwise its picture from the library is the background.
    pub fn new(folders: &Folders, layout: &Layout, live: bool) -> Res<Self> {
        let canvas = Bitmap::new(WIDTH, HEIGHT, ARGB32)?;
        let still = if layout.built_in() {
            if layout.atmosphere { None } else { Some(scene(&folders.assets, &layout.background)?) }
        } else if live {
            None
        } else {
            Some(Bitmap::open(&folders.media.join(format!("{}.png", layout.background)))?.scaled(WIDTH, HEIGHT)?)
        };
        Ok(Self {
            layout: layout.clone(), folders: folders.clone(), canvas, still, writer: Writer::new()?, animate: live && layout.fade,
            layer: None, previous: None, music: None, last: 0, entrance: 0., volume: 0., fading: false,
            weather: None, storm: None, index: -1, ice: false, mist: None, animals: None, show_animals: true, match_lighting: false, accent: None,
        })
    }

    pub fn transition_from(&mut self, shot: &Shot) -> Res<()> {
        if self.animate {
            let frame = Bitmap::read(&shot.jpeg)?;
            let (width, height) = frame.size()?;
            let frame = frame.scaled(width, height)?;
            if shot.upside_down {
                frame.turn_over()?;
            }
            self.previous = Some(frame);
        }
        Ok(())
    }

    /// `ticks`: `shared::ticks()`. The result is a JPEG.
    pub fn draw(&mut self, data: &PanelData, now: Moment, ticks: i64, frame: Option<&[u8]>, upside_down: bool) -> Res<Vec<u8>> {
        let g = self.canvas.graphics()?;
        check(unsafe { GdipSetSmoothingMode(g.0, SmoothingModeAntiAlias) })?;
        g.text_hint()?;
        if self.layout.built_in() && self.layout.atmosphere {
            self.sky(&g, data.sky.as_ref(), now)?;
        } else if let Some(still) = &self.still {
            g.unscaled(still)?;
            if self.layout.built_in() {
                stars(&g, ticks as f64 / 1100.)?;
            }
        } else if let Some(frame) = frame {
            g.image(&Bitmap::read(frame)?, 0., 0., WIDTH as f32, HEIGHT as f32)?;
        } else {
            g.clear(0xFF191970)?;
        }
        self.widgets(&g, data, now, ticks)?;
        drop(g);
        // Encode once. The preview can undo a half-turn with CSS.
        if upside_down {
            self.canvas.turn_over()?;
        }
        self.canvas.jpeg(null())
    }

    fn widgets(&mut self, g: &Graphics, data: &PanelData, now: Moment, ticks: i64) -> Res<()> {
        let step = if self.last == 0 { 0.08 } else { ((ticks - self.last) as f32 / 700.).clamp(0., 0.25) };
        self.last = ticks;
        self.entrance = if self.animate { (self.entrance + step).min(1.) } else { 1. };
        let playing = filled(&data.track).is_some();
        if playing {
            self.music = Some(data.clone());
        }
        self.volume = if self.animate { (self.volume + if playing { step } else { -step }).clamp(0., 1.) } else { playing as i32 as f32 };
        if self.volume == 0. {
            self.music = None;
        }
        self.fading = self.entrance < 1. || self.volume > 0. && self.volume < 1.;
        for w in &self.layout.widgets {
            let music = w.kind == "music";
            let t = if music { self.volume } else { self.entrance };
            let alpha = w.opacity * t * t * (3. - 2. * t);
            if alpha <= 0. {
                continue;
            }
            let value = self.music.as_ref().filter(|_| music).unwrap_or(data);
            if alpha >= 1. {
                self.writer.widget(g, w, value, now, ticks, self.ice)?;
                continue;
            }
            if self.layer.is_none() {
                self.layer = Some(Bitmap::new(WIDTH, HEIGHT, ARGB32)?);
            }
            if let Some(layer) = &self.layer {
                let overlay = layer.graphics()?;
                overlay.clear(WHITE)?;
                overlay.text_hint()?;
                self.writer.widget(&overlay, w, value, now, ticks, self.ice)?;
                drop(overlay);
                g.blend(layer, alpha)?;
            }
        }
        if self.entrance >= 1. {
            self.previous = None;
        }
        if let Some(previous) = &self.previous {
            g.blend(previous, 1. - self.entrance)?;
        }
        Ok(())
    }

    fn sky(&mut self, g: &Graphics, sky: Option<&Sky>, now: Moment) -> Res<()> {
        let index = weather_index(sky, now);
        let frozen = frozen(sky, now);
        if index != self.index || frozen != self.ice {
            let assets = &self.folders.assets;
            let (row, column) = (index / 4, index % 4);
            // Rain and snow in the original tiles are baked in. Use clean skies instead.
            let weather = tile(assets, match row { 2 => 4 + column, 4 => 20 + column, _ => index }, frozen)?;
            if row == 4 && !frozen {
                let banks = Bitmap::open(&assets.join("weather").join("banks.png"))?;
                weather.graphics()?.part(&banks, [0, 144, 320, 96], [0, column * 96, 320, 96], null())?;
            }
            self.storm = None;
            if row == 3 {
                let storm = tile(assets, index - 8, frozen)?;
                storm.graphics()?.rectangle(&Brush::new(argb(92, 0x0D1431))?, 0., 0., WIDTH as f32, HEIGHT as f32)?;
                self.storm = Some(storm);
            }
            // The same animals in the light of the morning, the day, the evening, the night and a storm.
            let sheet = Bitmap::open(&assets.join("weather").join(format!("animals-{}.png", if row == 3 { 4 } else { column })))?;
            self.animals = Some((sheet, animals(index, frozen)));
            (self.weather, self.index, self.ice, self.accent) = (Some(weather), index, frozen, None);
        }
        g.clear(argb(255, 0))?;
        if let Some(weather) = &self.weather {
            g.unscaled(weather)?;
        }
        if self.match_lighting && self.accent.is_none() {
            check(unsafe { GdipFlush(g.0, FlushIntentionFlush) })?;
            self.accent = Some(self.lake(if frozen { 0.3 } else { 0.8 })?);
        }
        // Keep all motion below the widgets and outside the RGB sample.
        let t = day_ms(now.local) as f64 / 1000.;
        let row = index / 4;
        match row {
            0 => reflection(g, t, index == 3, frozen)?,
            1 | 5 => self.drift(g, t, row == 5)?,
            3 => self.lightning(g, t)?,
            _ => {}
        }
        if let Some((sheet, all)) = self.animals.as_ref().filter(|_| self.show_animals) {
            g.animals(sheet, all, t)?;
        }
        match row {
            2 | 3 => rain(g, t, frozen),
            4 => snow(g, t),
            _ => Ok(()),
        }
    }

    /// Samples only the landscape: emphasizes colourful areas and skips the dark foreground.
    /// `purity`: how much of the grey part is taken out. Snow and ice keep most of theirs, or they would come out as blue as water.
    fn lake(&self, purity: f64) -> Res<u32> {
        let mut sums = [0f64; 3];
        for y in (156..HEIGHT).step_by(12) {
            for x in (8..WIDTH).step_by(16) {
                let mut color = 0;
                check(unsafe { GdipBitmapGetPixel(self.canvas.0.cast(), x, y, &mut color) })?;
                let rgb = [16, 8, 0].map(|shift| (color >> shift & 255) as i32);
                let [low, high] = extremes(rgb);
                for (sum, channel) in sums.iter_mut().zip(rgb) {
                    *sum += (channel * (high - low)) as f64;
                }
            }
        }
        let peak = sums[0].max(sums[1]).max(sums[2]);
        let floor = sums[0].min(sums[1]).min(sums[2]) * purity;
        if peak == 0. {
            return Ok(WHITE);
        }
        Ok(sums.into_iter().fold(0, |color, sum| color << 8 | (255. * (sum - floor) / (peak - floor)).round_ties_even() as u32))
    }

    fn drift(&mut self, g: &Graphics, t: f64, fog: bool) -> Res<()> {
        if self.mist.is_none() {
            self.mist = Some(mist()?);
        }
        if let Some(mist) = &self.mist {
            for i in 0..11 {
                let mut x = (((i * 139) as f64 + t * (5 + i % 4 * 2) as f64) % 520.) as f32 - 190.;
                let y = (if fog { 103 + i * 13 % 50 } else { i * 37 % 80 - 17 }) as f32 + 4. * (t * 0.5 + i as f64).sin() as f32;
                if fog && i % 2 == 0 {
                    x = 140. - x;
                }
                g.image(mist, x, y, 180., (if fog { 18 + i % 3 * 5 } else { 42 + i % 3 * 8 }) as f32)?;
            }
        }
        reflection(g, t, false, self.ice)
    }

    fn lightning(&self, g: &Graphics, t: f64) -> Res<()> {
        let Some(storm) = &self.storm else { return Ok(()) };
        // Reveal the original bolt and its reflection together, then let the light fade.
        let cycle = t % 29.;
        let age = cycle - [22., 13., 6.].into_iter().find(|&start| cycle >= start).unwrap_or(0.);
        if age >= 1.2 {
            return g.unscaled(storm);
        }
        let glow = if age < 0.12 { age / 0.12 } else { (-4. * (age - 0.12)).exp() };
        g.blend(storm, (1. - glow) as f32)
    }
}

fn extremes(rgb: [i32; 3]) -> [i32; 2] {
    let [r, g, b] = rgb;
    [r.min(g).min(b), r.max(g).max(b)]
}

fn stars(g: &Graphics, t: f64) -> Res<()> {
    let star = Brush::new(0)?;
    for i in 1..=30 {
        star.color(argb((100. + 95. * (i as f64 * 2.7 + t).sin()) as i32, WHITE))?;
        g.ellipse(&star, (i * 107 % 317) as f32, (i * 37 % 85) as f32, 1.6, 1.6)?;
    }
    Ok(())
}

/// On water: the sun's rippling path. On ice: small sparks that stay in place.
fn reflection(g: &Graphics, t: f64, night: bool, ice: bool) -> Res<()> {
    let light = Brush::new(0)?;
    for i in 0..54 {
        let phase = t * (1.5 + (i % 5) as f64 * 0.26) + i as f64 * 4.3;
        let shimmer = (0.5 + 0.5 * phase.sin()).powf(3.) as f32;
        if shimmer < 0.05 {
            continue;
        }
        let y = (152 + i * 37 % 83) as f32;
        light.color(if ice { argb((230. * shimmer) as i32, WHITE) } else { argb((185. * shimmer) as i32, 0xFFF8D3) })?;
        if ice {
            let r = 2.4 * shimmer;
            let x = (i * 61 % 317) as f32;
            g.rectangle(&light, x - r, y - 0.5, 2. * r, 1.)?;
            g.rectangle(&light, x - 0.5, y - r, 1., 2. * r)?;
        } else {
            let x = 177. + (i * 53 % 83 - 41) as f32 * (y - 90.) / 150. + 5. * phase.cos() as f32;
            g.rectangle(&light, x, y, 3. + 13. * shimmer, 1.2)?;
        }
        if night && i < 32 {
            g.ellipse(&light, (i * 107 % 317) as f32, (i * 37 % 83) as f32, 1.7, 1.7)?;
        }
    }
    Ok(())
}

fn mist() -> Res<Bitmap> {
    const COLOR: u32 = 0xE3ECFF;
    let sprite = Bitmap::new(180, 40, PREMULTIPLIED32)?;
    let g = sprite.graphics()?;
    let shape = Outline(made(|p| unsafe { GdipCreatePath(FillModeAlternate, p) })?);
    check(unsafe { GdipAddPathEllipseI(shape.0, 0, 0, 180, 40) })?;
    let glow = Gradient(made(|b| unsafe { GdipCreatePathGradientFromPath(shape.0, b) })?);
    check(unsafe { GdipSetPathGradientCenterColor(glow.0, argb(83, COLOR)) })?;
    check(unsafe { GdipSetPathGradientSurroundColorsWithCount(glow.0, &COLOR, &mut 1) })?;
    check(unsafe { GdipFillPath(g.0, glow.0.cast(), shape.0) })?;
    drop(g);
    Ok(sprite)
}

fn rain(g: &Graphics, t: f64, ice: bool) -> Res<()> {
    let far = Pen::new(argb(82, 0xBCDEFF), 0.85)?;
    let near = Pen::new(argb(154, 0xD7EEFF), 1.1)?;
    for i in 0..128 {
        let close = i % 3 == 0;
        let travel = t * if close { 192. } else { 114. };
        let y = (((i * 71) as f64 + travel) % 258.) as f32 - 16.;
        let x = (((i * 137 + i * i * 3) as f64 - travel * 0.32) % 344. + 344.) as f32 % 344. - 10.;
        let length = if close { 14. } else { 8. };
        check(unsafe { GdipDrawLine(g.0, if close { near.0 } else { far.0 }, x, y, x - length * 0.32, y + length) })?;
    }
    if ice {
        return Ok(()); // no rings on a frozen lake
    }
    for i in 0..12 {
        let phase = t * 1.3 + i as f64 * 0.37;
        let r = (phase % 1.) as f32 * 6.;
        let x = (92 + (i * 97 + phase as i32 * 71) % 136) as f32;
        let y = (154 + i * 31 % 74) as f32;
        check(unsafe { GdipSetPenColor(far.0, argb((148. - r * 24.) as i32, 0xCCE9FF)) })?;
        check(unsafe { GdipDrawEllipse(g.0, far.0, x - r, y - r / 4., 2. * r, r / 2.) })?;
    }
    Ok(())
}

fn snow(g: &Graphics, t: f64) -> Res<()> {
    let far = Brush::new(argb(144, 0xDBEEFF))?;
    let near = Brush::new(argb(226, WHITE))?;
    for i in 0..144 {
        let size = 1.2 + (i % 4) as f32 * 0.72;
        let y = (((i * 109 + i * i * 7) as f64 + t * (9. + size * 8.) as f64) % 248.) as f32 - 4.;
        let x = (((i * 73 + i * i * 11) as f64 + t * size as f64 * 2. + 7. * (t * 0.9 + i as f64).sin()) % 336.) as f32 - 8.;
        g.ellipse(if size > 2.5 { &near } else { &far }, x, y, size, size)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const NOON: i64 = 1_797_228_720_000; // 2026-12-14 06:12 UTC, 12:12 in Bishkek
    const HOUR: i64 = 3_600_000;

    /// The clock of this PC does not matter here.
    fn at(utc: i64) -> Moment {
        Moment { utc, local: utc }
    }

    fn renderer(background: &str, kinds: &[&str], atmosphere: bool) -> Renderer {
        let widgets = kinds.iter().map(|k| Widget { kind: k.to_string(), x: 15., y: 100., scale: 1., color: "#ffffff".into(), opacity: 1. }).collect();
        let layout = Layout { background: background.into(), widgets, grid: false, fade: false, atmosphere };
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../wwwroot");
        Renderer::new(&Folders { media: "".into(), assets }, &layout, true).unwrap()
    }

    fn sky(condition: &str, temperature: f64) -> Sky {
        Sky { condition: condition.into(), temperature, offset: 21_600, sunrise: 8 * 60 + 18, sunset: 17 * 60 + 1 }
    }

    fn with(sky: Sky) -> PanelData {
        PanelData { sky: Some(sky), ..Default::default() }
    }

    fn song(track: &str) -> PanelData {
        PanelData { track: Some(track.into()), playing_since: 1, ..Default::default() }
    }

    fn brightness(picture: &Bitmap, x: i32, y: i32) -> f64 {
        let mut color = 0;
        check(unsafe { GdipBitmapGetPixel(picture.0.cast(), x, y, &mut color) }).unwrap();
        extremes([16, 8, 0].map(|shift| (color >> shift & 255) as i32)).iter().sum::<i32>() as f64 / 510.
    }

    #[test]
    fn widgets_come_and_go() {
        let mut panel = renderer("0", &["clock", "music"], false);
        assert_eq!(Bitmap::read(&panel.draw(&song("Проверка"), at(NOON), 1, None, false).unwrap()).unwrap().size(), Ok((320, 240)));
        let (mut music, mut empty) = (renderer("test", &["music"], false), renderer("test", &[], false));
        let background = empty.draw(&PanelData::default(), at(NOON), 1, None, false).unwrap();
        empty.match_lighting = true;
        empty.draw(&with(sky("Ясно", 15.)), at(NOON), 1, None, false).unwrap();
        assert_eq!(empty.accent, None, "media does not change the lighting");
        assert_ne!(music.draw(&song("Трек"), at(NOON), 1, None, false).unwrap(), background);
        assert_eq!(music.draw(&PanelData::default(), at(NOON), 1, None, false).unwrap(), background, "the music stopped");
        assert!(music.draw(&PanelData { art: Some(Arc::new(vec![1, 2, 3])), ..song("Трек") }, at(NOON), 1, None, false).is_err());
        assert!(music.draw(&song("Трек"), at(NOON), 1, None, false).is_ok(), "a broken cover does not break the next track");
    }

    #[test]
    fn widgets_fade_in() {
        let mut panel = renderer("test", &["clock"], false);
        panel.animate = true;
        let dark = Shot { jpeg: Arc::new(renderer("0", &[], true).draw(&PanelData::default(), at(NOON), 1, None, false).unwrap()), upside_down: false };
        panel.transition_from(&dark).unwrap();
        let mut frames = HashSet::new();
        for ticks in [1000, 1300, 1600, 1900, 2200, 2500] {
            frames.insert(panel.draw(&PanelData::default(), at(NOON), ticks, None, false).unwrap());
        }
        assert!(frames.len() >= 5 && !panel.fading && panel.previous.is_none());
    }

    #[test]
    fn day_night_and_rain_change_the_lighting() {
        for background in ["0", "1", "2"] {
            let mut panel = renderer(background, &[], true);
            let clear = with(Sky { sunrise: 0, sunset: 0, ..sky("Ясно", -7.) });
            let mut total = |time: i64| -> f64 {
                let picture = Bitmap::read(&panel.draw(&clear, at(time), 1, None, false).unwrap()).unwrap();
                (4..240).step_by(8).flat_map(|y| (4..320).step_by(8).map(move |x| (x, y))).map(|(x, y)| brightness(&picture, x, y)).sum()
            };
            assert!(total(NOON) > 1.5 * total(NOON + 12 * HOUR));
            assert_eq!(panel.accent, None, "not asked for");
            panel.match_lighting = true;
            let mut accent = |data: &PanelData, time: i64| {
                panel.draw(data, at(time), 1, None, false).unwrap();
                panel.accent.unwrap()
            };
            let day = accent(&clear, NOON);
            assert_ne!(accent(&clear, NOON + 12 * HOUR), day);
            assert_ne!(accent(&with(sky("Дождь", 10.)), NOON), day);
            let mut plain = renderer(background, &[], false);
            plain.match_lighting = true;
            plain.draw(&clear, at(NOON), 1, None, false).unwrap();
            assert_eq!(plain.accent, None);
        }
    }

    #[test]
    fn every_landscape_is_its_own_and_moves() {
        let mut panel = renderer("1", &[], true);
        panel.match_lighting = true;
        let mut frames = HashSet::new();
        for (row, condition) in ["Ясно", "Облачно", "Дождь", "Гроза", "Снег", "Туман"].into_iter().enumerate() {
            for (column, hour) in [6, 10, 18, 21].into_iter().enumerate() {
                let data = with(Sky { sunrise: 0, sunset: 0, ..sky(condition, 5.) });
                let now = NOON - 12 * HOUR - 12 * 60_000 + hour * HOUR;
                let index = weather_index(data.sky.as_ref(), at(now));
                assert_eq!(index, (row * 4 + column) as i32);
                let mut draw = |time: i64, upside_down: bool| (panel.draw(&data, at(time), 1, None, upside_down).unwrap(), panel.accent.unwrap());
                let (frame, accent) = draw(now, false);
                assert!(frames.insert(frame.clone()));
                let turned = Bitmap::read(&draw(now, true).0).unwrap();
                assert!((brightness(&Bitmap::read(&frame).unwrap(), 60, 45) - brightness(&turned, 259, 194)).abs() < 0.08);
                let later = draw(now + 240, false);
                assert!(weather_delay(index, true) > 0 && later.0 != frame && later.1 == accent);
                panel.show_animals = false;
                let empty = panel.draw(&data, at(now), 1, None, false).unwrap();
                panel.show_animals = true;
                assert!(empty != frame && panel.draw(&data, at(now), 1, None, false).unwrap() == frame, "the animals go and come back");
            }
        }
    }

    #[test]
    fn frost_lies_only_in_winter() {
        const DECEMBER: i64 = 1_798_005_600_000; // 2026-12-23 06:00 UTC
        let is = |temperature: f64, time: i64| frozen(Some(&sky("Ясно", temperature)), at(time));
        assert!(is(-1., DECEMBER) && !is(0., DECEMBER) && !is(-5., DECEMBER - 61 * 24 * HOUR) && !frozen(None, at(DECEMBER)));
        let mut panel = renderer("1", &[], true);
        panel.match_lighting = true;
        for condition in ["Ясно", "Облачно", "Дождь", "Гроза", "Снег", "Туман"] {
            let mut draw = |temperature: f64| (panel.draw(&with(sky(condition, temperature)), at(DECEMBER), 1, None, false).unwrap(), panel.accent.unwrap());
            let pale = |c: u32| (c >> 16).min(c >> 8 & 255).min(c & 255);
            let (water, ice) = (draw(5.), draw(-5.));
            assert!(pale(ice.1) > pale(water.1) + 30, "{condition}: ice lights paler than water");
            assert!(brightness(&Bitmap::read(&ice.0).unwrap(), 12, 200) > 0.5 && ice.0 != water.0);
            assert!(draw(5.) == water && draw(-5.) == ice);
        }
        let column = |hour: i64, minute: i64| weather_index(Some(&sky("Ясно", 0.)), at(DECEMBER + (hour - 12) * HOUR + minute * 60_000));
        assert_eq!([column(7, 30), column(8, 0), column(12, 0), column(16, 0), column(17, 40)], [3, 0, 1, 2, 3]);
    }

    #[test]
    fn turns_a_frame() {
        let picture = Bitmap::new(320, 240, ARGB32).unwrap();
        let g = picture.graphics().unwrap();
        g.clear(0xFFFF0000).unwrap();
        g.rectangle(&Brush::new(0xFF000000).unwrap(), 0., 0., 160., 240.).unwrap();
        drop(g);
        let jpeg = picture.jpeg(null()).unwrap();
        let turned = Bitmap::read(&rotate(&jpeg, 180, 320, 240).unwrap()).unwrap();
        assert!(brightness(&turned, 300, 120) < 0.05 && brightness(&turned, 20, 120) > 0.4);
        assert_eq!(Bitmap::read(&rotate(&jpeg, 90, 480, 480).unwrap()).unwrap().size(), Ok((480, 480)));
        assert!(rotate(b"no picture", 90, 320, 240).is_err());
    }
}
