//! Check the packaged faces independently of the transformation, including
//! every curve point in a multi-mark glyph. Equal bounding boxes alone would
//! also pass for an old unmirrored face.
use super::*;

fn assert_reflection(before: &[Contour], after: &[Contour], ratio: f32) {
    let scaled = |v: i16| (f32::from(v) * ratio).round() as i32;
    let xs = || before.iter().flat_map(Contour::iter).map(|p| scaled(p.x));
    let twice = xs().min().unwrap() + xs().max().unwrap();
    assert!(!before.is_empty());
    assert_eq!(before.len(), after.len());
    for (original, actual) in before.iter().zip(after) {
        let reverse: Vec<_> = actual.iter().collect();
        assert_eq!(original.iter().count(), reverse.len());
        for (left, right) in original.iter().zip(reverse.into_iter().rev()) {
            assert_eq!(left.on_curve, right.on_curve);
            assert_eq!(scaled(left.y), i32::from(right.y));
            assert_eq!(scaled(left.x) + i32::from(right.x), twice);
        }
    }
}

// SIL uses composite glyphs for some accents. Ask the parser to expand
// components, including offsets and implied points, on both sides.
type ContourPath = Vec<(char, f32, f32)>;
#[derive(Default)]
struct Outline(Vec<ContourPath>);

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(vec![('M', x, y)]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.last_mut().unwrap().push(('L', x, y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0
            .last_mut()
            .unwrap()
            .extend([('C', cx, cy), ('Q', x, y)]);
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        panic!("unexpected cubic outline");
    }
    fn close(&mut self) {}
}

fn outlines(face: &Face<'_>, ch: char) -> Result<Vec<ContourPath>> {
    let mut p = Outline::default();
    face.outline_glyph(Id(id(face, ch)?), &mut p)
        .context("missing outline")?;
    Ok(p.0)
}

// The first builder translated each mark to the Latin base's bounds and
// rounded scaled coordinates to integer font units. A per-axis translation
// must explain every point of the original SIL contour, within rounding.
fn assert_source(source: &[ContourPath], placed: &[ContourPath], scale: f64, mark: char) {
    assert_eq!(source.len(), placed.len(), "{mark:?}");
    let mut xmin = f64::INFINITY;
    let mut xmax = f64::NEG_INFINITY;
    let mut ymin = f64::INFINITY;
    let mut ymax = f64::NEG_INFINITY;
    for (a, b) in source.iter().zip(placed) {
        assert_eq!(a.len(), b.len(), "U+{:04X}", u32::from(mark));
        for (p, q) in a.iter().zip(b.iter()) {
            assert_eq!(p.0, q.0);
            let dx = f64::from(q.1) - scale * f64::from(p.1);
            let dy = f64::from(q.2) - scale * f64::from(p.2);
            xmin = xmin.min(dx);
            xmax = xmax.max(dx);
            ymin = ymin.min(dy);
            ymax = ymax.max(dy);
        }
    }
    assert!(
        xmin.is_finite() && xmax - xmin <= 1.00001 && ymax - ymin <= 1.00001,
        "different contour for U+{:04X}",
        u32::from(mark)
    );
}

#[test]
fn all_english_marks_reflect_once_and_letters_stay_put() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let ezra = fs::read(root.join("fonts/ezra-sil-sr.ttf"))?;
    ensure!(sha(&ezra) == "9794bf85dfe22ed7c87a3765b647987e1b87f11b6b082711d64567855ed61b35");
    let master = Face::parse(&ezra, 0)?;
    let variants: BTreeMap<String, char> =
        serde_json::from_slice(&fs::read(root.join("variants.json"))?)?;
    assert_eq!(variants.len(), 345);
    for (name, heb) in [("trope-sans", "hebrew"), ("trope-serif", "hebrew-serif")] {
        let old = fs::read(root.join(format!("font-sources/{name}-original.ttf")))?;
        let new = fs::read(root.join(format!("fonts/{name}.ttf")))?;
        let donor = fs::read(root.join(format!("font-sources/{heb}-donor.ttf")))?;
        let latin = Face::parse(&old, 0)?;
        let scale = f64::from(latin.units_per_em()) / f64::from(master.units_per_em());
        let actual = Face::parse(&new, 0)?;
        let original = FontRef::new(&old)?;
        let packed = FontRef::new(&new)?;
        let mut total = 0;
        for (combo, &ch) in &variants {
            let a = simple(&original, id(&latin, ch)?)?;
            let placed = outlines(&latin, ch)?;
            let b = simple(&packed, id(&actual, ch)?)?;
            let mut chars = combo.chars();
            let mut pos = count(&latin, chars.next().unwrap())?;
            assert_eq!(a.contours[..pos], b.contours[..pos], "{combo} {name}");
            for mark in chars {
                let end = pos + count(&master, mark)?;
                assert_source(&outlines(&master, mark)?, &placed[pos..end], scale, mark);
                assert_reflection(&a.contours[pos..end], &b.contours[pos..end], 1.);
                pos = end;
                total += 1;
            }
            assert_eq!(a.contours.len(), pos);
            assert_eq!(b.contours.len(), pos);
        }
        assert_eq!(total, 456);
        for cp in (0x0591..=0x05af).chain([0x05bd]) {
            let mark = char::from_u32(cp).unwrap();
            let custom = char::from_u32(0xea00 + cp - 0x0591).unwrap();
            let source = if Face::parse(&donor, 0)?.glyph_index(mark).is_some() {
                &donor
            } else {
                &ezra
            };
            let face = Face::parse(source, 0)?;
            let a = simple(&FontRef::new(source)?, id(&face, mark)?)?;
            // U+05AF is the Masora circle. The old builder copied accents
            // through U+05AE plus meteg, leaving this symbol in its Noto face.
            let noto;
            let reference = if cp == 0x05af {
                let style = if name == "trope-sans" {
                    "Sans"
                } else {
                    "Serif"
                };
                noto = fs::read(root.join(format!("font-sources/Noto{style}Hebrew-Regular.ttf")))?;
                &noto
            } else {
                &ezra
            };
            let reference_face = Face::parse(reference, 0)?;
            let source_scale =
                f64::from(face.units_per_em()) / f64::from(reference_face.units_per_em());
            assert_source(
                &outlines(&reference_face, mark)?,
                &outlines(&face, mark)?,
                source_scale,
                mark,
            );
            let b = simple(&packed, id(&actual, custom)?)?;
            let ratio = f32::from(actual.units_per_em()) / f32::from(face.units_per_em());
            assert_reflection(&a.contours, &b.contours, ratio);
        }
    }
    Ok(())
}
