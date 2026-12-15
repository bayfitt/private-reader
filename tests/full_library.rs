use reader_gpu::*;
use serde_json::Value;
use std::{fs,path::PathBuf,sync::OnceLock};
fn fonts()->&'static Fonts {static F:OnceLock<Fonts>=OnceLock::new();F.get_or_init(||Fonts::load().unwrap())}
fn packet(case:usize)->Vec<u8>{fs::read(PathBuf::from(std::env::var_os("READER_TEST_PACKETS_DIR").expect("Set READER_TEST_PACKETS_DIR")).join(format!("entry-{case}/packet.json"))).expect("Run the production LibraryEntryProof first")}
fn layout(width:f32,face:usize)->Layout {Layout{width,height:892.,size:18.,density:1.,face,trope:true,hebrew_font:if face==0{0}else{4},english_font:if face==0{1}else{5},columns:[true;3],theme:0}}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn actual_library_entry_packets_layout_copy_and_missing_cells(){
 for case in 1..=7 {let chapter=library::parse_packet(&packet(case)).unwrap();
  for face in 0..2 {for width in [360.,412.,840.] {
   let mut reader=Reader::new(chapter.clone(),1,layout(width,face),fonts()).unwrap();
   for (index,verse) in chapter.verses.iter().enumerate(){
    reader.selected=index;
    assert_eq!(reader.copy(0),verse.hebrew);assert_eq!(reader.copy(2),verse.english.clone().unwrap_or_default());assert_eq!(reader.copy(3),verse.plain);
    let plan=plan_verse(verse,index,fonts(),reader.layout).unwrap();let mut scene=Scene::default();place_plan(&mut scene,&plan,0.,fonts(),reader.layout,false).unwrap();
    assert!(!scene.text.iter().any(|p|p.shape.text.contains("Transliteration unavailable")||p.shape.text=="Not attested"));
    for p in &scene.text {assert!(p.x+p.shape.lo*p.scale_x>=-0.1);assert!(p.x+p.shape.hi*p.scale_x<=width+0.1,"case {case} {}",verse.reference);if p.shape.font==reader.layout.hebrew_font {assert_eq!(p.scale_x,1.);}}
    if verse.plain.is_empty(){assert!(plan.rows.is_empty());assert!(!plan.source.iter().any(|p|p.shape.font==reader.layout.font()));}
   }
   for _ in 0..20 {reader.move_scroll(170.);reader.scene(fonts()).unwrap();}
   reader.move_scroll(-100000.);reader.scene(fonts()).unwrap();assert_eq!(reader.scroll,0.);
  }}
 }
}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn missing_proof_uses_the_existing_pointed_source_without_changing_it(){
 let bytes=packet(3);let original=library::parse_packet(&bytes).unwrap();let mut p:Value=serde_json::from_slice(&bytes).unwrap();p["proofs"]=serde_json::json!([]);let no_proof=serde_json::to_vec(&p).unwrap();
 let local=library::parse_packet(&no_proof).unwrap();
 let verified_only=library::verify_packet(&no_proof).unwrap();
 assert!(original.verses.iter().any(|v|!v.plain.is_empty()));
 assert!(local.verses.iter().any(|v|!v.plain.is_empty()));
 for ((a,b),without) in original.verses.iter().zip(&local.verses).zip(&verified_only.verses){
    assert_eq!(a.hebrew,b.hebrew);
    assert_eq!(a.english,b.english);
    assert_eq!(b.h_words.len(),b.l_plain.len());
    assert!(without.plain.is_empty());
 }
}
#[test]
fn immersive_viewport_does_not_reflow_or_jump_visible_content(){
 let chapter=parse_chapter(include_bytes!("fixtures/proverbs-21.json"),entry("Proverbs",21).unwrap()).unwrap();let mut r=Reader::new(chapter,17,layout(412.,0),fonts()).unwrap();r.viewport(210.,false);r.move_scroll(500.);r.scene(fonts()).unwrap();
 let text_before=r.scene(fonts()).unwrap().text.iter().map(|p|(p.shape.text.clone(),p.baseline)).collect::<Vec<_>>();let old=r.scroll;
 r.viewport(0.,true);assert!((r.scroll-(old-210.-r.layout.size*1.45)).abs()<0.01);let hidden=r.scene(fonts()).unwrap();assert!(hidden.overlay.is_empty()&&hidden.clip_top==0.);
 for (text,y) in &text_before {assert!(hidden.text.iter().any(|p|&p.shape.text==text&&(p.baseline-y).abs()<0.01));}
 r.viewport(210.,false);assert!((r.scroll-old).abs()<0.01);assert!(!r.scene(fonts()).unwrap().overlay.is_empty());
}
#[test]
fn paired_block_uses_left_inset_without_script_deformation(){
 let chapter=parse_chapter(include_bytes!("fixtures/proverbs-21.json"),entry("Proverbs",21).unwrap()).unwrap();
 for face in 0..2 {let c=layout(412.,face);let p=plan_verse(&chapter.verses[16],16,fonts(),c).unwrap();assert!(p.error.is_none());let mut scene=Scene::default();place_plan(&mut scene,&p,0.,fonts(),c,false).unwrap();let hs=scene.text.iter().filter(|p|p.shape.font==c.hebrew_font&&p.shape.size==c.size).collect::<Vec<_>>();let left=hs.iter().map(|p|p.x+p.shape.lo).fold(f32::INFINITY,f32::min);assert!((left-c.margin()).abs()<0.01);assert!(hs.iter().all(|p|p.scale_x==1.));for row in &p.rows{assert_eq!(std::iter::once(row.h.text.as_str()).chain(row.continuation.iter().map(|(h,_)|h.text.as_str())).collect::<String>(),row.hebrew);assert_eq!(std::iter::once(row.l.text.as_str()).chain(row.continuation.iter().map(|(_,l)|l.text.as_str())).collect::<String>(),row.latin);}}
}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn metadata_and_reference_identity_fail_closed(){
 let bytes=packet(1);let mut p:Value=serde_json::from_slice(&bytes).unwrap();let m=p["metadata"].as_str().unwrap().to_owned()+" ";p["metadata"]=Value::String(m);assert!(library::parse_packet(&serde_json::to_vec(&p).unwrap()).err().unwrap().contains("digest mismatch"));
 let mut p:Value=serde_json::from_slice(&bytes).unwrap();let mut b:Value=serde_json::from_str(p["body"].as_str().unwrap()).unwrap();b["ref"]=Value::String("Other 1".into());p["body"]=Value::String(b.to_string());assert!(library::parse_packet(&serde_json::to_vec(&p).unwrap()).err().unwrap().contains("identity mismatch"));
}
#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn nested_daf_and_commentary_ordinal_selection_use_actual_refs(){
 let p:Value=serde_json::from_slice(&packet(10)).unwrap();let m:Value=serde_json::from_str(p["metadata"].as_str().unwrap()).unwrap();let section=&m["sections"][p["section"].as_u64().unwrap() as usize];let address=section["address"].as_str().unwrap();assert!(address.contains(':')&&(address.ends_with('a')||address.ends_with('b')));
 let chapter=library::parse_packet(&packet(10)).unwrap();for v in &chapter.verses {assert!(v.reference.starts_with(section["ref"].as_str().unwrap()));}
 let comments=library::parse_packet(&packet(4)).unwrap();let expected=comments.verses[4].reference.clone();let r=Reader::new(comments,5,layout(412.,0),fonts()).unwrap();assert_eq!(r.selected,4);assert_eq!(r.current_reference(),expected);
}
#[test]
fn embedded_hebrew_translation_term_retains_its_direction(){
 for face in [1,5] {let s=fonts().shape("בראשית IN THE BEGINNING",face,18.,false).unwrap();let h=s.glyphs.iter().filter(|g|g.font==DEFAULT_HEBREW_FONT).collect::<Vec<_>>();assert!(h.len()>=6);assert!(h.windows(2).all(|w|w[0].cluster>w[1].cluster));assert_eq!(s.text,"בראשית IN THE BEGINNING");}
}

