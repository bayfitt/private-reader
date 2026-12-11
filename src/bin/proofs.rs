use reader_gpu::print::*;
use reader_gpu::*;
use std::{fs, path::PathBuf, sync::atomic::AtomicBool};
fn main() -> Result<()> {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or("out".into()));
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let temp = PathBuf::from(format!("/tmp/gpu02-proof-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let fonts = Fonts::load()?;
    let ch = parse_chapter(
        include_bytes!("../../tests/fixtures/proverbs-21.json"),
        entry("Proverbs", 21)?,
    )?;
    let source = temp.join("source.json");
    fs::write(&source, serde_json::to_vec(&ch.verses[12..23]).unwrap()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut receipts = vec![];
    for (name, width, height, landscape, right, serif) in [
        ("Private-Reader-0.2-Sample", 612., 792., false, false, false),
        ("sample-right-bound", 612., 792., false, true, true),
        ("sample-A4", 595.28, 841.89, false, false, true),
        ("sample-A5-landscape", 419.53, 595.28, true, true, false),
    ] {
        let mut s = Settings::default();
        s.width = width;
        s.height = height;
        s.landscape = landscape;
        s.right_bound = right;
        s.serif = serif;
        s.title = "Proverbs 21:13–23".into();
        let snap = paginate(&[source.clone()], s, &temp.join(name), &fonts, &cancel)?;
        let pages: Vec<usize> = (1..=snap.pages).collect();
        let pdf = pdf(&snap, &pages, &fonts, &cancel)?;
        fs::write(out.join(format!("{name}.pdf")), &pdf).unwrap();
        let mut metadata = vec![];
        for n in 1..=snap.pages {
            let p = read_page(&snap, n)?;
            metadata.push(serde_json::json!({"number":n,"left":p.left,"right":p.right,"size":p.size,"width":p.width,"height":p.height,"glyphs":p.text.iter().map(|p|p.shape.glyphs.len()).sum::<usize>(),"footer":p.text.iter().rev().take(3).map(|p|&p.shape.text).collect::<Vec<_>>()}));
        }
        if name == "Private-Reader-0.2-Sample" {
            let ns = if snap.pages > 2 {
                vec![2, snap.pages]
            } else {
                vec![2]
            };
            let subset = reader_gpu::print::pdf(&snap, &ns, &fonts, &cancel)?;
            fs::write(out.join("sample-subset-original-labels.pdf"), &subset).unwrap();
            fs::write(
                out.join("sample-layout-page1.json"),
                serde_json::to_vec_pretty(&read_page(&snap, 1)?).unwrap(),
            )
            .unwrap();
        }
        receipts.push(serde_json::json!({"file":format!("{name}.pdf"),"sha256":digest(&pdf),"pages":metadata,"settings":snap.settings}));
    }
    let width = 1080;
    let height = 2000;
    let egl = unsafe { gpu::Egl::create(None, width, height) }?;
    let mut gpu = gpu::Gpu::new()?;
    let mut renders = vec![];
    // Fill the real atlas until it reports capacity, then prove draw recovers
    // on the same GLES surface with just the current visible glyphs.
    let variants: std::collections::HashMap<String, String> =
        serde_json::from_str(include_str!("../../assets/variants.json")).unwrap();
    let mut forced_capacity = false;
    'fill: for word in variants.values() {
        for g in fonts.shape(word, 2, 180., false)?.glyphs {
            if let Err(e) = gpu.atlas.insert(&fonts, 2, g.gid, 180.) {
                assert!(e.starts_with("GPU atlas capacity reached"));
                forced_capacity = true;
                break 'fill;
            }
        }
    }
    assert!(forced_capacity);

    for (name, face, theme, cols, size) in [
        ("reader-proverbs-sans", 0, 0, [true; 3], 49.5),
        ("reader-proverbs-serif", 1, 1, [true; 3], 49.5),
        ("reader-red-two-columns", 0, 2, [false, true, true], 49.5),
        ("reader-unpaired-extreme", 1, 0, [true; 3], 140.),
    ] {
        let c = Layout {
            width: width as f32,
            height: height as f32,
            size,
            density: 2.75,
            face,
            trope: true,
            hebrew_font: 0,
            english_font: 1,
            columns: cols,
            theme,
        };
        let mut r = Reader::new(ch.clone(), 17, c, &fonts)?;
        let scene = r.scene(&fonts)?;
        if !renders.is_empty() {
            gpu.clear_atlas();
        }
        let vertices = gpu.draw(&scene, &fonts, width, height)?;
        let rgba = gpu.read_rgba(width, height)?;
        fs::write(out.join(format!("{name}.rgba")), rgba).unwrap();
        renders.push(serde_json::json!({"name":name,"visible":r.visible,"vertices":vertices}));
    }
    fs::write(
        out.join("pdf-layout-receipt.json"),
        serde_json::to_vec_pretty(&receipts).unwrap(),
    )
    .unwrap();
    fs::write(out.join("host-gpu-receipt.json"),serde_json::to_vec_pretty(&serde_json::json!({"scope":"host EGL GLES3, no device timing claim","renderer":gpu.renderer,"version":gpu.version,"width":width,"height":height,"atlas_capacity_recovery_exercised":forced_capacity,"renders":renders})).unwrap()).unwrap();
    drop(gpu);
    drop(egl);
    fs::remove_dir_all(temp).unwrap();
    Ok(())
}
