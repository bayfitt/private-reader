use reader_gpu::*;
use std::sync::OnceLock;
fn fonts()->&'static Fonts{static F:OnceLock<Fonts>=OnceLock::new();F.get_or_init(||Fonts::load().unwrap())}
fn chapter()->Chapter{parse_chapter(include_bytes!("fixtures/proverbs-21.json"),entry("Proverbs",21).unwrap()).unwrap()}
fn c()->Layout{Layout{width:412.,height:892.,size:18.,density:1.,face:0,trope:true,hebrew_font:0,english_font:1,columns:[true;3],theme:0}}
fn geometry(d:&reading::Document)->Vec<(usize,usize,String,f32,f32,Vec<(usize,u16,f32,f32)>)>{d.items.iter().map(|i|(i.verse,i.track,i.placed.shape.text.clone(),i.placed.x,i.placed.scale_x,i.placed.shape.glyphs.iter().map(|g|(g.font,g.gid,g.x,g.y)).collect())).collect()}
#[test]
fn chapter_widths_stable_scroll_and_eligible_reflow_anchor(){
 let mut r=Reader::new(chapter(),17,c(),fonts()).unwrap();r.reading(reading::Options::default(),fonts(),r.header()).unwrap();let widths=r.document.as_ref().unwrap().widths;
 for delta in [100.,300.,-90.,170.,-210.]{r.move_scroll(delta);r.scene(fonts()).unwrap();assert_eq!(widths,r.document.as_ref().unwrap().widths);}
 let visible=r.visible.first().unwrap().reference.clone();let mut layout=r.layout;layout.width=700.;r.reflow_at(layout,fonts(),r.header()+30.).unwrap();r.scene(fonts()).unwrap();assert_ne!(r.document.as_ref().unwrap().widths,widths);assert!(r.visible.iter().any(|v|v.reference==visible));
 let d=r.document.as_ref().unwrap();assert_ne!(d.widths[0],d.widths[2]);
}
#[test]
fn missing_tracks_collapse_locally_without_overwriting_toggles(){
 let mut ch=chapter();ch.verses.truncate(3);let mut layout=c();
 ch.verses[1].hebrew.clear();ch.verses[1].plain.clear();ch.verses[1].display.clear();ch.verses[1].unavailable=Some("absent".into());
 let d=reading::build(&ch,layout,&reading::Options::default(),fonts()).unwrap();assert_eq!(layout.columns,[true;3]);assert_eq!(d.local_widths[0],d.local_widths[2]);assert_eq!(d.local_widths[1][1],0.);assert!(d.local_widths[1][2]>d.widths[2]);assert!(!d.items.iter().any(|x|x.verse==1&&x.track==1));
 for v in &mut ch.verses {v.hebrew.clear();v.plain.clear();v.display.clear();}let d=reading::build(&ch,layout,&reading::Options::default(),fonts()).unwrap();assert!(!d.enabled[1]);
 layout.columns=[false,true,false];let d=reading::build(&ch,layout,&reading::Options::default(),fonts()).unwrap();assert!(d.enabled[2]);assert_eq!(layout.columns,[false,true,false]);
 for mask in [[true,false,false],[false,false,true],[true,true,false]]{layout.columns=mask;let d=reading::build(&chapter(),layout,&reading::Options::default(),fonts()).unwrap();assert_eq!(d.enabled,mask);assert!(d.items.iter().filter(|x|x.track<3).all(|x|mask[x.track]));}
}
#[test]
fn magnify_exact_layout_inverse_hit_and_resize_reflows(){
 let mut r=Reader::new(chapter(),17,c(),fonts()).unwrap();r.reading(reading::Options::default(),fonts(),r.header()).unwrap();r.viewport(0.,true);let before=geometry(r.document.as_ref().unwrap());let widths=r.document.as_ref().unwrap().widths;let size=r.layout.size;let selected=r.selected;
 r.magnify(2.,180.,200.);assert_eq!(geometry(r.document.as_ref().unwrap()),before);assert_eq!(widths,r.document.as_ref().unwrap().widths);assert_eq!(size,r.layout.size);
 let d=r.document.as_ref().unwrap();let item=d.items.iter().find(|x|x.verse==selected&&x.track==0).unwrap();let x=(item.placed.x+(item.placed.shape.lo+item.placed.shape.hi)/2.)*2.+r.magnification.x;let y=(item.placed.baseline-r.scroll)*2.+r.magnification.y;r.tap_at(x,y);assert_eq!(selected,r.selected);
 r.magnification.reset();let mut layout=r.layout;layout.size=25.;r.reflow_at(layout,fonts(),200.).unwrap();assert_ne!(before,geometry(r.document.as_ref().unwrap()));
}
#[test]
fn spacing_changes_only_vertical_positions_and_clamps_stacked_ink(){
 for compression_limit in [Some(35), None]{for hf in [0,4,6]{let mut layout=c();layout.width=360.;layout.size=32.;layout.hebrew_font=hf;let mut opts=reading::Options{compression_limit,..Default::default()};let default=reading::build(&chapter(),layout,&opts,fonts()).unwrap();for spacing in [0,2]{opts.spacing=spacing;let d=reading::build(&chapter(),layout,&opts,fonts()).unwrap();assert_eq!(geometry(&d),geometry(&default));let(mut above,mut below)=(0f32,0f32);for i in &d.items{if i.track>=3{continue;}for g in &i.placed.shape.glyphs{let m=fonts().0[g.font].raster().unwrap().metrics_indexed(g.gid,i.placed.shape.size);if m.width>0{above=above.max(m.height as f32+m.ymin as f32-g.y);below=below.max(g.y-m.ymin as f32);}}}assert!(d.baseline>=above+below);}}}
}
#[test]
fn inline_numerals_narrow_fourteen_fifteen_sixteen_and_continuous_runs(){
 assert_eq!(reading::numeral(14),"י״ד");assert_eq!(reading::numeral(15),"ט״ו");assert_eq!(reading::numeral(16),"ט״ז");
 let mut ch=chapter();ch.verses=ch.verses[13..16].to_vec();let mut layout=c();layout.width=360.;layout.hebrew_font=6;
 for compression_limit in [Some(35), None]{let d=reading::build(&ch,layout,&reading::Options{compression_limit,..Default::default()},fonts()).unwrap();for num in ["כא.יד","כא.טו","כא.טז"]{assert!(d.items.iter().filter(|x|x.track==0).any(|x|x.placed.shape.text.contains(num)));}for h in d.items.iter().filter(|x| x.track == 0) {
    assert!(h.placed.scale_x > 0. && h.placed.scale_x <= 1.);
    for latin in d.items.iter().filter(|x| x.verse == h.verse && x.track == 1
        && (x.placed.baseline - h.placed.baseline).abs() < 0.01) {
        // Baselines stay paired. Reference labels can shrink independently;
        // a single body word may use the documented emergency floor when it
        // cannot fit naturally in the narrow lane.
        if latin.placed.color == layout.ink() {
            assert!(latin.placed.scale_x >= 0.35);
            if latin.placed.scale_x < 0.999 {
                assert_eq!(latin.placed.shape.text.split_whitespace().count(), 1);
            }
        }
    }
}
 for item in d.items.iter().filter(|item| item.track == 1) {
    let lane_right = layout.margin() + d.local_widths[item.verse][0]
        + layout.gap() + d.local_widths[item.verse][1];
    let ink_right = item.placed.x + item.placed.shape.hi * item.placed.scale_x;
    assert!(
        ink_right <= lane_right + 0.5,
        "transliteration marker/body geometry overflowed verse {}: {:?}, right {ink_right:.2}, lane {lane_right:.2}",
        item.verse,
        item.placed.shape.text
    );
 }
 }
 let mut small=ch.clone();for v in &mut small.verses{v.hebrew="אָב".into();v.h_words=vec!["אָב".into()];v.plain="av".into();v.display="av".into();v.l_display=vec!["av".into()];v.l_plain=vec!["av".into()];v.english=Some("father".into());v.unavailable=None;}
 layout.width=1000.;let d=reading::build(&small,layout,&reading::Options{..Default::default()},fonts()).unwrap();assert_eq!(d.starts[0],d.starts[1]);assert!(d.items.iter().all(|i|i.track!=3));
}
#[test]
fn legacy_verse_by_verse_preference_uses_continuous_layout() {
    let old: reading::Options = serde_json::from_str(r#"{"continuous":false}"#).unwrap();
    let current = reading::Options::default();
    assert_eq!(old, current);
    let chapter = chapter();
    assert_eq!(
        geometry(&reading::build(&chapter, c(), &old, fonts()).unwrap()),
        geometry(&reading::build(&chapter, c(), &current, fonts()).unwrap()),
    );
}

#[test]
fn source_controls_order_and_exact_color_are_preserved(){
 let text="הֲ\u{200d}ֽ הֲ\u{200c}ֽ הֽ\u{034f}ֲ";let sh=fonts().shape(text,6,54.,true).unwrap();assert_eq!(sh.text,text);assert!(sh.glyphs.iter().all(|g|g.gid!=0));assert_eq!(html_text(text).unwrap(),text);
 let mut layout=c();layout.theme=2;let d=reading::build(&chapter(),layout,&reading::Options{color:[0.,0.,1.],..Default::default()},fonts()).unwrap();assert!(d.items.iter().all(|i|matches!(i.placed.color,[0.,0.,1.,1.]|[0.,0.,0.72,1.])));
}
#[test]
fn mode_change_retains_visible_verse_anchor_and_raw_plain_copy(){let mut r=Reader::new(chapter(),17,c(),fonts()).unwrap();r.reading(reading::Options::default(),fonts(),r.header()).unwrap();let selected=r.current_reference().to_string();let raw=r.copy(1);let plain=r.copy(3);r.reading(reading::Options{..Default::default()},fonts(),r.header()+30.).unwrap();r.scene(fonts()).unwrap();assert!(r.visible.iter().any(|v|v.reference==selected));assert_eq!(r.copy(1),raw);assert_eq!(r.copy(3),plain);}
#[test]
fn native_library_scripts_and_undefined_private_glyph_preserve_source(){
 let mut ch=chapter();ch.entry.file=String::new();ch.verses.truncate(1);let v=&mut ch.verses[0];v.hebrew="بِسْمِ الله ϣ ܐܲ\u{034f} [\u{f0b7}]".into();v.plain.clear();v.display.clear();v.unavailable=Some("absent".into());v.english=None;let raw=v.hebrew.clone();
 let mut r=Reader::new_reading(ch,1,c(),reading::Options::default(),fonts()).unwrap();let scene=r.scene(fonts()).unwrap();assert!(!scene.text.is_empty());assert!(scene.text.iter().flat_map(|p|&p.shape.glyphs).all(|g|g.gid!=0));assert!(scene.text.iter().flat_map(|p|&p.shape.glyphs).any(|g|g.font>=7));assert_eq!(r.copy(0),raw);assert_eq!(r.copy(1),"");assert!(r.document.as_ref().unwrap().notices.iter().any(|s|s.contains("U+F0B7")));
}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn real_sil_placement_corpus_order_and_native_narrow_ink(){
 for (file,reference) in [("Psalms-packet.json","Psalms 85:7"),("II-Chronicles-packet.json","II Chronicles 32:15")]{let ch=library::parse_packet(&std::fs::read(regression_path(file)).unwrap()).unwrap();let v=ch.verses.iter().find(|v|v.reference==reference).unwrap();let raw=v.hebrew.clone();assert!(raw.contains('\u{05bd}'));let mut one=ch.clone();one.verses=vec![v.clone()];let mut layout=c();layout.hebrew_font=6;layout.size=54.;layout.width=320.;layout.columns=[true,false,false];let mut r=Reader::new_reading(one,1,layout,reading::Options{spacing:0,..Default::default()},fonts()).unwrap();let s=r.scene(fonts()).unwrap();assert_eq!(r.copy(0),raw);assert!(s.text.iter().all(|p|p.scale_x==1.));for p in &s.text{assert!(p.x+p.shape.lo>=layout.margin()-0.1);assert!(p.x+p.shape.hi<=layout.width-layout.margin()+0.1);}}
}
#[test]
fn magnified_header_transition_preserves_physical_word_and_atlas_scale(){
 let mut r=Reader::new_reading(chapter(),17,c(),reading::Options::default(),fonts()).unwrap();r.viewport(180.,false);r.move_scroll(700.);r.magnify(2.,200.,300.);let d=r.document.as_ref().unwrap();let p=d.items.iter().find(|p|p.placed.baseline>r.scroll).unwrap();let baseline=p.placed.baseline;let before=r.header()+(baseline-r.scroll)*r.magnification.scale+r.magnification.y;let size=r.layout.size;r.viewport(0.,true);let after=r.header()+(baseline-r.scroll)*r.magnification.scale+r.magnification.y;assert!((before-after).abs()<0.01);let scene=r.scene(fonts()).unwrap();assert_eq!(scene.body_transform.unwrap()[0],2.);assert!(scene.text.iter().all(|p|p.shape.size<=size));r.reading(reading::Options{spacing:2,..Default::default()},fonts(),250.).unwrap();assert_eq!(r.magnification.scale,2.);assert_eq!(r.layout.size,size);
}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn verified_commentary_expands_in_smaller_type_without_standalone_names(){
 let ch=library::parse_packet(&std::fs::read(regression_path("The-Wars-of-God-packet.json")).unwrap()).unwrap();let bytes=std::fs::read(regression_path("commentary-all.json")).unwrap();let comments=library::commentary(&ch,&bytes).unwrap();assert!(comments.len()>1);let opts=reading::Options{..Default::default()};let normal=reading::build(&ch,c(),&opts,fonts()).unwrap();let with=reading::build_comments(&ch,c(),&opts,fonts(),&comments).unwrap();assert_eq!(with.widths,normal.widths);assert!(with.height>normal.height);let expanded=with.items.iter().filter(|i|i.track==4).collect::<Vec<_>>();
 assert!(!expanded.is_empty());
 assert!(expanded.iter().all(|i|i.placed.shape.size<c().size&&comments.iter().all(|c|c.label!=i.placed.shape.text)));
 let anchor=ch.verses.iter().position(|v|comments.iter().any(|c|c.anchor==v.reference)).unwrap();
 let mut reader=Reader::new_reading(ch.clone(),anchor as u32+1,c(),opts.clone(),fonts()).unwrap();
 reader.set_commentary(comments.clone(),fonts()).unwrap();
 assert!(reader.document.as_ref().unwrap().items.iter().all(|i|i.track!=4));
 reader.toggle_commentary(fonts()).unwrap();
 assert!(reader.document.as_ref().unwrap().items.iter().any(|i|i.verse==anchor&&i.track==4));
 reader.toggle_commentary(fonts()).unwrap();
 assert!(reader.document.as_ref().unwrap().items.iter().all(|i|i.track!=4));
 assert_eq!(geometry(&normal),geometry(&reading::build_comments(&ch,c(),&opts,fonts(),&[]).unwrap()));let mut bad:serde_json::Value=serde_json::from_slice(&bytes).unwrap();bad[0]["link"]["sourceRef"]="Rashi on Genesis 1:1:1".into();assert!(library::commentary(&ch,&serde_json::to_vec(&bad).unwrap()).is_err());
 let omitted=std::fs::read(regression_path("commentary-no-content-snapshot.json")).unwrap();assert!(library::commentary(&ch,&omitted).unwrap().is_empty(),"Another populated leaf must not fill absent linked content");
}
#[test]
fn all_attested_hebrew_latin_and_section_labels_survive_both_modes_and_faces(){
 for (file,book,chno) in [(include_bytes!("fixtures/proverbs-21.json").as_slice(),"Proverbs",21),(include_bytes!("fixtures/genesis-1.json").as_slice(),"Genesis",1)]{
  let ch=parse_chapter(file,entry(book,chno).unwrap()).unwrap();for face in [0,1]{for compression_limit in [Some(35), None]{let mut layout=c();layout.face=face;let d=reading::build(&ch,layout,&reading::Options{compression_limit,..Default::default()},fonts()).unwrap();
   let compact=|s:String|s.chars().filter(|c|!c.is_whitespace()&&*c!='{'&&*c!='}').collect::<String>();
   for (index,v) in ch.verses.iter().enumerate(){for t in [0,1]{let text=d.items.iter().filter(|i|i.verse==index&&i.track==t&&i.placed.color==layout.ink()).map(|i|i.placed.shape.text.as_str()).collect::<String>();
    let expected=if t==0{v.hebrew.clone()}else{v.display.clone()};assert_eq!(compact(text),compact(expected),"{book} {} track {t} compression limit {compression_limit:?} face {face}",v.reference);
   }}
  }}
 }
}
#[test]
fn magnification_reuses_exact_atlas_entries_and_never_transforms_header(){
 let f=fonts();let body=Placed{shape:f.shape("abc",1,18.,false).unwrap(),x:40.,baseline:100.,scale_x:1.,color:[1.;4]};let header=Placed{shape:f.shape("Header",1,18.,false).unwrap(),x:8.,baseline:30.,scale_x:1.,color:[1.;4]};let mut scene=Scene{text:vec![body],overlay:vec![header],..Default::default()};let mut atlas=gpu::Atlas::new(512);let (before,_)=gpu::vertices(&scene,f,&mut atlas).unwrap();let entries=atlas.entries.len();scene.body_transform=Some([2.,-20.,10.,70.]);let (after,dirty)=gpu::vertices(&scene,f,&mut atlas).unwrap();assert!(!dirty);assert_eq!(entries,atlas.entries.len());assert_eq!(&before[3*48..],&after[3*48..]);assert!((after[0]-(before[0]*2.-20.)).abs()<0.01);assert!((after[1]-(70.+(before[1]-70.)*2.+10.)).abs()<0.01);
}

#[test]
fn adjustable_column_gap_counts_only_visible_columns() {
    let mut ch=chapter();
    ch.verses.truncate(4);
    ch.verses[1].english=None;
    ch.verses[2].english=None;
    ch.verses[2].plain.clear();
    ch.verses[2].display.clear();
    ch.verses[2].unavailable=Some("Unavailable".into());
    let layout=c();
    let usable=layout.width-2.*layout.margin();
    for compression_limit in [Some(35), None] {
        let compact=reading::build(&ch,layout,&reading::Options{compression_limit,column_gap_dp:0.,..Default::default()},fonts()).unwrap();
        let spaced=reading::build(&ch,layout,&reading::Options{compression_limit,column_gap_dp:26.,..Default::default()},fonts()).unwrap();
        assert_eq!(spaced.local_widths[0],spaced.local_widths[3]);
        assert_eq!(spaced.local_widths[1][2],0.);
        assert_eq!(spaced.local_widths[2][1],0.);
        assert_eq!(spaced.local_widths[2][2],0.);
        for (i,count) in [3,2,1,3].into_iter().enumerate() {
            assert!((compact.local_widths[i].iter().sum::<f32>()-usable).abs()<0.02);
            assert!((spaced.local_widths[i].iter().sum::<f32>()+26.*(count-1) as f32-usable).abs()<0.02);
        }
    }
}

#[test]
fn continuous_markers_start_with_their_verse_and_use_the_theme() {
    let mut ch=chapter();
    ch.verses.truncate(2);
    for v in &mut ch.verses {
        v.hebrew="אָב".into();
        v.h_words=vec!["אָב".into()];
        v.plain="av".into();
        v.display="av".into();
        v.l_display=vec!["av".into()];
        v.l_plain=vec!["av".into()];
        v.english=Some("father".into());
        v.unavailable=None;
    }
    let mut layout=c();
    layout.width=1200.;
    layout.theme=1;
    let options=reading::Options{..Default::default()};
    for paired in [true,false] {
        if !paired {
            for v in &mut ch.verses {v.unavailable=Some("Unpaired".into());}
        }
        let doc=reading::build(&ch,layout,&options,fonts()).unwrap();
        for (index,v) in ch.verses.iter().enumerate() {
            for track in 0..3 {
                let items=doc.items.iter().filter(|i|i.verse==index&&i.track==track).collect::<Vec<_>>();
                let expected=v.reference.rsplit(':').next().unwrap().parse::<usize>().unwrap();
                let label=if track==0{format!("כא.{}",reading::numeral(expected).replace(['׳','״'],""))}else{format!("21.{expected}")};
                let marker=items.first().unwrap();
                assert_eq!(marker.placed.shape.text.trim(),label);
                assert_eq!(marker.placed.color,[1.,0.86,0.,1.]);
                let body=items.get(1).unwrap();
                assert_eq!(body.placed.color,[1.;4]);
                assert_eq!(body.placed.baseline,marker.placed.baseline);
                let body_edge=body.placed.x+if track==0{body.placed.shape.hi}else{body.placed.shape.lo};
                let marker_edge=marker.placed.x+if track==0{marker.placed.shape.lo}else{marker.placed.shape.hi};
                assert!(if track==0{marker_edge>=body_edge-1.}else{marker_edge<=body_edge+1.});
                assert!(marker.placed.shape.glyphs.iter().enumerate().any(|(a,g)| {
                    marker.placed.shape.glyphs.iter().skip(a+1).any(|other|
                        g.gid==other.gid&&g.cluster==other.cluster&&(g.x-other.x).abs()>0.01)
                }));
            }
        }
        assert_eq!(doc.starts[0],doc.starts[1]);
    }
    layout.theme=2;
    let red=reading::build(&ch,layout,&options,fonts()).unwrap();
    assert!(red.items.iter().all(|i|i.placed.color==[1.,0.,0.,1.]));
}

#[test]
fn narrow_english_marker_stays_with_the_start_of_the_verse() {
    let mut layout=c();
    layout.width=824.;
    layout.size=36.;
    layout.density=2.;
    layout.hebrew_font=6;
    layout.theme=1;
    let ch=chapter();
    let doc=reading::build(&ch,layout,&reading::Options{..Default::default()},fonts()).unwrap();
    let verse=ch.verses.iter().position(|v|v.reference.ends_with(":13")).unwrap();
    let items=doc.items.iter().filter(|i|i.verse==verse&&i.track==2).collect::<Vec<_>>();
    assert_eq!(items[0].placed.shape.text,"21.13");
    assert_eq!(items[0].placed.baseline,items[1].placed.baseline);
    assert!(!items[1].placed.shape.text.trim().is_empty());
}


#[test]
fn translations_start_with_their_own_verse_and_hebrew_meets_its_right_edge() {
    let mut ch=chapter();
    ch.verses.truncate(4);
    // Different line counts on neighboring verses, with a collapsed middle track.
    ch.verses[0].english=Some("A longer translation with differently sized words. ".repeat(6));
    ch.verses[1].display.clear();
    ch.verses[1].plain.clear();
    ch.verses[1].unavailable=Some("No transliteration".into());
    ch.verses[2].english=Some("Short.".into());
    for compression_limit in [Some(35), None] {
        let layout=c();
        let doc=reading::build(&ch,layout,&reading::Options{compression_limit,..Default::default()},fonts()).unwrap();
        for i in 0..ch.verses.len() {
            let items=|track|doc.items.iter().filter(move |item|item.verse==i&&item.track==track);
            let first=|track|items(track).map(|item|item.placed.baseline).fold(f32::INFINITY,f32::min);
            assert!((first(0)-first(2)).abs()<0.01);
            if i == 0 {
                let last = |track| items(track).map(|item| item.placed.baseline).fold(0., f32::max);
                let scales: Vec<_> = items(2).map(|item| item.placed.scale_x).collect();
                assert!(scales.len() > 1);
                assert!(scales.iter().all(|scale| (scale - scales[0]).abs() < 0.0001));
                if compression_limit.is_some() {
                    assert!(last(2) > last(0));
                } else {
                    assert!((last(2) - last(0)).abs() < 0.01);
                }
            }
            assert!(items(2).all(|item|item.placed.x+item.placed.shape.hi*item.placed.scale_x<=layout.width-layout.margin()+0.5));
            assert!(items(0).any(|item|
                item.placed.x+item.placed.shape.hi*item.placed.scale_x<=layout.margin()+doc.local_widths[i][0]+0.5));
            if i+1<ch.verses.len() {
                assert!(items(2).all(|item|item.placed.baseline<=first_for(&doc,i+1)));
            }
        }
    }
    fn first_for(doc:&reading::Document,verse:usize)->f32 {
        doc.items.iter().filter(|item|item.verse==verse&&item.track==0)
            .map(|item|item.placed.baseline).fold(f32::INFINITY,f32::min)
    }
}


#[test]
fn emergency_transliteration_stays_paired_and_reports_selected_cap() {
    let mut ch = chapter();
    ch.verses.truncate(1);
    {
        let verse = &mut ch.verses[0];
        verse.hebrew = "אָב־בֵּן".into();
        verse.h_words = vec!["אָב־בֵּן".into()];
        verse.plain = "extraordinaryreadingword".into();
        verse.display = verse.plain.clone();
        verse.l_plain = vec![verse.plain.clone()];
        verse.l_display = vec![verse.display.clone()];
        verse.english = Some("and".into());
        verse.unavailable = None;
    }
    let expected_display = ch.verses[0].display.clone();

    let mut layout = c();
    layout.width = 320.;
    layout.columns = [true, true, false];
    let doc = reading::build(&ch, layout, &reading::Options::default(), fonts()).unwrap();
    let hebrew = doc
        .items
        .iter()
        .find(|item| item.verse == 0 && item.track == 0 && item.placed.color == layout.ink())
        .unwrap();
    let latin = doc
        .items
        .iter()
        .find(|item| item.verse == 0 && item.track == 1 && item.placed.color == layout.ink())
        .unwrap();
    assert!((hebrew.placed.baseline - latin.placed.baseline).abs() < 0.01);
    assert!(latin.placed.scale_x >= 0.35 && latin.placed.scale_x < 1.);
    assert_eq!(latin.placed.shape.text.trim(), expected_display);
    assert!(doc.notices.iter().any(|notice| {
        notice == "A long transliteration word exceeded its selected compression limit so it could stay paired with the Hebrew row."
    }));
}

#[test]
fn independent_latin_compression_preserves_pointed_text_and_respects_each_limit() {
    let mut ch = chapter();
    ch.verses.truncate(5);
    let mut layout = c();
    layout.width = 355.;
    layout.size = 21.;
    layout.hebrew_font = 6;
    let compact = |s: &str| s.chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '{' | '}'))
        .collect::<String>();
    for columns in [[true; 3], [false, true, true], [false, true, false]] {
        layout.columns = columns;
        for limit in [Some(0_u8), Some(17), Some(65), None] {
            let mut observed_compression = false;
            let mut observed_emergency_scale = false;
            let options: reading::Options = serde_json::from_value(serde_json::json!({
                "compression_limit": 35, "transliteration_compression_limit": limit
            })).unwrap();
            assert_eq!(options.compression_limit, Some(35));
            assert_eq!(options.transliteration_compression_limit, limit);
            let doc = reading::build(&ch, layout, &options, fonts()).unwrap();
            let min = limit.map_or(0., |n| 1. - f32::from(n) / 100.);
            for (n, verse) in ch.verses.iter().enumerate() {
                let mut text = String::new();
                for item in doc.items.iter().filter(|i| i.verse == n && i.track == 1) {
                    let line = &item.placed;
                    assert!(line.scale_x > 0. && line.scale_x <= 1.);
                    if line.color == layout.ink() {
                        if line.scale_x + 0.0001 < min {
                            assert!(line.scale_x + 0.0001 >= 0.35);
                            assert_eq!(
                                line.shape.text.split_whitespace().count(),
                                1,
                                "only one indivisible transliteration word may use the emergency scale"
                            );
                            observed_emergency_scale = true;
                        } else {
                            observed_compression |= line.scale_x < 0.999;
                        }
                        text.push_str(&line.shape.text);
                    }
                }
                assert_eq!(compact(&text), compact(&verse.display), "section {n}, limit {limit:?}");
            }
            if limit == Some(0) {
                assert!(!observed_compression, "the 0% cap should keep body text natural");
            } else {
                assert!(observed_compression, "no body line compressed with {columns:?}");
            }
            if observed_emergency_scale {
                assert!(doc.notices.iter().any(|notice| {
                    notice == "A long transliteration word exceeded its selected compression limit so it could stay paired with the Hebrew row."
                }));
            }
        }
    }
}

#[test]
fn english_overflow_uses_the_same_scale_as_the_verse() {
    let mut chapter = chapter();
    let verse = &mut chapter.verses[0];
    verse.english = Some("One calculated long translation with naturally separated words. ".repeat(8));
    chapter.verses.truncate(1);
    let body = r#"{"english_compression":"per_line","compression_limit":35,"english_hyphenation":true}"#;
    let options: reading::Options = serde_json::from_str(body).unwrap();
    let doc = reading::build(&chapter, c(), &options, fonts()).unwrap();
    let hebrew_end = doc.items.iter().filter(|item| item.track == 0)
        .map(|item| item.placed.baseline).fold(0., f32::max);
    let english = doc.items.iter().filter(|item| item.track == 2).collect::<Vec<_>>();
    let scale = english.first().unwrap().placed.scale_x;
    assert!((0.65..1.).contains(&scale), "Expected compression, got {scale}");
    assert!(english.iter().any(|item| item.placed.baseline > hebrew_end));
    assert!(english.iter().all(|item| item.placed.scale_x == scale));
}


fn regression_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("READER_TEST_PACKETS_DIR")
        .expect("Set READER_TEST_PACKETS_DIR"))
        .join("combined-entry")
        .join(name)
}
