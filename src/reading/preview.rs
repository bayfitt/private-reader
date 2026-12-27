use super::*;

pub struct Preview {
    pub width: usize,
    pub height: usize,
    pub argb: Vec<i32>,
}

pub fn preview(layout: Layout, options: &Options, fonts: &Fonts) -> Result<Preview> {
    let mut layout = layout;
    layout.width = layout.width.clamp(40., 1440.);
    layout.size = layout.size.clamp(8., 40.);
    // Neutral sample copy keeps Hebrew, generated transliteration, and English
    // visible together while the two independent compression limits change.
    let english_sample = (
        "קוֹל֣ גָּד֑וֹל",
        "People stop along the path to listen to the voice.",
    );
    let transliteration_sample = (
        "הַמִּשְׁתַּתְּפִים וְהַמִּתְאַמְּנִים",
        "Learners rehearse.",
    );
    let verses: Vec<_> = [english_sample, transliteration_sample]
        .into_iter()
        .enumerate()
        .map(|(i, (hebrew, english))| {
            let mut verse = Verse {
                reference: format!("Preview 1:{}", i + 1),
                hebrew: hebrew.into(),
                english: Some(english.into()),
                // Both fixed, pointed samples support the Latin trope preview.
                vowel_eligibility: Some('1'),
                ..Verse::default()
            };
            crate::transliteration::fill(&mut verse);
            verse
        })
        .collect();
    let mut profile = ColumnProfile::new(&verses);
    profile.weights = [1.; 3];
    let doc = build_slice(
        &verses,
        profile,
        layout,
        options,
        fonts,
        &[],
    )?;
    let width = layout.width as usize;
    let height = (doc.height + layout.size * 0.6).ceil().clamp(1., 540.) as usize;
    let channel = |x: f32| (x.clamp(0., 1.) * 255.).round() as u32;
    let pack = |[r, g, b]: [u32; 3]| (0xff00_0000 | r << 16 | g << 8 | b) as i32;
    let [r, g, b, _] = options.paper(layout);
    let mut argb = vec![pack([channel(r), channel(g), channel(b)]); width * height];
    let mut glyphs = HashMap::new();
    for item in &doc.items {
        let p = &item.placed;
        let [r, g, b, _] = p.color;
        let ink = [channel(r), channel(g), channel(b)];
        for g in &p.shape.glyphs {
            let key = (g.font, g.gid, p.shape.size.to_bits());
            let (m, pixels) = if let Some(cell) = glyphs.get(&key) {
                cell
            } else {
                let cell = fonts.0[g.font]
                    .raster()?
                    .rasterize_indexed(g.gid, p.shape.size);
                glyphs.entry(key).or_insert(cell)
            };
            let x = (p.x + (g.x + m.xmin as f32) * p.scale_x).floor() as i32;
            let y = (p.baseline + g.y - m.ymin as f32 - m.height as f32 + layout.size * 0.15)
                .floor() as i32;
            let w = (m.width as f32 * p.scale_x).ceil() as usize;
            for row in 0..m.height {
                let target_y = y + row as i32;
                if !(0..height as i32).contains(&target_y) {
                    continue;
                }
                for col in 0..w {
                    let target_x = x + col as i32;
                    if !(0..width as i32).contains(&target_x) {
                        continue;
                    }
                    let source = ((col as f32 / p.scale_x) as usize).min(m.width - 1);
                    let alpha = u32::from(pixels[row * m.width + source]);
                    if alpha == 0 {
                        continue;
                    }
                    let at = target_y as usize * width + target_x as usize;
                    let pixel = argb[at] as u32;
                    let old = [(pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255];
                    argb[at] = pack(std::array::from_fn(|i| {
                        (ink[i] * alpha + old[i] * (255 - alpha)) / 255
                    }));
                }
            }
        }
    }
    Ok(Preview {
        width,
        height,
        argb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_sample_changes_for_both_compression_sliders() {
        let fonts = Fonts::load().unwrap();
        let layout = Layout {
            width: 960.,
            height: 540.,
            size: 40.,
            density: 3.,
            face: 0,
            trope: true,
            hebrew_font: DEFAULT_HEBREW_FONT,
            english_font: 1,
            columns: [true; 3],
            theme: 1,
        };
        let mut options = Options {
            compression_limit: Some(0),
            transliteration_compression_limit: Some(0),
            ..Options::default()
        };
        let natural = preview(layout, &options, &fonts).unwrap().argb;
        options.compression_limit = Some(65);
        assert!(natural != preview(layout, &options, &fonts).unwrap().argb,
            "English compression should change the cached sample");
        options.compression_limit = Some(0);
        options.transliteration_compression_limit = Some(65);
        assert!(natural != preview(layout, &options, &fonts).unwrap().argb,
            "Transliteration compression should change the cached sample");
    }
}
