//! Storage: the entries a volume holds. Phase 1 has no filesystem, so the only
//! implementation is the mock, and the desktop says so on screen.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    Volume,
    Folder,
    File,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    pub detail: &'static str,
    pub kind: EntryKind,
}

pub trait StorageService {
    fn entries(&self) -> &'static [Entry];
    /// What this storage is, printed as the panel's subtitle.
    fn label(&self) -> &'static str;
}
