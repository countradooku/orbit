//! A thread's files: its folder to browse (folders first, as the host
//! lists them), a search by name, and a file's text highlighted by its
//! language (NSH's `TextView`, parsed in Rust), or its image.

use nsh_base::{text_view, theme};
use nsh_core::prelude::*;
use orbit_mobile::{FileEntry, FileRead, FileView, code_block};

use crate::store::{Route, Store};
use crate::ui::caption;

fn size_label(size: u64) -> String {
    match size {
        0 => String::new(),
        s if s < 1024 => format!("{s} B"),
        s if s < 1024 * 1024 => format!("{:.1} KB", s as f64 / 1024.0),
        s => format!("{:.1} MB", s as f64 / (1024.0 * 1024.0)),
    }
}

/// Standard Base64, for a `data:` URI.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Folder `path` of `thread` (`""` is the thread's own).
pub fn folder_view(thread: u64, path: String) -> impl IntoElement {
    let store = Store::get();
    let entries = signal(None::<Vec<FileEntry>>);
    let error = signal(None::<String>);
    let query = signal(String::new());
    let found = signal(Vec::<FileEntry>::new());
    if let Some(core) = store.core() {
        let path = path.clone();
        spawn(async move {
            match core.list_dir(thread, path).await {
                Ok(list) => entries.set(Some(list)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    }
    // Searching by name, from the thread's folder.
    effect(move || {
        let q = query.get();
        if q.trim().is_empty() {
            found.set(Vec::new());
            return;
        }
        let Some(core) = store.core() else { return };
        spawn(async move {
            if let Ok(list) = core.find_files(thread, q.clone(), 50).await
                && query.with_untracked(|now| *now == q)
            {
                found.set(list);
            }
        });
    });
    let shown = move || if query.with(|q| q.trim().is_empty()) { entries.get().unwrap_or_default() } else { found.get() };
    view()
        .flex_1()
        .child(
            view().px_3().py_2().child(
                nsh_base::input()
                    .test_id("file-search")
                    .label("Find a file")
                    .placeholder("Find a file")
                    .value(move || query.get())
                    .on_change(move |t: &str| query.set(t.to_owned()))
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .px_3()
                    .py(px(8.0))
                    .rounded(move || theme().radius)
                    .border_1()
                    .border_color(move || theme().input)
                    .text_color(move || theme().foreground),
            ),
        )
        .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4()))
        .child(when(move || entries.with(Option::is_none) && error.with(Option::is_none), || caption("Reading the folder…").px_4()))
        .child(
            virtual_list(move || shown().len(), move |at| {
                dynamic(move || match shown().get(at.index()).cloned() {
                    Some(entry) => entry_row(thread, entry).into_element(),
                    None => view().into_element(),
                })
            })
            .keys(move || shown().iter().map(|e| e.path.clone()).collect::<Vec<_>>())
            .flex_1(),
        )
}

fn entry_row(thread: u64, entry: FileEntry) -> impl IntoElement {
    let store = Store::get();
    let label = if entry.is_dir { format!("{}/", entry.path) } else { entry.path.clone() };
    let name = if entry.is_dir { format!("{}/", entry.name) } else { entry.name.clone() };
    let path = entry.path.clone();
    let is_dir = entry.is_dir;
    view()
        .role(AccessibilityRole::Button)
        .label(label)
        .flex_row()
        .items_center()
        .gap_2()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(move || theme().border)
        .active(|s| s.opacity(0.7))
        .on_press(move || {
            store.push(if is_dir { Route::Files(thread, path.clone()) } else { Route::File(thread, path.clone()) });
        })
        .child(text(name).flex_1().text_size(px(15.0)).text_color(move || theme().foreground))
        .child(caption(SharedString::from(size_label(entry.size))))
}

/// A file of `thread`, read from the host.
pub fn file_view(thread: u64, path: String) -> impl IntoElement {
    let store = Store::get();
    let file = signal(None::<FileRead>);
    let error = signal(None::<String>);
    if let Some(core) = store.core() {
        spawn(async move {
            match core.read_file(thread, path).await {
                Ok(read) => file.set(Some(read)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    }
    view().flex_1().child(dynamic(move || {
        if let Some(message) = error.get() {
            return caption(SharedString::from(message)).p_4().into_element();
        }
        let Some(read) = file.get() else { return caption("Reading the file…").p_4().into_element() };
        match read.view {
            FileView::Text { text, language, truncated } => scroll()
                .flex_1()
                .child(
                    view()
                        .p_3()
                        .gap_2()
                        .child(truncated.then(|| caption(format!("Only the first {} shows.", size_label(orbit_mobile::MAX_FILE_BYTES as u64)))))
                        .child(text_view().markdown(Some(SharedString::from(code_block(&text, &language)))).text_color(move || theme().foreground)),
                )
                .into_element(),
            FileView::Image { mime, data } => {
                let uri = format!("data:{mime};base64,{}", base64(&data));
                view().flex_1().p_3().child(image(uri).flex_1()).into_element()
            }
            FileView::Binary => caption(format!("{} is not text ({}).", read.path, size_label(read.size))).p_4().into_element(),
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads_like_the_standard() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(size_label(2048), "2.0 KB");
    }
}
