//! Vectorizes PNG pictures and draws each at the given scales, to look at the result:
//! `cargo run --release -p bfe-vectorize --example vectorize -- OUT_DIR SCALE[,SCALE...] IN.png...`
//! writes `OUT_DIR/<name>-x<scale>.png` and prints the time each step took.

use std::time::Instant;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, scales, inputs @ ..] = args.as_slice() else {
        return Err("usage: vectorize OUT_DIR SCALE[,SCALE...] IN.png...".into());
    };
    let scales: Vec<f64> = scales
        .split(',')
        .map(|s| s.parse::<f64>().map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    for input in inputs {
        let decoder = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(input).map_err(|e| e.to_string())?,
        ));
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("size")?];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let rgba: Vec<u8> = match info.color_type {
            png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
            png::ColorType::Rgb => buf[..info.buffer_size()]
                .chunks(3)
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            other => return Err(format!("{input}: {other:?} not handled")),
        };
        let began = Instant::now();
        let vectors = bfe_vectorize::vectorize(&bfe_vectorize::Picture {
            width: info.width,
            height: info.height,
            rgba: &rgba,
        })
        .map_err(|e| format!("{input}: {e:?}"))?;
        let took = began.elapsed().as_secs_f64() * 1000.;
        let name = std::path::Path::new(input)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("out");
        print!(
            "{name} {}x{}: {} bands, {} segments, digest {:08x}, vectorized in {took:.2} ms;",
            info.width,
            info.height,
            vectors.layers.len(),
            vectors.segments(),
            bfe_vectorize::digest(&vectors.to_bytes())
        );
        for scale in &scales {
            let (w, h) = (
                (f64::from(info.width) * scale).round() as u32,
                (f64::from(info.height) * scale).round() as u32,
            );
            let began = Instant::now();
            let drawn = bfe_vectorize::render(&vectors, w, h);
            print!(
                " {w}x{h} drawn in {:.2} ms",
                began.elapsed().as_secs_f64() * 1000.
            );
            let path = format!("{out}/{name}-x{scale}.png");
            let mut encoder = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?),
                w,
                h,
            );
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut wr| wr.write_image_data(&drawn))
                .map_err(|e| e.to_string())?;
        }
        println!();
    }
    Ok(())
}
