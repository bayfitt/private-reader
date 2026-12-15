//! Offline, deterministic custom Latin faces. Preserve the original Reader
//! letter outlines, advance widths, and private-use character assignments.
//! The only mirrored contours are the Ezra cantillation marks.
#![forbid(unsafe_code)]
mod layout;
#[cfg(test)]
mod tests;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};
use ttf_parser::{Face, GlyphId as Id, OutlineBuilder};
use write_fonts::{
    FontBuilder, dump_table,
    from_obj::{FromTableRef, ToOwnedTable},
    read::{FontRef, TableProvider, tables::glyf::CurvePoint},
    tables::{
        cmap::Cmap,
        glyf::{Contour, SimpleGlyph},
        head::Head,
        hhea::Hhea,
        maxp::Maxp,
        os2::Os2,
    },
    types::{GlyphId, Tag},
};

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn id(face: &Face<'_>, ch: char) -> Result<u16> {
    Ok(face
        .glyph_index(ch)
        .with_context(|| format!("missing U+{:04X}", ch as u32))?
        .0)
}
struct Count(usize);
impl OutlineBuilder for Count {
    fn move_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}
fn count(face: &Face<'_>, ch: char) -> Result<usize> {
    let mut counter = Count(0);
    face.outline_glyph(Id(id(face, ch)?), &mut counter)
        .context("glyph lacks outline")?;
    Ok(counter.0)
}
fn simple(font: &FontRef<'_>, gid: u16) -> Result<SimpleGlyph> {
    match font
        .loca(None)?
        .get_glyf(GlyphId::new(gid.into()), &font.glyf()?)?
    {
        Some(write_fonts::read::tables::glyf::Glyph::Simple(g)) => {
            Ok(SimpleGlyph::from_table_ref(&g))
        }
        _ => anyhow::bail!("expected decomposed glyph {gid}"),
    }
}

/// Reflect each mark around its own bounds. Reversing point order preserves
/// contour winding, including the counters in multicomponent marks.
fn reflect(group: &mut [Contour]) -> Result<()> {
    let xs = || group.iter().flat_map(Contour::iter).map(|p| i32::from(p.x));
    let center_twice = xs().min().context("empty mark")? + xs().max().context("empty mark")?;
    for c in group {
        let mut points: Vec<CurvePoint> = c.iter().copied().collect();
        for p in &mut points {
            p.x = (center_twice - i32::from(p.x)).try_into()?;
        }
        points.reverse();
        *c = Contour::from(points);
    }
    Ok(())
}
fn original_maps(face: &Face<'_>) -> Result<BTreeMap<char, GlyphId>> {
    let mut all = BTreeMap::new();
    for sub in face.tables().cmap.context("cmap")?.subtables {
        if sub.is_unicode() {
            sub.codepoints(|cp| {
                if let Some(ch) = char::from_u32(cp)
                    && let Some(g) = face.glyph_index(ch)
                {
                    all.insert(ch, GlyphId::new(g.0.into()));
                }
            });
        }
    }
    Ok(all)
}

