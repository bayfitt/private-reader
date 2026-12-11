use reader_gpu::*;use std::{fs,path::PathBuf};
fn main()->Result<()> {
 let out=PathBuf::from("out/full-library");let fonts=Fonts::load()?;let (w,h)=(824,1784);let egl=unsafe{gpu::Egl::create(None,w,h)}?;let mut gpu=gpu::Gpu::new()?;let mut receipt=vec![];
 let base=parse_chapter(include_bytes!("../../tests/fixtures/proverbs-21.json"),entry("Proverbs",21)?)?;
 for (name,source,verse,_continuous,hf,spacing,theme,mask,scale) in [
  ("combined-proverbs-normal","Proverbs",17,false,0,1,0,[true;3],1.),
  ("combined-proverbs-red-ezra-compact","Proverbs",17,false,6,0,2,[true;3],1.),
  ("combined-continuous-red-ezra","Proverbs",14,true,6,1,2,[true;3],1.),
  ("combined-magnify-blue","Proverbs",17,false,6,2,3,[true;3],2.),
  ("combined-psalms-meteg","Psalms",7,false,6,0,0,[true,false,false],1.),
  ("combined-chronicles-stacked","II Chronicles",15,false,6,0,1,[true,false,false],1.),
  ("combined-missing-latin","missing",14,false,6,1,0,[true;3],1.),
  ("combined-commentary-inline","The Wars of God",1,true,6,1,0,[true;3],1.),
 ] {
  let mut chapter=if source=="Proverbs"||source=="missing"{base.clone()}else{library::parse_packet(&fs::read(out.join("combined-entry").join(format!("{}-packet.json",source.replace(' ',"-")))).map_err(|e|e.to_string())?)?};
  if source=="missing" {chapter.verses=chapter.verses[13..16].to_vec();let v=&mut chapter.verses[1];v.display.clear();v.plain.clear();v.unavailable=Some("synthetic missing-track regression only".into());}
  let mut c=Layout{width:w as f32,height:h as f32,size:36.,density:2.,face:0,trope:true,hebrew_font:hf,english_font:1,columns:mask,theme:theme.min(2)};
  if source=="Psalms"||source=="II Chronicles" {c.size=64.;}
  let selected=if chapter.entry.file.is_empty(){chapter.verses.iter().position(|v|v.reference.rsplit(':').next()==Some(&verse.to_string())).map(|n|n+1).unwrap_or(verse as usize) as u32}else{verse};
  let o=reading::Options{spacing,color:if theme==3{[0.,0.,1.]}else{[1.,0.,0.]},..Default::default()};let mut r=Reader::new_reading(chapter,selected,c,o,&fonts)?;r.viewport(0.,true);
  if source=="The Wars of God" {r.commentary=library::commentary(&r.chapter,&fs::read(out.join("combined-entry/commentary-all.json")).map_err(|e|e.to_string())?)?;}
  if !r.commentary.is_empty(){r.reflow(c,&fonts)?;}let doc=r.document.as_ref().unwrap();let geometry:Vec<_>=doc.items.iter().map(|i|(i.verse,i.track,i.placed.shape.text.clone(),i.placed.x,i.placed.baseline)).collect();
  fs::write(out.join(format!("{name}-document.json")),serde_json::to_vec(&serde_json::json!({"items":r.document.as_ref().unwrap().items.iter().map(|i|serde_json::json!({"verse":i.verse,"track":i.track,"placed":i.placed})).collect::<Vec<_>>(),"layout_width":c.width,"margin":c.margin()})).unwrap()).unwrap();
  if scale>1. {r.magnify(scale,350.,600.);}let scene=r.scene(&fonts)?;gpu.clear_atlas();let vertices=gpu.draw(&scene,&fonts,w,h)?;fs::write(out.join(format!("{name}.rgba")),gpu.read_rgba(w,h)?).map_err(|e|e.to_string())?;
  fs::write(out.join(format!("{name}-scene.json")),serde_json::to_vec(&serde_json::json!({"text":scene.text,"overlay":scene.overlay,"background":scene.background,"clip_top":scene.clip_top,"body_transform":scene.body_transform})).unwrap()).unwrap();
  receipt.push(serde_json::json!({"name":name,"source":source,"selected":r.current_reference(),"visible":r.visible,"glyph_vertices":vertices,"chapter_widths":r.document.as_ref().unwrap().widths,"local_widths":r.document.as_ref().unwrap().local_widths,"shared_baseline":r.document.as_ref().unwrap().baseline,"magnification":scale,"layout_geometry_sha256":digest(&serde_json::to_vec(&geometry).unwrap()),"commentary_entries":r.commentary.len()}));
 }
 fs::write(out.join("combined-host-render.json"),serde_json::to_vec_pretty(&serde_json::json!({"renderer":gpu.renderer,"version":gpu.version,"width":w,"height":h,"scope":"Actual shared reader and GLES pbuffer; host, not Android touch or timing","cases":receipt})).unwrap()).unwrap();drop(gpu);drop(egl);Ok(())
}
