//! PDFs written for tests (`buildSyntheticPdf` in `main/services/pdf-extract.test.ts`).

/// The `/ID` of every encrypted PDF here.
const FILE_ID: &str = "0123456789abcdef0123456789abcdef";

/// Objects, numbered from 1, in the order they are added.
#[derive(Debug, Clone)]
pub struct PdfWriter {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
    trailer: String,
}

impl Default for PdfWriter {
    fn default() -> Self {
        Self { bytes: b"%PDF-1.4\n%\xff\xff\xff\xff\n".to_vec(), offsets: Vec::new(), trailer: String::new() }
    }
}

impl PdfWriter {
    /// Adds an object and gives its number.
    pub fn object(&mut self, body: impl AsRef<[u8]>) -> usize {
        let number = self.offsets.len() + 1;
        self.offsets.push(self.bytes.len());
        self.bytes.extend(format!("{number} 0 obj\n").into_bytes());
        self.bytes.extend(body.as_ref());
        self.bytes.extend(b"\nendobj\n");
        number
    }

    /// Adds a stream whose dictionary has `entries` beside its length.
    pub fn stream(&mut self, entries: &str, data: &[u8]) -> usize {
        let mut body = format!("<< /Length {} {entries} >>\nstream\n", data.len()).into_bytes();
        body.extend(data);
        body.extend(b"\nendstream");
        self.object(body)
    }

    /// Adds entries to the trailer.
    pub fn trailer(&mut self, entries: &str) {
        self.trailer.push_str(entries);
    }

    /// The number the next object gets.
    #[must_use]
    pub fn next(&self) -> usize {
        self.offsets.len() + 1
    }

    /// The finished file; object 1 is its catalog.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        let table = self.bytes.len();
        let size = self.next();
        self.bytes.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").into_bytes());
        for offset in &self.offsets {
            self.bytes.extend(format!("{offset:010} 00000 n \n").into_bytes());
        }
        let trailer = &self.trailer;
        let end = format!("trailer\n<< /Size {size} /Root 1 0 R {trailer} >>\nstartxref\n{table}\n%%EOF\n");
        self.bytes.extend(end.into_bytes());
        self.bytes
    }
}

fn pages(texts: &[&str]) -> PdfWriter {
    let mut pdf = PdfWriter::default();
    pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (0..texts.len()).map(|index| format!("{} 0 R ", 5 + index * 2)).collect();
    pdf.object(format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", texts.len()));
    pdf.object("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for text in texts {
        let text = text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
        let content = if text.is_empty() {
            "q 100 0 0 100 0 0 cm Q\n".to_owned()
        } else {
            format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET\n")
        };
        let content = pdf.stream("", content.as_bytes());
        pdf.object(format!(
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /MediaBox [0 0 612 792] \
             /Contents {content} 0 R >>"
        ));
    }
    pdf
}

/// A PDF with one page per text. An empty text gives a page without words, like a scan.
#[must_use]
pub fn pdf(texts: &[&str]) -> Vec<u8> {
    pages(texts).finish()
}

/// The same with the encryption dictionary `entries`. Its pages stay readable; only the password
/// check sees that it is encrypted.
#[must_use]
pub fn encrypted_pdf(texts: &[&str], entries: &str) -> Vec<u8> {
    let mut pdf = pages(texts);
    let dictionary = pdf.object(format!("<< /Filter /Standard {entries} >>"));
    pdf.trailer(&format!("/Encrypt {dictionary} 0 R /ID [<{FILE_ID}> <{FILE_ID}>]"));
    pdf.finish()
}

/// A PDF that opens with a password only.
#[must_use]
pub fn locked_pdf(texts: &[&str]) -> Vec<u8> {
    let entries = format!("/V 2 /R 3 /Length 128 /P -4 /O <{}> /U <{}>", "aa".repeat(32), "bb".repeat(32));
    encrypted_pdf(texts, &entries)
}

/// A PDF that only limits printing and copying: the empty password opens it.
#[must_use]
pub fn permissions_only_pdf(texts: &[&str]) -> Vec<u8> {
    let entries = format!(
        "/V 2 /R 3 /Length 128 /P -4 /O <{}> /U <8859b0771e3e0bc33ed0138d42bb06a4{}>",
        "aa".repeat(32),
        "00".repeat(16)
    );
    encrypted_pdf(texts, &entries)
}