#[test]
#[ignore = "Needs private regression packets in READER_TEST_PACKETS_DIR"]
fn chosen_edition_slots_are_combined_by_verified_verse_reference() {
    let raw=String::from_utf8(packet(3)).unwrap();
    let original=library::parse_packet(raw.as_bytes()).unwrap();
    let packet_json:serde_json::Value=serde_json::from_str(&raw).unwrap();
    let source:serde_json::Value=serde_json::from_str(packet_json["body"].as_str().unwrap()).unwrap();
    let reference=source["ref"].as_str().unwrap();
    let mut request=serde_json::json!({"format":"edition-pair","book":original.entry.book,"section":5,"ref":reference,"he":raw,"en":raw});
    let combined=library::parse_packet(&serde_json::to_vec(&request).unwrap()).unwrap();
    assert_eq!(combined.entry.chapter,6);
    for (a,b) in original.verses.iter().zip(&combined.verses) {
        assert_eq!(a.reference,b.reference);
        assert_eq!(a.hebrew,b.hebrew);
        assert_eq!(a.display,b.display);
        assert_eq!(a.english,b.english);
    }
    request.as_object_mut().unwrap().remove("he");
    let english=library::parse_packet(&serde_json::to_vec(&request).unwrap()).unwrap();
    assert!(!english.verses.is_empty());
    assert!(english.verses.iter().all(|verse|verse.hebrew.is_empty()&&verse.english.is_some()));
    request["ref"]=serde_json::json!("Wrong chapter 999");
    assert!(library::parse_packet(&serde_json::to_vec(&request).unwrap()).is_err());
}
