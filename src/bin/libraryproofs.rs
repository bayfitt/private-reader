use reader_gpu::*;
use std::{fs,path::PathBuf};
fn main()->Result<()> {
 let out=PathBuf::from(std::env::args().nth(1).unwrap_or("out/full-library".into()));let fonts=Fonts::load()?;
 let (width,height)=(824,1784);let egl=unsafe{gpu::Egl::create(None,width,height)}?;let mut gpu=gpu::Gpu::new()?;let mut proofs=vec![];
 for (name,case,face,hidden) in [("reader-bavli-page-only",3,0,true),("reader-commentary-blank-latin",4,1,true),("reader-mishnah",2,0,false)] {
  let bytes=fs::read(out.join(format!("entry-{case}/packet.json"))).map_err(|e|e.to_string())?;let chapter=library::parse_packet(&bytes)?;
  let c=Layout{width:width as f32,height:height as f32,size:36.,density:2.,face,trope:true,hebrew_font:if face==0{0}else{4},english_font:if face==0{1}else{5},columns:[true;3],theme:0};let mut reader=Reader::new(chapter,1,c,&fonts)?;reader.viewport(0.,hidden);let scene=reader.scene(&fonts)?;gpu.clear_atlas();let vertices=gpu.draw(&scene,&fonts,width,height)?;fs::write(out.join(format!("{name}.rgba")),gpu.read_rgba(width,height)?).map_err(|e|e.to_string())?;proofs.push(serde_json::json!({"name":name,"visible":reader.visible,"vertices":vertices,"immersive":hidden}));
 }
 fs::write(out.join("host-reader-render.json"),serde_json::to_vec_pretty(&serde_json::json!({"width":width,"height":height,"renderer":gpu.renderer,"version":gpu.version,"scope":"Actual shared Reader and GLES draw on host pbuffer; no Android/device timing claim","renders":proofs})).unwrap()).unwrap();drop(gpu);drop(egl);Ok(())
}
