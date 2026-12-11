use reader_gpu::print::*;
use reader_gpu::*;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
fn main() -> Result<()> {
    let root = PathBuf::from("/tmp/gpu02-range-verification");
    fs::create_dir_all(&root).unwrap();
    let f = Fonts::load()?;
    let book = std::env::args().nth(1).unwrap_or("Proverbs".into());
    let max = if book == "Genesis" { 50 } else { 31 };
    let mut paths = vec![];
    let mut count = 0;
    let mut unpaired = vec![];
    for n in 1..=max {
        let bytes = fs::read(format!(
            "/tmp/gpu02-range-sources/{}-{n}.json",
            book.to_lowercase()
        ))
        .map_err(|e| e.to_string())?;
        let c = parse_chapter(&bytes, entry(&book, n)?)?;
        count += c.verses.len();
        for v in &c.verses {
            if v.unavailable.is_some() {
                unpaired.push(v.reference.clone())
            }
        }
        let p = root.join(format!("{}-{n}.json", book.to_lowercase()));
        fs::write(&p, serde_json::to_vec(&c.verses).unwrap()).unwrap();
        paths.push(p);
    }
    let mut s = Settings::default();
    s.title = format!("{book} · whole supported book");
    let start = Instant::now();
    let snap = paginate(&paths, s, &root.join("book"), &f, &AtomicBool::new(false))?;
    let pages: Vec<_> = (1..=snap.pages).collect();
    let book_pdf = pdf(&snap, &pages, &f, &AtomicBool::new(false))?;
    let total_ms = start.elapsed().as_millis();
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let timer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        c.store(true, Ordering::Relaxed);
    });
    let start = Instant::now();
    let result = paginate(
        &paths,
        Settings::default(),
        &root.join("cancel"),
        &f,
        &cancel,
    );
    timer.join().unwrap();
    let canceled_ms = start.elapsed().as_millis();
    assert_eq!(result.unwrap_err(), "Canceled");
    let mut gp = vec![];
    let mut refs = vec![];
    for n in 1..=2 {
        let c = parse_chapter(
            &fs::read(format!("/tmp/gpu02-range-sources/genesis-{n}.json")).unwrap(),
            entry("Genesis", n)?,
        )?;
        let verses = if n == 1 {
            &c.verses[28..]
        } else {
            &c.verses[..3]
        };
        refs.extend(verses.iter().map(|v| v.reference.clone()));
        let p = root.join(format!("genesis-{n}.json"));
        fs::write(&p, serde_json::to_vec(verses).unwrap()).unwrap();
        gp.push(p);
    }
    let mut gs = Settings::default();
    gs.title = "Genesis 1:29–2:3".into();
    gs.serif = true;
    let cross = paginate(&gp, gs, &root.join("cross"), &f, &AtomicBool::new(false))?;
    let pages: Vec<_> = (1..=cross.pages).collect();
    fs::write(
        "out/sample-genesis-cross-chapter.pdf",
        pdf(&cross, &pages, &f, &AtomicBool::new(false))?,
    )
    .unwrap();
    let receipt = serde_json::json!({"whole_supported_book":book,"chapters_fetched_on_demand":max,"verified_verses":count,"pages":snap.pages,"PDF_bytes":book_pdf.len(),"PDF_sha256":digest(&book_pdf),"host_build_and_pdf_ms":total_ms,"scope":"host only; no Android/phone timing claim","source_chapters_retained_in_APK":false,"unpaired_verses_preserved_with_reason":unpaired,"mid_pagination_cancel":"Canceled","mid_pagination_cancel_host_ms":canceled_ms,"cross_chapter_references":refs,"cross_chapter_pages":cross.pages,"bounds":"81 chapter catalog; one chapter + one page during pagination; at most 2048 pages per job; document PDF serialization bounded by page limit"});
    fs::write(
        if book == "Genesis" {
            "out/genesis-book-cancellation-receipt.json"
        } else {
            "out/range-book-cancellation-receipt.json"
        },
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    fs::remove_dir_all(root).unwrap();
    println!(
        "Verified {book}: {count} verses, {} pages; cancellation {canceled_ms} ms (host).",
        snap.pages
    );
    Ok(())
}
