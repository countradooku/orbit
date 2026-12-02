//! A thread's files on the host: folders to browse, files to read (text
//! with its language for highlighting, images whole), and a search by
//! name, through the host's workspace commands (paths that leave the
//! thread's folder are refused there).

use orbit_proto::{Command, FileBody, Reply, ThreadId, WorkspaceCommand, WorkspaceReply, WorkspaceRoot};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// The most text the phone reads of one file.
pub const MAX_FILE_BYTES: u32 = 512 * 1024;

/// A file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    /// Relative to the thread's folder, `/`-separated.
    pub path: String,
    pub is_dir: bool,
    /// Bytes, for files (0 when unknown).
    pub size: u64,
}

/// What a file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileView {
    Text {
        text: String,
        /// The highlighter's name for its language (`rust`, `ts`), empty
        /// when unknown.
        language: String,
        /// Only the start was read.
        truncated: bool,
    },
    Image { mime: String, data: Vec<u8> },
    Binary,
}

/// A file as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRead {
    pub path: String,
    pub size: u64,
    pub view: FileView,
}

/// The language of `path` for the highlighter, from its name.
pub fn language_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match (name, ext.as_str()) {
        ("Makefile" | "makefile", _) => "makefile",
        ("Dockerfile", _) => "dockerfile",
        (_, "rs") => "rust",
        (_, "ts" | "tsx" | "mts" | "cts") => "typescript",
        (_, "js" | "jsx" | "mjs" | "cjs") => "javascript",
        (_, "py") => "python",
        (_, "go") => "go",
        (_, "rb") => "ruby",
        (_, "java") => "java",
        (_, "kt" | "kts") => "kotlin",
        (_, "swift") => "swift",
        (_, "c" | "h") => "c",
        (_, "cc" | "cpp" | "cxx" | "hpp" | "hh") => "cpp",
        (_, "cs") => "csharp",
        (_, "php") => "php",
        (_, "sh" | "bash" | "zsh") => "bash",
        (_, "json") => "json",
        (_, "toml") => "toml",
        (_, "yaml" | "yml") => "yaml",
        (_, "md" | "markdown") => "markdown",
        (_, "html" | "htm") => "html",
        (_, "css") => "css",
        (_, "scss") => "scss",
        (_, "sql") => "sql",
        (_, "xml") => "xml",
        (_, "lua") => "lua",
        _ => "",
    }
}

/// `text` as a fenced Markdown code block in `language`, the fence longer
/// than any run of backticks in it.
pub fn code_block(text: &str, language: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest.max(2) + 1);
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{language}\n{text}{newline}{fence}")
}

fn join(dir: &str, name: &str) -> String {
    let dir = dir.trim_end_matches('/');
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

impl OrbitCore {
    async fn workspace(&self, command: WorkspaceCommand) -> Result<WorkspaceReply, MobileError> {
        match self.inner.ask(Command::Workspace(command)).await? {
            Reply::Workspace(reply) => Ok(reply),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// The entries of folder `path` (`""` is the thread's folder), folders
    /// first.
    pub async fn list_dir(&self, thread: u64, path: String) -> Result<Vec<FileEntry>, MobileError> {
        let root = WorkspaceRoot::Thread(ThreadId(thread));
        match self.workspace(WorkspaceCommand::ListDir { root, path: path.clone() }).await? {
            WorkspaceReply::Dir(entries) => Ok(entries
                .into_iter()
                .map(|e| FileEntry { path: join(&path, &e.name), name: e.name, is_dir: e.is_dir, size: e.size })
                .collect()),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// Reads a file of the thread's folder.
    pub async fn read_file(&self, thread: u64, path: String) -> Result<FileRead, MobileError> {
        let root = WorkspaceRoot::Thread(ThreadId(thread));
        match self.workspace(WorkspaceCommand::ReadFile { root, path, max_bytes: MAX_FILE_BYTES }).await? {
            WorkspaceReply::File(file) => {
                let view = match file.body {
                    FileBody::Text { text, truncated, .. } => FileView::Text { language: language_of(&file.path).to_owned(), text, truncated },
                    FileBody::Image { mime, data } => FileView::Image { mime, data },
                    FileBody::Binary => FileView::Binary,
                };
                Ok(FileRead { path: file.path, size: file.size, view })
            }
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// Files and folders of the thread's folder whose path matches `query`
    /// (the desktop's @-mention search), at most `limit`.
    pub async fn find_files(&self, thread: u64, query: String, limit: u32) -> Result<Vec<FileEntry>, MobileError> {
        match self.inner.ask(Command::SearchFiles { thread: Some(ThreadId(thread)), project: None, query, limit }).await? {
            Reply::Files(matches) => Ok(matches
                .into_iter()
                .map(|m| {
                    let trimmed = m.path.trim_end_matches('/');
                    let name = trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned();
                    FileEntry { name, path: trimmed.to_owned(), is_dir: m.is_dir, size: 0 }
                })
                .collect()),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_come_from_names() {
        assert_eq!(language_of("src/main.rs"), "rust");
        assert_eq!(language_of("web/App.TSX"), "typescript");
        assert_eq!(language_of("Makefile"), "makefile");
        assert_eq!(language_of("notes"), "");
    }

    #[test]
    fn code_blocks_fence_past_the_backticks_inside() {
        assert_eq!(code_block("let a = 1;", "rust"), "```rust\nlet a = 1;\n```");
        assert_eq!(code_block("```md\n```\n", "markdown"), "````markdown\n```md\n```\n````");
    }
}