fn append(glyf: &mut Vec<u8>, loca: &mut Vec<u8>, raw: &[u8]) -> Result<()> {
    loca.extend_from_slice(&u32::try_from(glyf.len())?.to_be_bytes());
    glyf.extend(raw);
    glyf.resize(glyf.len().next_multiple_of(4), 0);
    Ok(())
}
fn original<'a>(face: &'a Face<'_>, name: &[u8; 4]) -> Result<&'a [u8]> {
    face.raw_face()
        .table(ttf_parser::Tag::from_bytes(name))
        .context("missing table")
}
fn make(
    latin: &[u8],
    hebrew: &[u8],
    ezra: &[u8],
    variants: &BTreeMap<String, char>,
) -> Result<Vec<u8>> {
    let face = Face::parse(latin, 0)?;
    let donor = Face::parse(hebrew, 0)?;
    let master = Face::parse(ezra, 0)?;
    let src = FontRef::new(latin)?;
    let he = FontRef::new(hebrew)?;
    let mut map = original_maps(&face)?;
    let old_count = face.number_of_glyphs();
    let mut changes = BTreeMap::new();
    let mut groups = 0;
    for (sequence, &code) in variants {
        let mut chars = sequence.chars();
        let base = chars.next().context("empty sequence")?;
        let gid = id(&face, code)?;
        let mut glyph = simple(&src, gid)?;
        ensure!(glyph.instructions.is_empty(), "hinted custom glyph");
        let mut offset = count(&face, base)?;
        for m in chars {
            ensure!(
                matches!(m, '\u{0591}'..='\u{05af}' | '\u{05bd}'),
                "unexpected mark"
            );
            let end = offset + count(&master, m)?;
            reflect(
                glyph
                    .contours
                    .get_mut(offset..end)
                    .with_context(|| format!("mark bounds {sequence}"))?,
            )?;
            offset = end;
            groups += 1;
        }
        ensure!(
            offset == glyph.contours.len(),
            "unaccounted contours in {sequence}"
        );
        ensure!(
            changes.insert(gid, glyph).is_none(),
            "duplicate private assignment"
        );
    }
    let before = original(&face, b"glyf")?;
    let previous = src.loca(None)?;
    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    let mut metrics = Vec::new();
    for g in 0..old_count {
        if let Some(new) = changes.get(&g) {
            append(&mut glyf, &mut loca, &dump_table(new)?)?;
        } else {
            // Preserve all hinting and all non-trope glyph programs verbatim.
            let start = previous.get_raw(g as usize).context("glyph offset")? as usize;
            let end = previous.get_raw(g as usize + 1).context("glyph end")? as usize;
            append(
                &mut glyf,
                &mut loca,
                before.get(start..end).context("source bounds")?,
            )?;
        }
        metrics.extend(
            face.glyph_hor_advance(Id(g))
                .context("advance")?
                .to_be_bytes(),
        );
        metrics.extend(
            face.glyph_hor_side_bearing(Id(g))
                .context("bearing")?
                .to_be_bytes(),
        );
    }
    let mut head: Head = src.head()?.to_owned_table();
    let mut hhea: Hhea = src.hhea()?.to_owned_table();
    let mut maxp: Maxp = src.maxp()?.to_owned_table();
    let mut os: Os2 = src.os2()?.to_owned_table();
    let mut marks = BTreeMap::new();
    // These private combining glyphs serve the less common graphemes where
    // the original English faces provided no fixed letter-and-mark variant.
    for cp in (0x0591..=0x05af).chain([0x05bd]) {
        let key = char::from_u32(0xea00 + cp - 0x0591).unwrap();
        let ch = char::from_u32(cp).unwrap();
        let (from, bytes) = if donor.glyph_index(ch).is_some() {
            (&donor, &he)
        } else {
            (&master, &FontRef::new(ezra)?)
        };
        let mut mark = simple(bytes, id(from, ch)?)?;
        let scale = f32::from(face.units_per_em()) / f32::from(from.units_per_em());
        if scale != 1.0 {
            for c in &mut mark.contours {
                let mut points: Vec<CurvePoint> = c.iter().copied().collect();
                for p in &mut points {
                    p.x = (f32::from(p.x) * scale).round() as i16;
                    p.y = (f32::from(p.y) * scale).round() as i16;
                }
                *c = Contour::from(points);
            }
        }
        mark.instructions.clear();
        reflect(&mut mark.contours)?;
        mark.recompute_bounding_box();
        let gid = maxp.num_glyphs;
        maxp.num_glyphs = gid.checked_add(1).context("glyph limit")?;
        ensure!(
            map.insert(key, GlyphId::new(gid.into())).is_none(),
            "occupied private mark"
        );
        metrics.extend(0u16.to_be_bytes());
        metrics.extend(mark.bbox.x_min.to_be_bytes());
        head.x_min = head.x_min.min(mark.bbox.x_min);
        head.x_max = head.x_max.max(mark.bbox.x_max);
        head.y_max = head.y_max.max(mark.bbox.y_max);
        head.y_min = head.y_min.min(mark.bbox.y_min);
        append(&mut glyf, &mut loca, &dump_table(&mark)?)?;
        marks.insert(gid, mark.bbox);
    }
    loca.extend(u32::try_from(glyf.len())?.to_be_bytes());
    head.index_to_loc_format = 1;
    head.checksum_adjustment = 0;
    hhea.number_of_h_metrics = maxp.num_glyphs;
    layout::metrics(&mut hhea, &mut os, &head)?;
    let (gdef, gpos) = layout::tables(&src, &face, &map, &marks)?;
    let cmap = Cmap::from_mappings(map)?;
    let mut post = original(&face, b"post")?[..32].to_vec();
    post[..4].copy_from_slice(&0x30000u32.to_be_bytes());
    let mut builder = FontBuilder::new();
    builder
        .add_table(&head)?
        .add_table(&hhea)?
        .add_table(&maxp)?
        .add_table(&os)?
        .add_table(&cmap)?
        .add_table(&gdef)?
        .add_table(&gpos)?
        .add_raw(Tag::new(b"glyf"), glyf)
        .add_raw(Tag::new(b"loca"), loca)
        .add_raw(Tag::new(b"hmtx"), metrics)
        .add_raw(Tag::new(b"post"), post)
        .copy_missing_tables(src);
    let result = builder.build();
    let out = FontRef::new(&result)?;
    for (gid, expected) in &changes {
        ensure!(
            simple(&out, *gid)? == *expected,
            "glyph changed during serialization"
        );
    }
    println!(
        "{} English composites, {groups} mark reflections, {} custom fallback marks, {} bytes",
        changes.len(),
        marks.len(),
        result.len()
    );
    Ok(result)
}

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let generate = match std::env::args().nth(1).as_deref() {
        Some("--write") => true,
        None | Some("--check") => false,
        _ => anyhow::bail!("expected --check or --write"),
    };
    let ezra = fs::read(root.join("fonts/ezra-sil-sr.ttf"))?;
    let variants = serde_json::from_slice(&fs::read(root.join("variants.json"))?)?;
    let mut pins: Vec<Value> = serde_json::from_slice(&fs::read(root.join("fonts.json"))?)?;
    let mut outputs = vec![];
    // These are historical contour sources for the Latin faces only. Changing
    // the Reader's Hebrew typeface must never change the Latin glyphs.
    for (name, heb, hash, donor_hash) in [
        (
            "trope-sans",
            "hebrew",
            "edee0bcbf83ee8c6864c81079e18e089c302b1792ecf12ba8d496222264fb83c",
            "adf11ab094aefd84038ae7a0d9c0b03d00cc0646f990fd1a9e89351fb187deab",
        ),
        (
            "trope-serif",
            "hebrew-serif",
            "3ab7290f723a718ebea5ae6f8570b6f49b5682589dbd1d5fe2255eddbe565b63",
            "50272f3bccdd06117997e8048429caf799c82fa1c58ec5d2186503b13ee0d056",
        ),
    ] {
        let old = format!("font-sources/{name}-original.ttf");
        let latin = fs::read(root.join(&old))?;
        ensure!(sha(&latin) == hash, "wrong source for {name}");
        let path = format!("font-sources/{heb}-donor.ttf");
        let donor = fs::read(root.join(&path))?;
        ensure!(sha(&donor) == donor_hash, "wrong donor for {name}");
        let bytes = make(&latin, &donor, &ezra, &variants).context(name)?;
        let pin = pins
            .iter_mut()
            .find(|v| v["id"] == name)
            .context("missing pin")?;
        pin["sources"] = json!([old, path, "fonts/ezra-sil-sr.ttf", "variants.json"]);
        pin["sha256"] = json!(sha(&bytes));
        pin["bytes"] = json!(bytes.len());
        outputs.push((root.join(format!("fonts/{name}.ttf")), bytes));
    }
    let mut record = serde_json::to_vec_pretty(&pins)?;
    record.push(b'\n');
    outputs.push((root.join("fonts.json"), record));
    for (path, bytes) in outputs {
        if generate {
            fs::write(path, bytes)?;
        } else {
            ensure!(fs::read(&path)? == bytes, "different {}", path.display());
        }
    }
    Ok(())
}
