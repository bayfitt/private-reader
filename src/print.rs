//! Local, cancellable print snapshots. Only a chapter and a page's plans need be
//! resident while paginating. Snapshot scenes are immutable point coordinates.
use crate::*;
mod layout;
use krilla::{
    geom::{Point, Transform},
    page::{PageLabel, PageSettings},
    text::{Font, GlyphId, KrillaGlyph},
    Document,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub width: f32,
    pub height: f32,
    pub landscape: bool,
    pub size: f32,
    pub serif: bool,
    pub columns: [bool; 3],
    pub top: f32,
    pub bottom: f32,
    pub inside: f32,
    pub outside: f32,
    pub gutter: f32,
    pub right_bound: bool,
    pub overrides: BTreeMap<usize, f32>,
    pub title: String,
    pub compression_limit: Option<u8>,
    pub english_hyphenation: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 612.,
            height: 792.,
            landscape: false,
            size: 18.,
            serif: false,
            columns: [true; 3],
            top: 36.,
            bottom: 36.,
            inside: 36.,
            outside: 24.,
            gutter: 18.,
            right_bound: false,
            overrides: BTreeMap::new(),
            title: "Private Reader".into(),
            compression_limit: Some(35),
            english_hyphenation: true,
        }
    }
}
impl Settings {
    pub fn dimensions(&self) -> (f32, f32) {
        if self.landscape {
            (self.width.max(self.height), self.width.min(self.height))
        } else {
            (self.width.min(self.height), self.width.max(self.height))
        }
    }
    pub fn margins(&self, page: usize) -> (f32, f32) {
        if (page % 2 == 1) ^ self.right_bound {
            (self.inside + self.gutter, self.outside)
        } else {
            (self.outside, self.inside + self.gutter)
        }
    }
    pub fn validate(&self) -> Result<()> {
        let (w, h) = self.dimensions();
        if !self.columns.iter().any(|v| *v) {
            return Err("Enable at least one print column".into());
        }
        for n in [
            w,
            h,
            self.size,
            self.top,
            self.bottom,
            self.inside,
            self.outside,
            self.gutter,
        ] {
            if !n.is_finite() || n < 0. {
                return Err("Invalid print dimensions".into());
            }
        }
        if !(144. ..=2000.).contains(&w)
            || !(144. ..=2000.).contains(&h)
            || !(8. ..=48.).contains(&self.size)
            || self
                .overrides
                .iter()
                .any(|(p, s)| *p == 0 || !s.is_finite() || !(8. ..=48.).contains(s))
        {
            return Err("Paper must be 144–2000 pt; text 8–48 pt".into());
        }
        if w - self.inside - self.gutter - self.outside < 100. || h - self.top - self.bottom < 100.
        {
            return Err("Margins leave too little printable space".into());
        }
        Ok(())
    }
    pub fn layout(&self, page: usize) -> Layout {
        let (w, h) = self.dimensions();
        Layout {
            width: w - self.inside - self.gutter - self.outside,
            height: h - self.top - self.bottom - 14.,
            size: *self.overrides.get(&page).unwrap_or(&self.size),
            density: 0.,
            face: usize::from(self.serif),
            trope: true,
            hebrew_font: if self.serif { 4 } else { 0 },
            english_font: if self.serif { 5 } else { 1 },
            columns: self.columns,
            theme: 0,
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Page {
    pub number: usize,
    pub width: f32,
    pub height: f32,
    pub left: f32,
    pub right: f32,
    pub size: f32,
    pub title: String,
    pub text: Vec<Placed>,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Snapshot {
    pub settings: Settings,
    pub pages: usize,
    pub verses: usize,
    pub directory: PathBuf,
    #[serde(default)]
    pub notices: Vec<String>,
}
fn io(e: std::io::Error) -> String {
    e.to_string()
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err("Canceled".into())
    } else {
        Ok(())
    }
}
pub fn hebrew_number(mut n: usize) -> String {
    let mut s = String::new();
    for (v, ch) in [
        (400, 'ת'),
        (300, 'ש'),
        (200, 'ר'),
        (100, 'ק'),
        (90, 'צ'),
        (80, 'פ'),
        (70, 'ע'),
        (60, 'ס'),
        (50, 'נ'),
        (40, 'מ'),
        (30, 'ל'),
        (20, 'כ'),
    ] {
        while n >= v {
            s.push(ch);
            n -= v;
        }
    }
    if n == 15 {
        s.push_str("טו")
    } else if n == 16 {
        s.push_str("טז")
    } else {
        for (v, ch) in [
            (10, 'י'),
            (9, 'ט'),
            (8, 'ח'),
            (7, 'ז'),
            (6, 'ו'),
            (5, 'ה'),
            (4, 'ד'),
            (3, 'ג'),
            (2, 'ב'),
            (1, 'א'),
        ] {
            if n >= v {
                s.push(ch);
                n -= v;
            }
        }
    }
    if s.chars().count() == 1 {
        s.push('׳')
    } else if let Some((i, _)) = s.char_indices().last() {
        s.insert(i, '״')
    }
    s
}
fn write_page(dir: &Path, page: &Page) -> Result<()> {
    fs::write(
        dir.join(format!("page-{}.json", page.number)),
        serde_json::to_vec(page).map_err(|e| e.to_string())?,
    )
    .map_err(io)
}
pub fn read_page(snapshot: &Snapshot, n: usize) -> Result<Page> {
    serde_json::from_slice(
        &fs::read(snapshot.directory.join(format!("page-{n}.json"))).map_err(io)?,
    )
    .map_err(|e| e.to_string())
}
fn new_page(s: &Settings, n: usize) -> Page {
    let (w, h) = s.dimensions();
    let (l, r) = s.margins(n);
    Page {
        number: n,
        width: w,
        height: h,
        left: l,
        right: r,
        size: s.layout(n).size,
        title: s.title.clone(),
        text: vec![],
    }
}
/// Sources contain verified chapter slices, written on demand by the platform.
/// A page override takes effect before re-planning its remaining source.
pub fn paginate(
    sources: &[PathBuf],
    settings: Settings,
    dir: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
) -> Result<Snapshot> {
    settings.validate()?;
    fs::create_dir_all(dir).map_err(io)?;
    let mut page = new_page(&settings, 1);
    let mut y = 0.;
    let mut verses = 0;
    let notices = Vec::new();
    for source in sources {
        check(cancel)?;
        let vv: Vec<Verse> =
            serde_json::from_slice(&fs::read(source).map_err(io)?).map_err(|e| e.to_string())?;
        for mut v in vv {
            check(cancel)?;
            verses += 1;
            if layout::units(&v).is_none() && !v.hebrew.is_empty() {
                crate::transliteration::fill(&mut v);
            }
            let paired = layout::units(&v);
            let english_len = if settings.columns[2] { v.english.as_deref().unwrap_or("").len() } else { 0 };

            let mut cursor = 0;
            let mut english_cursor = 0;
            if paired.is_none() || !(settings.columns[0] && settings.columns[1]) {
                independent_print(&v, &settings, dir, fonts, cancel, &mut page, &mut y)?;
                continue;
            }
            let paired = paired.unwrap();
            let mut pending_rows = std::collections::VecDeque::new();
            let mut planned_size = 0.;
            let mut fixed_scale = None;
            while cursor < paired.len() || english_cursor < english_len {
                check(cancel)?;
                if page.number > 2048 {
                    return Err("Job exceeds 2048 pages; use a smaller range or text size".into());
                }
                let mut c = settings.layout(page.number);
                c.columns[2] = english_len != 0;
                if pending_rows.is_empty() || planned_size != c.size {
                    let remaining_english = v.english.as_ref().map(|text| &text[english_cursor..]);
                    let (mut rows, scale) = layout::plan(&paired[cursor..], remaining_english, fonts, c, cancel, &settings, fixed_scale)?;
                    fixed_scale = scale;
                    if rows.is_empty() {
                        break;
                    }
                    for row in &mut rows {
                        row.end += cursor;
                        row.english_end += english_cursor;
                    }
                    pending_rows = rows.into();
                    planned_size = c.size;
                }
                while !pending_rows.is_empty() {
                    check(cancel)?;
                    let row_height = c.line();
                    if y + row_height > c.height && !page.text.is_empty() {
                        break;
                    }
                    if row_height > c.height {
                        return Err(
                            "Text row exceeds usable page height; reduce size/margins".into()
                        );
                    }
                    let row = pending_rows.pop_front().unwrap();
                    if cursor == 0 {
                        let mark = fonts.shape(
                            v.reference.rsplit(':').next().unwrap_or("?"),
                            c.english_font,
                            c.size * 0.52,
                            false,
                        )?;
                        page.text.push(Placed {
                            x: page.left - mark.lo,
                            shape: mark,
                            baseline: settings.top + y + c.size * 0.4,
                            scale_x: 1.,
                            color: c.ink(),
                        });
                    }
                    cursor = row.end;
                    english_cursor = row.english_end;
                    for mut line in row.text {
                        line.x += page.left;
                        line.baseline += y + settings.top;
                        page.text.push(line);
                    }
                    y += row_height;
                }
                if cursor < paired.len() || english_cursor < english_len {
                    write_page(dir, &page)?;
                    page = new_page(&settings, page.number + 1);
                    y = 0.;
                }
            }
            // Paratext remains source, never a fabricated word pair.
            if settings.columns[0] {
                if let Some(label) = &v.section_label {
                    let c = settings.layout(page.number);
                    if y + c.line() * 0.6 > c.height {
                        write_page(dir, &page)?;
                        page = new_page(&settings, page.number + 1);
                        y = 0.;
                    }
                    let sh = fonts.shape(label, c.hebrew_font, c.size * 0.65, true)?;
                    page.text.push(Placed {
                        x: page.left - sh.lo,
                        shape: sh,
                        baseline: settings.top + y + c.size * 0.65,
                        scale_x: 1.,
                        color: [0., 0., 0., 1.],
                    });
                    y += c.line() * 0.6;
                }
            }
        }
    }
    if verses == 0 {
        return Err("No verses in requested range".into());
    }
    write_page(dir, &page)?;
    let count = page.number;
    if settings.overrides.keys().any(|n| *n > count) {
        return Err(format!(
            "Page override outside the resulting {count}-page document"
        ));
    }
    for n in 1..=count {
        check(cancel)?;
        let snap = Snapshot {
            settings: settings.clone(),
            pages: count,
            verses,
            directory: dir.into(),
            notices: notices.clone(),
        };
        let mut p = read_page(&snap, n)?;
        let hf = if settings.serif { 4 } else { 0 };
        let ef = if settings.serif { 5 } else { 1 };
        let base = p.height - settings.bottom - 2.;
        let labels = [
            (
                format!("עמוד {} מתוך {}", hebrew_number(n), hebrew_number(count)),
                hf,
                true,
                0,
            ),
            (settings.title.clone(), ef, false, 1),
            (format!("Page {n} of {count}"), ef, false, 2),
        ];
        let usable = p.width - p.left - p.right;
        for (text, font, rtl, pos) in labels {
            let mut sh = fonts.shape(&text, font, 9., rtl)?;
            let max = usable / 3. - 6.;
            if sh.width() > max {
                sh = fonts.shape(&text, font, (9. * max / sh.width()).max(4.), rtl)?;
            }
            while sh.width() > max && sh.size > 4.01 {
                sh = fonts.shape(&text, font, (sh.size - 0.1).max(4.), rtl)?;
            }
            if sh.width() > max + 0.01 {
                return Err("Required footer does not fit this paper and margins; increase the usable width".into());
            }
            let x = match pos {
                0 => p.left - sh.lo,
                1 => p.left + (usable - sh.width()) / 2. - sh.lo,
                _ => p.width - p.right - sh.hi,
            };
            p.text.push(Placed {
                shape: sh,
                x,
                baseline: base,
                scale_x: 1.,
                color: [0., 0., 0., 1.],
            });
        }
        write_page(dir, &p)?;
    }
    let snap = Snapshot {
        settings,
        pages: count,
        verses,
        directory: dir.into(),
        notices,
    };
    fs::write(
        dir.join("snapshot.json"),
        serde_json::to_vec_pretty(&snap).unwrap(),
    )
    .map_err(io)?;
    Ok(snap)
}
fn independent_print(
    v: &Verse,
    s: &Settings,
    dir: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
    page: &mut Page,
    y: &mut f32,
) -> Result<()> {
    let texts = [v.hebrew.as_str(), v.display.as_str(), v.english.as_deref().unwrap_or("")];
    let mut visible = std::array::from_fn(|i| s.columns[i]
        && (!texts[i].is_empty() || (i == 1 && !texts[0].is_empty())));
    if !visible.iter().any(|value| *value) {
        visible = texts.map(|text| !text.is_empty());
    }
    let mut offsets = [0usize; 3];
    let initial = s.layout(page.number);
    if *y + initial.line() * 2. > initial.height && !page.text.is_empty() {
        write_page(dir, page)?;
        *page = new_page(s, page.number + 1);
        *y = 0.;
    }
    let initial = s.layout(page.number);
    let mark = fonts.shape(
        v.reference.rsplit(':').next().unwrap_or("?"),
        initial.english_font,
        initial.size * 0.52,
        false,
    )?;
    page.text.push(Placed {
        shape: mark,
        x: page.left + initial.margin(),
        baseline: s.top + *y + initial.size * 0.4,
        scale_x: 1.,
        color: [0., 0., 0., 1.],
    });
    loop {
        check(cancel)?;
        if (0..3).all(|i| !visible[i] || offsets[i] >= texts[i].len()) {
            break;
        }
        if page.number > 2048 {
            return Err("Job exceeds 2048 pages".into());
        }
        let mut c = s.layout(page.number);
        c.columns = visible;
        if *y + c.line() > c.height && !page.text.is_empty() {
            write_page(dir, page)?;
            *page = new_page(s, page.number + 1);
            *y = 0.;
            c = s.layout(page.number);
            c.columns = visible;
        }
        if c.line() > c.height {
            return Err("Text row exceeds page".into());
        }
        for i in 0..3 {
            if !c.columns[i] || offsets[i] >= texts[i].len() {
                continue;
            }
            let font = match i {
                0 => c.hebrew_font,
                1 => c.font(),
                _ => c.english_font,
            };
            let lines = layout::wrap(&texts[i][offsets[i]..], font, i == 0, fonts, c, c.column())?;
            if let Some(sh) = lines.first() {
                if sh.width() > c.column() + 0.01 {
                    return Err("A source glyph exceeds its print column; reduce text size or increase usable paper width".into());
                }
                offsets[i] += sh.text.len();
                page.text.push(Placed {
                    shape: sh.clone(),
                    x: page.left + c.left(i) + if i==0 {c.column()-sh.hi} else {-sh.lo},
                    baseline: s.top + *y + c.size * 1.2,
                    scale_x: 1.,
                    color: [0., 0., 0., 1.],
                });
            }
        }
        *y += c.line();
    }
    Ok(())
}
pub fn pdf(
    snapshot: &Snapshot,
    numbers: &[usize],
    fonts: &Fonts,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let pf: Vec<Font> = fonts
        .0
        .iter()
        .map(|f| Font::new(f.bytes.into(), 0).ok_or("PDF font rejected".to_string()))
        .collect::<Result<_>>()?;
    let mut doc = Document::new();
    for n in numbers {
        check(cancel)?;
        if *n == 0 || *n > snapshot.pages {
            return Err("Page outside snapshot".into());
        }
        let p = read_page(snapshot, *n)?;
        let ps = PageSettings::from_wh(p.width, p.height)
            .ok_or("Invalid page size")?
            .with_page_label(PageLabel::new(None, Some(n.to_string()), None));
        let mut page = doc.start_page_with(ps);
        let mut surface = page.surface();
        for placed in &p.text {
            let sh = &placed.shape;
            let font = sh.font;
            if sh.font_digest != fonts.0[font].hash {
                return Err("Snapshot font mismatch".into());
            }
            let mut clusters: Vec<usize> = sh.glyphs.iter().map(|g| g.cluster as usize).collect();
            clusters.push(sh.text.len());
            clusters.sort();
            clusters.dedup();
            let mut runs: Vec<(usize, Vec<KrillaGlyph>)> = Vec::new();
            for g in &sh.glyphs {
                let start = g.cluster as usize;
                let end = *clusters
                    .iter()
                    .find(|x| **x > start)
                    .unwrap_or(&sh.text.len());
                let kg = KrillaGlyph::new(
                    GlyphId::new(g.gid as u32),
                    0.,
                    g.x / sh.size,
                    -g.y / sh.size,
                    0.,
                    start..end,
                    None,
                );
                if let Some((f, gs)) = runs.last_mut() {
                    if *f == g.font {
                        gs.push(kg);
                        continue;
                    }
                }
                runs.push((g.font, vec![kg]));
            }
            surface.push_transform(&Transform::from_row(
                placed.scale_x,
                0.,
                0.,
                1.,
                placed.x,
                placed.baseline,
            ));
            for (font, gs) in runs {
                surface.draw_glyphs(
                    Point::from_xy(0., 0.),
                    &gs,
                    pf[font].clone(),
                    &sh.text,
                    sh.size,
                    false,
                );
            }
            surface.pop();
        }
        surface.finish();
        page.finish();
    }
    check(cancel)?;
    doc.finish()
        .map_err(|e| format!("PDF serialization: {e:?}"))
}
