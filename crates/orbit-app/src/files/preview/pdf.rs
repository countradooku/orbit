//! PDF documents: parsed and rasterized by hayro on a worker thread of
//! their own, one page at a time as the reader scrolls to it.
//!
//! The worker owns the document; the view asks for a page at a scale and
//! gets BGRA pixels back. Password-protected documents open with their
//! password (RC4 and AES, as hayro supports).

use std::sync::Arc;
use std::sync::mpsc;

use futures::channel::oneshot;

/// Pages a document may have before the rest are left out.
pub const MAX_PAGES: usize = 2_000;

/// Why a document couldn't be opened.
#[derive(Debug, PartialEq, Eq)]
pub enum PdfError {
    /// Encrypted: the password is missing or wrong.
    Password { wrong: bool },
    Invalid(String),
}

/// One page drawn: BGRA pixels, `width` × `height`.
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

type Request = (usize, f32, oneshot::Sender<Option<RenderedPage>>);

/// An open document on its worker.
pub struct PdfDocument {
    requests: mpsc::Sender<Request>,
    /// Each page's size in points (1/72 inch), rotation applied.
    pub pages: Vec<(f32, f32)>,
}

impl PdfDocument {
    /// Opens `bytes` on a new worker thread. Blocks until it is parsed, so
    /// call it off the UI thread.
    pub fn open(bytes: Arc<[u8]>, password: Option<String>) -> Result<Self, PdfError> {
        let (opened_tx, opened_rx) = mpsc::channel::<Result<Vec<(f32, f32)>, PdfError>>();
        let (requests, inbox) = mpsc::channel::<Request>();
        std::thread::Builder::new()
            .name("orbit-pdf".into())
            .spawn(move || worker(bytes, password, opened_tx, inbox))
            .map_err(|e| PdfError::Invalid(e.to_string()))?;
        let pages = opened_rx.recv().map_err(|_| PdfError::Invalid("The PDF reader stopped.".into()))??;
        Ok(Self { requests, pages })
    }

    /// Draws page `index` at `scale` (pixels per point); `None` when the
    /// worker is gone or the page doesn't exist.
    pub fn render(&self, index: usize, scale: f32) -> oneshot::Receiver<Option<RenderedPage>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.requests.send((index, scale, tx));
        rx
    }
}

fn worker(
    bytes: Arc<[u8]>,
    password: Option<String>,
    opened: mpsc::Sender<Result<Vec<(f32, f32)>, PdfError>>,
    inbox: mpsc::Receiver<Request>,
) {
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};

    let data = Arc::new(bytes.to_vec());
    drop(bytes);
    let pdf = match Pdf::new_with_password(data, password.as_deref().unwrap_or("")) {
        Ok(pdf) => pdf,
        Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
            let _ = opened.send(Err(PdfError::Password { wrong: password.is_some() }));
            return;
        }
        Err(LoadPdfError::Decryption(e)) => {
            let _ = opened.send(Err(PdfError::Invalid(format!("Its encryption isn’t supported ({e:?})."))));
            return;
        }
        Err(LoadPdfError::Invalid) => {
            let _ = opened.send(Err(PdfError::Invalid("It isn’t a PDF Orbit can read.".into())));
            return;
        }
    };
    let pages = pdf.pages();
    let sizes: Vec<(f32, f32)> = pages.iter().take(MAX_PAGES).map(|p| p.render_dimensions()).collect();
    if opened.send(Ok(sizes)).is_err() {
        return;
    }
    let cache = hayro::RenderCache::new();
    let settings = InterpreterSettings::default();
    let render_settings = hayro::RenderSettings::default();
    while let Ok((index, scale, reply)) = inbox.recv() {
        if reply.is_canceled() {
            continue;
        }
        let Some(page) = pages.get(index) else {
            let _ = reply.send(None);
            continue;
        };
        let pixmap = hayro::render(
            page,
            &cache,
            &settings,
            &render_settings,
            &hayro::PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        // Opaque (a white page), so premultiplied RGBA is plain RGBA.
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let _ = reply.send(Some(RenderedPage { width, height, bgra }));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The smallest PDF with one blank US Letter page.
    pub(crate) fn one_page() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>",
        ];
        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (ix, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", ix + 1));
        }
        let xref = out.len();
        out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
        for offset in offsets {
            out.push_str(&format!("{offset:010} 00000 n \n"));
        }
        out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
        out.into_bytes()
    }

    #[test]
    fn pages_are_drawn_on_the_worker() {
        let doc = PdfDocument::open(one_page().into(), None).unwrap();
        assert_eq!(doc.pages, vec![(612.0, 792.0)]);
        let page = futures::executor::block_on(doc.render(0, 0.5)).unwrap().unwrap();
        assert_eq!((page.width, page.height), (306, 396));
        assert_eq!(&page.bgra[..4], &[255, 255, 255, 255], "a blank page is white");
        assert!(futures::executor::block_on(doc.render(5, 1.0)).unwrap().is_none());
        assert!(matches!(PdfDocument::open(b"%PDF-1.4 nothing".to_vec().into(), None), Err(PdfError::Invalid(_))));
    }
}
