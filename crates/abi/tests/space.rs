//! An address space and its refusals, on the host. The page tables are the
//! machine's copy of this; these are the same decisions, made where they can be
//! tested one at a time.

use abi::memory::Access;
use abi::space::{AddressSpace, SpaceError, MAX_MAPPINGS, PAGE};

#[test]
fn a_new_space_names_nothing() {
    let space = AddressSpace::new(3);
    assert_eq!(space.owner(), 3);
    assert!(space.is_empty());
    assert_eq!(space.lookup(0), None);
    assert_eq!(space.lookup(0x4000_0000), None);
    assert!(!space.may_write(0));
}

#[test]
fn a_mapping_names_the_object_behind_it_and_only_inside_it() {
    let mut space = AddressSpace::new(0);
    space.map(0x1000, 2, 7, Access::ReadWrite).expect("a mapping");
    assert_eq!(space.lookup(0x1000), Some((7, Access::ReadWrite)));
    assert_eq!(space.lookup(0x1FFF), Some((7, Access::ReadWrite)));
    // One byte past the end names nothing: this is the refusal that matters.
    assert_eq!(space.lookup(0x3000), None);
    assert_eq!(space.lookup(0x0FFF), None);
}

#[test]
fn a_read_only_mapping_refuses_a_write_and_a_read_write_one_does_not() {
    let mut space = AddressSpace::new(0);
    space.map(0x1000, 1, 1, Access::ReadOnly).expect("a mapping");
    space.map(0x2000, 1, 2, Access::ReadWrite).expect("a mapping");
    assert!(!space.may_write(0x1000));
    assert!(space.may_write(0x2000));
    // And an address that names nothing refuses both.
    assert!(!space.may_write(0x3000));
}

#[test]
fn two_objects_cannot_own_the_same_address() {
    let mut space = AddressSpace::new(0);
    space.map(0x1000, 4, 1, Access::ReadWrite).expect("a mapping");
    assert_eq!(space.map(0x3000, 2, 2, Access::ReadWrite), Err(SpaceError::Overlap));
    assert_eq!(space.map(0x0000, 2, 2, Access::ReadWrite), Err(SpaceError::Overlap));
    assert_eq!(space.map(0x5000, 2, 2, Access::ReadWrite), Ok(()));
    assert_eq!(space.count(), 2);
}

#[test]
fn a_base_off_a_page_boundary_is_refused() {
    let mut space = AddressSpace::new(0);
    assert_eq!(space.map(0x1001, 1, 1, Access::ReadWrite), Err(SpaceError::NotAligned));
    assert_eq!(space.map(0x1000, 0, 1, Access::ReadWrite), Err(SpaceError::NotAligned));
    assert_eq!(space.unmap(0x1001, 1), Err(SpaceError::NotAligned));
}

#[test]
fn unmapping_something_that_is_not_there_is_refused() {
    let mut space = AddressSpace::new(0);
    space.map(0x1000, 2, 1, Access::ReadWrite).expect("a mapping");
    // Half a mapping is not a mapping.
    assert_eq!(space.unmap(0x1000, 1), Err(SpaceError::Unmapped));
    assert_eq!(space.unmap(0x9000, 1), Err(SpaceError::Unmapped));
    assert_eq!(space.unmap(0x1000, 2), Ok(()));
    assert_eq!(space.lookup(0x1000), None);
    assert!(space.is_empty());
}

#[test]
fn a_full_table_refuses_rather_than_overwriting() {
    let mut space = AddressSpace::new(0);
    for index in 0..MAX_MAPPINGS {
        let base = (index as u64 + 1) * PAGE;
        assert_eq!(space.map(base, 1, index, Access::ReadWrite), Ok(()));
    }
    assert_eq!(space.map(0x9000_0000, 1, 99, Access::ReadWrite), Err(SpaceError::NoRoom));
    assert_eq!(space.count(), MAX_MAPPINGS);
    // Every mapping still names what it named before the refusal.
    for index in 0..MAX_MAPPINGS {
        let base = (index as u64 + 1) * PAGE;
        assert_eq!(space.lookup(base), Some((index, Access::ReadWrite)));
    }
}

#[test]
fn two_spaces_name_their_own_addresses() {
    // The property the whole thing exists for: the same address in two spaces
    // is two different answers, and neither space can see the other's.
    let mut first = AddressSpace::new(0);
    let second = AddressSpace::new(1);
    first.map(0x4000, 1, 11, Access::ReadWrite).expect("a mapping");
    assert_eq!(first.lookup(0x4000), Some((11, Access::ReadWrite)));
    assert_eq!(second.lookup(0x4000), None);
    assert!(!second.may_write(0x4000));
}
