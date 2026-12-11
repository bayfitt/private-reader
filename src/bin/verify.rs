use reader_gpu::*;
use std::{env, fs, time::Instant};
fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    let base = args.get(1).ok_or("output prefix required")?;
    let t = Instant::now();
    let fonts = Fonts::load()?;
    let font_ms = t.elapsed().as_secs_f64() * 1000.;
    let chapter = parse_chapter(
        include_bytes!("../../tests/fixtures/genesis-1.json"),
        entry("Genesis", 1)?,
    )?;
    let egl = unsafe { gpu::Egl::create(None, 1080, 1600) }?;
    let mut gpu = gpu::Gpu::new()?;
    let mut results = Vec::new();
    for mode in [0, 1, 2] {
        let face = if mode == 1 { 1 } else { 0 };
        let c = Layout {
            width: 1080.,
            height: 1600.,
            size: 49.5,
            density: 2.75,
            face,
            trope: mode != 2,
            hebrew_font: 0,
            english_font: 1,
            columns: [true; 3],
            theme: 1,
        };
        let start = Instant::now();
        let mut reader = Reader::new(chapter.clone(), 3, c, &fonts)?;
        let scene = reader.scene(&fonts)?;
        let plan_ms = start.elapsed().as_secs_f64() * 1000.;
        let mut plans = Vec::new();
        for i in [2, 3] {
            let p = plan_verse(&chapter.verses[i], i, &fonts, c)?;
            plans.push(p)
        }
        let draw = Instant::now();
        let vertices = gpu.draw(&scene, &fonts, 1080, 1600)?;
        let rgba = gpu.read_rgba(1080, 1600)?;
        let draw_readback_ms = draw.elapsed().as_secs_f64() * 1000.;
        assert!(rgba.chunks(4).filter(|p| p[0] > 100 || p[1] > 100).count() > 2000);
        fs::write(format!("{base}-{}.rgba", mode), rgba).map_err(|e| e.to_string())?;
        fs::write(
            format!("{base}-{}.json", mode),
            serde_json::to_vec_pretty(&plans).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        results.push(serde_json::json!({"face":face,"mode":mode,"visible":reader.visible,"plan_ms":plan_ms,"draw_and_readback_ms":draw_readback_ms,"vertices":vertices,"atlas_glyphs":gpu.atlas.entries.len()}));
        gpu.clear_atlas();
    }
    println!(
        "{}",
        serde_json::json!({"backend":"host EGL/GLES3 pbuffer; not Android or phone evidence","renderer":gpu.renderer,"version":gpu.version,"font_init_ms":font_ms,"results":results})
    );
    drop(gpu);
    drop(egl);
    Ok(())
}
