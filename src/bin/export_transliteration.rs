use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let texts: Vec<String> = serde_json::from_str(&line?)?;
        let marks: Vec<_> = texts
            .iter()
            .map(|text| reader_gpu::project_transliteration(text))
            .collect();
        serde_json::to_writer(&mut output, &marks)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}
