//! PJL + PCL5e TIFF PackBits monochrome laser encoder, Floyd-Steinberg dithering,
//! PDF -> PGM rasterization (via `pdftoppm`), and pure-Rust Ferrite OS Test Page generator.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaperSize {
    Letter,
    A4,
    Legal,
}

impl PaperSize {
    pub fn from_str(s: &str) -> Self {
        let l = s.to_ascii_lowercase();
        if l.contains("a4") {
            Self::A4
        } else if l.contains("legal") {
            Self::Legal
        } else {
            Self::Letter
        }
    }

    pub fn pjl_name(self) -> &'static str {
        match self {
            Self::Letter => "LETTER",
            Self::A4 => "A4",
            Self::Legal => "LEGAL",
        }
    }

    pub fn pcl_code(self) -> u32 {
        match self {
            Self::Letter => 2,
            Self::Legal => 3,
            Self::A4 => 26,
        }
    }

    pub fn ipp_name(self) -> &'static str {
        match self {
            Self::Letter => "na_letter_8.5x11in",
            Self::A4 => "iso_a4_210x297mm",
            Self::Legal => "na_legal_8.5x14in",
        }
    }

    pub fn pixel_dims(self, dpi: u32) -> (usize, usize) {
        match self {
            Self::Letter => ((dpi * 85 / 10) as usize, (dpi * 11) as usize),
            Self::A4 => ((dpi * 827 / 100) as usize, (dpi * 1169 / 100) as usize),
            Self::Legal => ((dpi * 85 / 10) as usize, (dpi * 14) as usize),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplexMode {
    OneSided,
    LongEdge,
    ShortEdge,
}

impl DuplexMode {
    pub fn from_str(s: &str) -> Self {
        let l = s.to_ascii_lowercase();
        if l.contains("short") || l.contains("tumble") && !l.contains("notumble") {
            Self::ShortEdge
        } else if l.contains("long") || l.contains("notumble") || l.contains("two-sided") || l == "duplex" {
            Self::LongEdge
        } else {
            Self::OneSided
        }
    }

    pub fn ipp_name(self) -> &'static str {
        match self {
            Self::OneSided => "one-sided",
            Self::LongEdge => "two-sided-long-edge",
            Self::ShortEdge => "two-sided-short-edge",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PclOptions {
    pub dpi: u32,
    pub paper: PaperSize,
    pub duplex: DuplexMode,
    pub copies: u32,
}

/// A parsed 8-bit grayscale raster page (`0 = black`, `255 = white`).
pub struct GrayPage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Parse binary PGM (`P5`) produced by `pdftoppm -gray`.
pub fn parse_pgm(data: &[u8]) -> Result<GrayPage, String> {
    let mut i = 0usize;
    let skip_ws_comments = |idx: &mut usize| {
        while *idx < data.len() {
            let b = data[*idx];
            if b.is_ascii_whitespace() {
                *idx += 1;
            } else if b == b'#' {
                while *idx < data.len() && data[*idx] != b'\n' {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
    };
    let read_token = |idx: &mut usize| -> Option<String> {
        skip_ws_comments(idx);
        let start = *idx;
        while *idx < data.len() && !data[*idx].is_ascii_whitespace() && data[*idx] != b'#' {
            *idx += 1;
        }
        if *idx == start {
            None
        } else {
            Some(String::from_utf8_lossy(&data[start..*idx]).to_string())
        }
    };

    let magic = read_token(&mut i).ok_or("empty PGM")?;
    if magic != "P5" {
        return Err(format!("expected P5 PGM, got {magic}"));
    }
    let width: usize = read_token(&mut i)
        .and_then(|s| s.parse().ok())
        .ok_or("bad PGM width")?;
    let height: usize = read_token(&mut i)
        .and_then(|s| s.parse().ok())
        .ok_or("bad PGM height")?;
    let maxval: usize = read_token(&mut i)
        .and_then(|s| s.parse().ok())
        .ok_or("bad PGM maxval")?;
    if maxval != 255 {
        return Err(format!("unsupported PGM maxval {maxval}"));
    }
    // Exactly one whitespace byte after maxval before binary pixel payload
    if i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    let need = width.saturating_mul(height);
    if i + need > data.len() {
        return Err(format!("truncated PGM: need {need} bytes, have {}", data.len().saturating_sub(i)));
    }
    Ok(GrayPage {
        width,
        height,
        pixels: data[i..i + need].to_vec(),
    })
}

/// Convert an 8-bit grayscale page (0=black, 255=white) to packed 1-bit MSB-first
/// monochrome rows (1=black dot, 0=white) using Floyd-Steinberg error diffusion.
/// Pure black (<= 12) and pure white (>= 243) stay razor-sharp without speckling.
fn dither_to_1bit(page: &GrayPage) -> (usize, Vec<u8>) {
    let w = page.width;
    let h = page.height;
    let row_bytes = (w + 7) / 8;
    let mut out = vec![0u8; row_bytes * h];
    let mut err_cur = vec![0i32; w + 2];
    let mut err_nxt = vec![0i32; w + 2];

    for y in 0..h {
        err_nxt.fill(0);
        let src_row = &page.pixels[y * w..(y + 1) * w];
        let dst_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w {
            let orig = src_row[x];
            let (black, err) = if orig <= 12 {
                (true, 0)
            } else if orig >= 243 {
                (false, 0)
            } else {
                let v = (orig as i32 + (err_cur[x + 1] >> 4)).clamp(0, 255);
                if v < 128 {
                    (true, v)
                } else {
                    (false, v - 255)
                }
            };
            if black {
                dst_row[x >> 3] |= 0x80 >> (x & 7);
            }
            if err != 0 {
                err_cur[x + 2] += err * 7;
                err_nxt[x] += err * 3;
                err_nxt[x + 1] += err * 5;
                err_nxt[x + 2] += err;
            }
        }
        std::mem::swap(&mut err_cur, &mut err_nxt);
    }
    (row_bytes, out)
}

/// TIFF PackBits compression (PCL5e compression mode 2: `ESC *b2M`).
fn packbits_row(row: &[u8], dst: &mut Vec<u8>) {
    // Strip trailing zero bytes to keep PCL payload compact
    let mut len = row.len();
    while len > 0 && row[len - 1] == 0 {
        len -= 1;
    }
    let r = &row[..len];
    let mut i = 0usize;
    while i < r.len() {
        // Check for a run of >= 3 identical bytes
        let mut run = 1usize;
        while i + run < r.len() && run < 128 && r[i + run] == r[i] {
            run += 1;
        }
        if run >= 3 {
            dst.push((257 - run) as u8);
            dst.push(r[i]);
            i += run;
        } else {
            let start = i;
            let mut lit = 0usize;
            while i < r.len() && lit < 128 {
                if i + 2 < r.len() && r[i] == r[i + 1] && r[i] == r[i + 2] {
                    break;
                }
                i += 1;
                lit += 1;
            }
            dst.push((lit - 1) as u8);
            dst.extend_from_slice(&r[start..start + lit]);
        }
    }
}

/// Encode a sequence of grayscale raster pages into a complete PJL + PCL5e job stream
/// compatible with Brother HL-2270DW and all standard PCL5e/PCL6 laser printers.
pub fn encode_pcl5e(pages: &[GrayPage], opts: PclOptions) -> Vec<u8> {
    let dpi = if opts.dpi <= 300 { 300 } else { 600 };
    let copies = opts.copies.clamp(1, 99);
    let mut out = Vec::with_capacity(pages.len() * 65_536);

    // UEL + PJL header
    out.extend_from_slice(b"\x1b%-12345X@PJL JOB\r\n");
    out.extend_from_slice(format!("@PJL SET RESOLUTION={dpi}\r\n").as_bytes());
    out.extend_from_slice(format!("@PJL SET PAPER={}\r\n", opts.paper.pjl_name()).as_bytes());
    match opts.duplex {
        DuplexMode::OneSided => {
            out.extend_from_slice(b"@PJL SET DUPLEX=OFF\r\n");
        }
        DuplexMode::LongEdge => {
            out.extend_from_slice(b"@PJL SET DUPLEX=ON\r\n@PJL SET BINDING=LONGEDGE\r\n");
        }
        DuplexMode::ShortEdge => {
            out.extend_from_slice(b"@PJL SET DUPLEX=ON\r\n@PJL SET BINDING=SHORTEDGE\r\n");
        }
    }
    out.extend_from_slice(format!("@PJL SET COPIES={copies}\r\n").as_bytes());
    out.extend_from_slice(b"@PJL ENTER LANGUAGE=PCL\r\n");

    // PCL5e reset, paper size, simplex/duplex, copies, unit-of-measure, margins=0
    out.extend_from_slice(b"\x1bE");
    out.extend_from_slice(format!("\x1b&l{}A", opts.paper.pcl_code()).as_bytes());
    let pcl_duplex = match opts.duplex {
        DuplexMode::OneSided => 0,
        DuplexMode::LongEdge => 1,
        DuplexMode::ShortEdge => 2,
    };
    out.extend_from_slice(format!("\x1b&l{pcl_duplex}S").as_bytes());
    out.extend_from_slice(format!("\x1b&l{copies}X").as_bytes());
    out.extend_from_slice(format!("\x1b&u{dpi}D").as_bytes());
    out.extend_from_slice(b"\x1b&l0O"); // portrait
    out.extend_from_slice(b"\x1b&l0E"); // top margin 0
    out.extend_from_slice(b"\x1b*r0F"); // presentation mode: logical page

    let mut comp_row = Vec::with_capacity(1024);

    for page in pages {
        let (row_bytes, bits) = dither_to_1bit(page);
        out.extend_from_slice(format!("\x1b*t{dpi}R").as_bytes());
        out.extend_from_slice(format!("\x1b*r{}S", page.width).as_bytes());
        out.extend_from_slice(format!("\x1b*r{}T", page.height).as_bytes());
        out.extend_from_slice(b"\x1b*p0x0Y"); // cursor to (0, 0)
        out.extend_from_slice(b"\x1b*r1A");   // start raster graphics at current X
        out.extend_from_slice(b"\x1b*b2M");   // TIFF PackBits compression

        let mut blank_run = 0usize;
        for y in 0..page.height {
            let row = &bits[y * row_bytes..(y + 1) * row_bytes];
            if row.iter().all(|&b| b == 0) {
                blank_run += 1;
                continue;
            }
            if blank_run > 0 {
                out.extend_from_slice(format!("\x1b*b{blank_run}Y").as_bytes());
                blank_run = 0;
            }
            comp_row.clear();
            packbits_row(row, &mut comp_row);
            out.extend_from_slice(format!("\x1b*b{}W", comp_row.len()).as_bytes());
            out.extend_from_slice(&comp_row);
        }

        out.extend_from_slice(b"\x1b*rC"); // end raster graphics
        out.push(0x0c);                    // form feed
    }

    // Reset + UEL trailer
    out.extend_from_slice(b"\x1bE\x1b%-12345X@PJL EOJ\r\n\x1b%-12345X");
    out
}

/// Rasterize a PDF byte buffer into grayscale pages using `pdftoppm`.
pub fn rasterize_pdf(pdf_bytes: &[u8], dpi: u32, job_id: u32) -> Result<Vec<GrayPage>, String> {
    let dir = PathBuf::from(format!("/tmp/ferrite-print-job-{job_id}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir tmp: {e}"))?;
    let in_pdf = dir.join("input.pdf");
    let prefix = dir.join("page");
    fs::write(&in_pdf, pdf_bytes).map_err(|e| format!("write tmp pdf: {e}"))?;

    let status = Command::new("pdftoppm")
        .args([
            "-gray",
            "-r",
            &dpi.to_string(),
            in_pdf.to_str().unwrap_or(""),
            prefix.to_str().unwrap_or(""),
        ])
        .status()
        .map_err(|e| format!("failed to run pdftoppm: {e}"))?;

    if !status.success() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("pdftoppm exited with {status}"));
    }

    let mut page_files: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("readdir tmp: {e}"))?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.extension().and_then(|s| s.to_str()) == Some("pgm")
        })
        .collect();
    page_files.sort();

    let mut pages = Vec::with_capacity(page_files.len());
    for pf in &page_files {
        let data = fs::read(pf).map_err(|e| format!("read {}: {e}", pf.display()))?;
        pages.push(parse_pgm(&data)?);
    }
    let _ = fs::remove_dir_all(&dir);
    if pages.is_empty() {
        return Err("pdftoppm produced 0 pages".into());
    }
    Ok(pages)
}

/// Convert plain text into a clean PJL + PCL5e stream (built-in printer courier font).
pub fn encode_plain_text_pcl(text: &str, opts: PclOptions) -> Vec<u8> {
    let copies = opts.copies.clamp(1, 99);
    let mut out = Vec::with_capacity(text.len() + 256);
    out.extend_from_slice(b"\x1b%-12345X@PJL JOB\r\n");
    out.extend_from_slice(format!("@PJL SET PAPER={}\r\n", opts.paper.pjl_name()).as_bytes());
    out.extend_from_slice(format!("@PJL SET COPIES={copies}\r\n").as_bytes());
    out.extend_from_slice(b"@PJL ENTER LANGUAGE=PCL\r\n\x1bE");
    out.extend_from_slice(format!("\x1b&l{}A\x1b&l{copies}X\x1b&k2G", opts.paper.pcl_code()).as_bytes());
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(b"\x0c\x1bE\x1b%-12345X@PJL EOJ\r\n\x1b%-12345X");
    out
}

/// Generate a crisp built-in Ferrite OS Test Page (works for both PCL5e and IPP-PDF printers
/// by generating a valid single-page PDF that `rasterize_pdf` or IPP-PDF can consume directly!).
pub fn generate_test_page_pdf(printer_name: &str, model: &str, host: &str, dpi: u32, duplex: &str) -> Vec<u8> {
    let esc = |s: &str| -> String {
        let mut o = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '(' => o.push_str("\\("),
                ')' => o.push_str("\\)"),
                '\\' => o.push_str("\\\\"),
                c if c.is_ascii() && !c.is_ascii_control() => o.push(c),
                _ => o.push(' '),
            }
        }
        o
    };

    let content = format!(
        concat!(
            "q\n",
            "0.12 0.14 0.18 RG 1.5 w 42 42 528 708 re S\n",
            "0.08 0.09 0.13 rg 42 668 528 82 re f\n",
            "1 1 1 rg BT /F2 24 Tf 64 714 Td (Ferrite OS) Tj ET\n",
            "0.78 0.80 0.88 rg BT /F1 11 Tf 64 690 Td (Native Print Test Page  -  ferrite-printd) Tj ET\n",
            "0 0 0 rg\n",
            "BT /F2 13 Tf 64 636 Td (Printer Information) Tj ET\n",
            "0.75 G 0.7 w 64 628 m 548 628 l S\n",
            "0 0 0 rg\n",
            "BT /F1 11 Tf 64 606 Td (Queue:) Tj 120 0 Td ({name}) Tj ET\n",
            "BT /F1 11 Tf 64 586 Td (Model:) Tj 120 0 Td ({model}) Tj ET\n",
            "BT /F1 11 Tf 64 566 Td (Address:) Tj 120 0 Td ({host}) Tj ET\n",
            "BT /F1 11 Tf 64 546 Td (Resolution:) Tj 120 0 Td ({dpi} DPI) Tj ET\n",
            "BT /F1 11 Tf 64 526 Td (Duplex:) Tj 120 0 Td ({duplex}) Tj ET\n",
            "BT /F2 13 Tf 64 482 Td (Grayscale & Line Calibration) Tj ET\n",
            "0.75 G 0.7 w 64 474 m 548 474 l S\n",
            "0.00 g 64 420 56 38 re f\n",
            "0.15 g 124 420 56 38 re f\n",
            "0.30 g 184 420 56 38 re f\n",
            "0.45 g 244 420 56 38 re f\n",
            "0.60 g 304 420 56 38 re f\n",
            "0.75 g 364 420 56 38 re f\n",
            "0.90 g 424 420 56 38 re f\n",
            "0.98 g 484 420 64 38 re f\n",
            "0 G 0.5 w 64 420 484 38 re S\n",
            "0 G 0.25 w 64 385 m 548 385 l S\n",
            "0 G 0.50 w 64 375 m 548 375 l S\n",
            "0 G 1.00 w 64 363 m 548 363 l S\n",
            "0 G 2.00 w 64 348 m 548 348 l S\n",
            "0 0 0 rg\n",
            "BT /F1 10 Tf 64 316 Td (The quick brown fox jumps over the lazy dog. 0123456789) Tj ET\n",
            "BT /F1 8 Tf 64 298 Td (Small 8pt crisp text verification: ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz) Tj ET\n",
            "0.45 g BT /F1 9 Tf 64 64 Td (Generated natively by Ferrite OS ferrite-printd) Tj ET\n",
            "Q\n"
        ),
        name = esc(printer_name),
        model = esc(model),
        host = esc(host),
        dpi = dpi,
        duplex = esc(duplex),
    );

    let mut pdf = Vec::with_capacity(2048);
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; 7];

    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets[2] = pdf.len();
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    offsets[3] = pdf.len();
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>\nendobj\n",
    );

    offsets[4] = pdf.len();
    pdf.extend_from_slice(b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");

    offsets[5] = pdf.len();
    pdf.extend_from_slice(b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n");

    offsets[6] = pdf.len();
    pdf.extend_from_slice(format!("6 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
    pdf.extend_from_slice(content.as_bytes());
    pdf.extend_from_slice(b"endstream\nendobj\n");

    let xref_pos = pdf.len();
    pdf.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
    for off in &offsets[1..7] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// Helper to check whether `pdftoppm` is available on PATH.
pub fn has_pdftoppm() -> bool {
    Path::new("/usr/bin/pdftoppm").exists()
        || Command::new("pdftoppm")
            .arg("-v")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
}
