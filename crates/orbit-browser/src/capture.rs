//! What a preview hands its owner for the composer: a picked element or a
//! captured image of the page.

use std::sync::Arc;

use url::Url;

/// What the pointer does over the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    /// It browses the page.
    #[default]
    None,
    /// The element under it is highlighted; a click picks it.
    Element,
    /// A drag selects a region to capture; a click takes the whole view.
    Region,
}

/// An element picked or pixels captured, from [`BrowserEvent::Captured`](crate::BrowserEvent::Captured).
#[derive(Clone, Debug, PartialEq)]
pub enum Capture {
    Element(PickedElement),
    Screenshot(Screenshot),
    /// A screen recording of the page, with the pointer drawn (Chrome).
    Recording(crate::Recording),
    /// Marks drawn over the page with a note (Chrome).
    Annotation(crate::Annotation),
}

/// An element of the page: how to find it, its markup and a picture of it.
#[derive(Clone, Debug, PartialEq)]
pub struct PickedElement {
    selector: String,
    html: String,
    tag: String,
    text: String,
    crop: Option<Arc<[u8]>>,
    url: Option<Url>,
}

impl PickedElement {
    pub(crate) fn new(selector: String, html: String, tag: String, text: String, crop: Option<Arc<[u8]>>) -> Self {
        Self { selector, html, tag, text, crop, url: None }
    }

    pub(crate) fn with_url(mut self, url: Option<Url>) -> Self {
        self.url = url;
        self
    }

    /// A CSS selector that finds the element: `#id`, or a short path of
    /// tags, classes and positions from the nearest unique ancestor.
    pub fn selector(&self) -> &str {
        &self.selector
    }

    /// The element's outer HTML, cut at a few thousand characters.
    pub fn html(&self) -> &str {
        &self.html
    }

    /// The element's tag name, lower case.
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The start of the element's visible text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// A PNG of the element's visible part, at the page's device scale.
    pub fn crop(&self) -> Option<&Arc<[u8]>> {
        self.crop.as_ref()
    }

    /// The address of the page it was picked from.
    pub fn url(&self) -> Option<&Url> {
        self.url.as_ref()
    }
}

/// A PNG of the page's view or of a region of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Screenshot {
    png: Arc<[u8]>,
    size: (u32, u32),
    url: Option<Url>,
}

impl Screenshot {
    pub(crate) fn new(png: Arc<[u8]>, size: (u32, u32)) -> Self {
        Self { png, size, url: None }
    }

    pub(crate) fn with_url(mut self, url: Option<Url>) -> Self {
        self.url = url;
        self
    }

    /// The PNG's bytes.
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    pub(crate) fn png_bytes(&self) -> Arc<[u8]> {
        self.png.clone()
    }

    /// Its size in device pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The address of the page it shows.
    pub fn url(&self) -> Option<&Url> {
        self.url.as_ref()
    }
}

impl Capture {
    /// The capture, labelled with the page it came from.
    pub(crate) fn with_url(self, url: Option<Url>) -> Self {
        match self {
            Capture::Element(element) => Capture::Element(element.with_url(url)),
            Capture::Screenshot(shot) => Capture::Screenshot(shot.with_url(url)),
            Capture::Recording(recording) => Capture::Recording(recording.with_url(url)),
            Capture::Annotation(annotation) => Capture::Annotation(annotation.with_url(url)),
        }
    }
}
