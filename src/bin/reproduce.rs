use reader_gpu::*;
fn main() {
    let f = Fonts::load().unwrap();
    let c = parse_chapter(
        include_bytes!("../../tests/fixtures/proverbs-21.json"),
        entry("Proverbs", 21).unwrap(),
    )
    .unwrap();
    for face in 0..2 {
        for size in [18., 22., 30., 48.] {
            let cfg = Layout {
                width: 412.,
                height: 780.,
                size,
                density: 1.,
                face,
                trope: true,
                hebrew_font: 0,
                english_font: 1,
                columns: [true; 3],
                theme: 1,
            };
            for i in 15..18 {
                let v = &c.verses[i];
                println!(
                    "{} face={} size={} H={} L={} unavailable={:?} result={:?}",
                    v.reference,
                    face,
                    size,
                    v.h_words.len(),
                    v.l_display.len(),
                    v.unavailable,
                    plan_verse(v, i, &f, cfg).map(|p| p.rows.len())
                );
                for (h, l) in v.h_words.iter().zip(&v.l_display) {
                    let hw = f.shape(h, 0, size, true).unwrap().width();
                    let lw = f.shape(l, cfg.font(), size, false).unwrap().width();
                    if hw > cfg.column() - 12. || lw > cfg.column() {
                        println!(
                            "  exceeds column {}: H {:?} {} L {:?} {}",
                            cfg.column(),
                            h,
                            hw,
                            l,
                            lw
                        );
                    }
                }
            }
        }
    }
}
