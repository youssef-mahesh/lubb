//! Host smoke test: the crate builds and links without a kernel.

#[test]
fn crate_links() {
    assert_eq!(lubb_memory::PAGE_SIZE, 4096);
    assert_eq!(lubb_memory::ENTRY_COUNT, 512);
}
