//! Supply native mark attachments for arbitrary Latin clusters. Preserve the
//! existing kerning, language systems and mark features of the pinned faces.
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
use ttf_parser::{Face, GlyphId as Id};
use write_fonts::{
    from_obj::ToOwnedTable,
    read::{FontRef, TableProvider},
    tables::{
        gdef::Gdef,
        glyf::Bbox,
        gpos::{
            Gpos, PositionLookup,
            builders::{AnchorBuilder as Anchor, MarkToBaseBuilder, MarkToMarkBuilder},
        },
        head::Head,
        hhea::Hhea,
        layout::{
            ClassDef, Feature, FeatureRecord, LangSys, Lookup, LookupFlag, Script, ScriptRecord,
            builders::Builder,
        },
        os2::Os2,
        variations::ivs_builder::VariationStoreBuilder,
    },
    types::{GlyphId, GlyphId16, Tag},
};

fn mid(low: i16, high: i16) -> i16 {
    ((low as i32 + high as i32) / 2) as i16
}

pub fn metrics(h: &mut Hhea, os: &mut Os2, head: &Head) -> Result<()> {
    // Rounding up protects a two-mark stack at small rendering sizes. The
    // Reader computes ink extents independently for each rendered line.
    let pad = i32::from(head.units_per_em) / 5;
    let ascent = i16::try_from(i32::from(h.ascender.to_i16()) + pad)?.max(head.y_max);
    let desc = i16::try_from(i32::from(h.descender.to_i16()) - pad)?.min(head.y_min);
    h.ascender = ascent.into();
    h.descender = desc.into();
    os.us_win_ascent = os.us_win_ascent.max(ascent.try_into()?);
    os.us_win_descent = os.us_win_descent.max(desc.unsigned_abs());
    os.s_typo_ascender = os.s_typo_ascender.max(ascent);
    os.s_typo_descender = os.s_typo_descender.min(desc);
    Ok(())
}

fn for_lang(pos: &mut Gpos, script: Tag, feature: Tag, index: u16) -> Result<()> {
    let records = &mut pos.feature_list.feature_records;
    let scripts = &mut pos.script_list.script_records;
    if !scripts.iter().any(|v| v.script_tag == script) {
        scripts.push(ScriptRecord::new(
            script,
            Script::new(Some(LangSys::new(vec![])), vec![]),
        ));
        scripts.sort_by_key(|s| s.script_tag);
    }
    if !records.iter().any(|v| v.feature_tag == feature) {
        // The two font inputs have these feature tags already. Keep insertion
        // correct for faces where one of the tags was absent.
        let insert = records.partition_point(|r| r.feature_tag < feature);
        for r in scripts.iter_mut() {
            let entry = r.script.as_mut();
            for lang in entry.default_lang_sys.as_mut().into_iter().chain(
                entry
                    .lang_sys_records
                    .iter_mut()
                    .map(|r| r.lang_sys.as_mut()),
            ) {
                if lang.required_feature_index != u16::MAX
                    && usize::from(lang.required_feature_index) >= insert
                {
                    lang.required_feature_index += 1;
                }
                for value in &mut lang.feature_indices {
                    if usize::from(*value) >= insert {
                        *value += 1;
                    }
                }
            }
        }
        records.insert(
            insert,
            FeatureRecord::new(feature, Feature::new(None, vec![index])),
        );
    }
    let matching: Vec<_> = records
        .iter_mut()
        .enumerate()
        .filter(|(_, r)| r.feature_tag == feature)
        .map(|(i, r)| {
            let list = &mut r.feature.lookup_list_indices;
            if !list.contains(&index) {
                list.push(index);
            }
            i as u16
        })
        .collect();
    let s = scripts
        .iter_mut()
        .find(|s| s.script_tag == script)
        .context("missing script")?
        .script
        .as_mut();
    if s.default_lang_sys.as_ref().is_none() {
        s.default_lang_sys = Some(LangSys::new(vec![])).into();
    }
    for lang in s
        .default_lang_sys
        .as_mut()
        .into_iter()
        .chain(s.lang_sys_records.iter_mut().map(|r| r.lang_sys.as_mut()))
    {
        if !lang.feature_indices.iter().any(|i| matching.contains(i)) {
            lang.feature_indices.push(matching[0]);
            lang.feature_indices.sort_unstable();
        }
    }
    Ok(())
}

pub fn tables(
    src: &FontRef<'_>,
    face: &Face<'_>,
    map: &BTreeMap<char, GlyphId>,
    marks: &BTreeMap<u16, Bbox>,
) -> Result<(Gdef, Gpos)> {
    let mut gdef: Gdef = src.gdef()?.to_owned_table();
    let mut pos: Gpos = src.gpos()?.to_owned_table();
    let mut classes: BTreeMap<GlyphId16, u16> = gdef
        .glyph_class_def
        .as_ref()
        .context("GDEF classes")?
        .iter()
        .collect();
    let mut base = MarkToBaseBuilder::default();
    let mut stack = MarkToMarkBuilder::default();
    let gap = (face.units_per_em() as i16 * 7) / 100;
    for (&g, bb) in marks {
        let gid = GlyphId16::new(g);
        classes.insert(gid, 3);
        let above = bb.y_min > 0;
        let side = if above { "above" } else { "below" };
        let x = mid(bb.x_min, bb.x_max);
        let join = Anchor::new(x, if above { bb.y_min } else { bb.y_max });
        base.insert_mark(gid, side, join.clone())?;
        stack.insert_mark1(gid, side, join)?;
        stack.insert_mark2(
            gid,
            side,
            Anchor::new(
                x,
                if above {
                    bb.y_max + gap
                } else {
                    bb.y_min - gap
                },
            ),
        );
    }
    let mut done = BTreeSet::new();
    for (&ch, &g) in map {
        let id = u16::try_from(g.to_u32())?;
        if !done.insert(id) || marks.contains_key(&id) {
            continue;
        }
        let Some(b) = face.glyph_bounding_box(Id(id)) else {
            continue;
        };
        let gid = GlyphId16::new(id);
        let x = mid(b.x_min, b.x_max);
        if classes.get(&gid) == Some(&3) {
            let above = b.y_min > 0;
            let side = if above { "above" } else { "below" };
            stack.insert_mark2(
                gid,
                side,
                Anchor::new(x, if above { b.y_max + gap } else { b.y_min - gap }),
            );
        } else if ch.is_alphabetic() || ('\u{e800}'..='\u{e958}').contains(&ch) {
            classes.entry(gid).or_insert(1);
            base.insert_base(gid, "above", Anchor::new(x, b.y_max + gap));
            base.insert_base(gid, "below", Anchor::new(x, b.y_min - gap));
        }
    }
    let classes: ClassDef = classes.into_iter().collect();
    gdef.glyph_class_def = Some(classes).into();
    let mut vs = VariationStoreBuilder::new(0);
    for (feature, lookup) in [
        (
            *b"mark",
            PositionLookup::MarkToBase(Lookup::new(LookupFlag::empty(), base.build(&mut vs))),
        ),
        (
            *b"mkmk",
            PositionLookup::MarkToMark(Lookup::new(LookupFlag::empty(), stack.build(&mut vs))),
        ),
    ] {
        let index = u16::try_from(pos.lookup_list.lookups.len())?;
        pos.lookup_list.lookups.push(lookup.into());
        for system in [b"DFLT", b"latn"] {
            for_lang(&mut pos, Tag::new(system), Tag::new(&feature), index)?;
        }
    }
    ensure!(vs.is_empty(), "unexpected variation data");
    Ok((gdef, pos))
}
