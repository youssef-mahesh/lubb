//! A memory object and the right to it, on the host. The mapping is not here:
//! it needs an address space, and the permission decision does not.

use abi::memory::{Access, MemoryObject, MAX_FRAMES};

#[test]
fn an_object_names_the_frames_it_was_given_in_order() {
    let mut object = MemoryObject::new();
    assert!(object.is_empty());
    assert!(object.add(0x1000));
    assert!(object.add(0x2000));
    assert_eq!(object.frames(), &[0x1000, 0x2000]);
    assert_eq!(object.len(), 2);
}

#[test]
fn a_full_object_refuses_a_frame_rather_than_dropping_it() {
    let mut object = MemoryObject::new();
    for frame in 0..MAX_FRAMES as u64 {
        assert!(object.add(frame));
    }
    assert!(!object.add(0xDEAD));
    assert_eq!(object.len(), MAX_FRAMES);
    assert_eq!(object.frames()[0], 0);
    assert_eq!(object.frames()[MAX_FRAMES - 1], MAX_FRAMES as u64 - 1);
}

#[test]
fn a_read_only_grant_may_not_write() {
    let mut object = MemoryObject::new();
    object.add(0x1000);
    let grant = object.grant(Access::ReadOnly);
    assert!(!grant.may_write());
    assert_eq!(grant.access(), Access::ReadOnly);
}

#[test]
fn a_writable_grant_may_write_and_may_be_narrowed() {
    let mut object = MemoryObject::new();
    object.add(0x1000);
    let grant = object.grant(Access::ReadWrite);
    assert!(grant.may_write());
    let narrowed = grant.narrow(Access::ReadOnly).expect("a narrower right");
    assert!(!narrowed.may_write());
    // Narrowing to the same right is not a widening.
    assert!(grant.narrow(Access::ReadWrite).is_some());
}

#[test]
fn a_narrowed_grant_cannot_be_widened_back() {
    // The refusal that makes this a capability and not a permission check: the
    // holder of a read-only right has no way to get a writable one back.
    let mut object = MemoryObject::new();
    object.add(0x1000);
    let read_only = object.grant(Access::ReadOnly);
    assert_eq!(read_only.narrow(Access::ReadWrite), None);
    assert!(!read_only.may_write());
}

#[test]
fn two_objects_naming_the_same_frame_are_still_two_objects() {
    // Nothing is shared by the object itself: the same physical frame can be
    // named twice, and each name carries its own right.
    let mut first = MemoryObject::new();
    let mut second = MemoryObject::new();
    first.add(0x4000);
    second.add(0x4000);
    let writable = first.grant(Access::ReadWrite);
    let read_only = second.grant(Access::ReadOnly);
    assert!(writable.may_write());
    assert!(!read_only.may_write());
    assert_eq!(first.frames(), second.frames());
}
