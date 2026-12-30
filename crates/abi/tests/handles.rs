//! The handle table on its own. The objects it names live in the kernel and
//! cannot be reached from here, but the authority to name one is a pure data
//! structure, and this is where an off-by-one in a handle number shows up
//! instead of in a boot log.

use abi::ipc::{HandleTable, Rights, HANDLES_PER_PROCESS};

#[test]
fn a_new_table_holds_nothing_and_issues_no_zero() {
    let table = HandleTable::new();
    assert!(table.is_empty());
    assert_eq!(table.count(), 0);
    assert_eq!(table.first(), None);
    assert_eq!(table.resolve(0), None);
}

#[test]
fn insert_names_the_object_it_was_given() {
    let mut table = HandleTable::new();
    let handle = table.insert(3, Rights::READ).expect("a free slot");
    assert_eq!(handle, 1);
    assert_eq!(table.resolve(handle), Some(3));
    assert_eq!(table.count(), 1);
    assert_eq!(table.first(), Some(1));
}

#[test]
fn handles_are_handed_out_from_the_bottom() {
    let mut table = HandleTable::new();
    assert_eq!(table.insert(10, Rights::READ), Some(1));
    assert_eq!(table.insert(11, Rights::READ), Some(2));
    assert_eq!(table.insert(12, Rights::READ), Some(3));
    assert_eq!(table.resolve(1), Some(10));
    assert_eq!(table.resolve(2), Some(11));
    assert_eq!(table.resolve(3), Some(12));
}

#[test]
fn a_closed_handle_stops_resolving_and_its_slot_comes_back() {
    let mut table = HandleTable::new();
    let first = table.insert(10, Rights::READ).expect("a free slot");
    table.insert(11, Rights::READ).expect("a free slot");
    assert_eq!(table.remove(first), Some(10));
    assert_eq!(table.resolve(first), None);
    assert_eq!(table.count(), 1);
    // The lowest free slot, so the slot the program just gave up is the one it
    // gets back. Anything that loops over open and close depends on it.
    let reused = table.insert(12, Rights::READ).expect("a free slot");
    assert_eq!(reused & 0b1111, first & 0b1111, "the same slot");
    assert_ne!(reused, first, "and a different handle");
    assert_eq!(table.resolve(reused), Some(12));
}

#[test]
fn a_stale_handle_does_not_reach_the_object_that_took_its_slot() {
    // The defect the generation exists to prevent: a program keeps a handle it
    // closed, the kernel hands the slot to a new object, and the old number
    // starts naming something the program was never given.
    let mut table = HandleTable::new();
    let stale = table.insert(10, Rights::READ).expect("a free slot");
    table.remove(stale);
    let fresh = table.insert(99, Rights::ALL).expect("a free slot");
    assert_eq!(table.resolve(stale), None, "the closed handle names nothing");
    assert_eq!(table.rights(stale), None);
    assert_eq!(table.resolve(fresh), Some(99));
    // And the stale handle cannot remove the new one either.
    assert_eq!(table.remove(stale), None);
    assert_eq!(table.resolve(fresh), Some(99));
}

#[test]
fn a_generation_is_per_slot_and_survives_many_reuses() {
    let mut table = HandleTable::new();
    let mut previous = table.insert(1, Rights::READ).expect("a free slot");
    for object in 2..40 {
        assert_eq!(table.remove(previous), Some(object - 1));
        let next = table.insert(object, Rights::READ).expect("a free slot");
        assert_ne!(next, previous, "every reuse is a new number");
        assert_eq!(table.resolve(previous), None);
        assert_eq!(table.resolve(next), Some(object));
        previous = next;
    }
}

#[test]
fn zero_and_out_of_range_handles_name_nothing() {
    let mut table = HandleTable::new();
    table.insert(10, Rights::READ).expect("a free slot");
    assert_eq!(table.resolve(0), None);
    assert_eq!(table.resolve(HANDLES_PER_PROCESS as u32 + 1), None);
    assert_eq!(table.resolve(u32::MAX), None);
    assert_eq!(table.remove(0), None);
    assert_eq!(table.remove(HANDLES_PER_PROCESS as u32 + 1), None);
    assert_eq!(table.count(), 1);
}

#[test]
fn a_full_table_refuses_rather_than_overwrites() {
    let mut table = HandleTable::new();
    for object in 0..HANDLES_PER_PROCESS {
        assert_eq!(table.insert(object, Rights::READ), Some(object as u32 + 1));
    }
    assert_eq!(table.insert(99, Rights::READ), None);
    assert_eq!(table.count(), HANDLES_PER_PROCESS);
    // Every handle still names what it named before the refusal.
    for object in 0..HANDLES_PER_PROCESS {
        assert_eq!(table.resolve(object as u32 + 1), Some(object));
    }
}

#[test]
fn a_handle_carries_its_rights_and_permits_only_those() {
    let mut table = HandleTable::new();
    let read_only = table
        .insert(5, Rights::READ.union(Rights::TRANSFER))
        .expect("a free slot");
    assert_eq!(
        table.rights(read_only),
        Some(Rights::READ.union(Rights::TRANSFER))
    );
    assert!(table.permits(read_only, Rights::READ));
    assert!(table.permits(read_only, Rights::TRANSFER));
    assert!(table.permits(read_only, Rights::READ.union(Rights::TRANSFER)));
    assert!(!table.permits(read_only, Rights::WRITE));
    assert!(!table.permits(read_only, Rights::READ.union(Rights::WRITE)));
    // Asking for nothing is always allowed, so "no extra right" is a call and
    // not a branch at every site.
    assert!(table.permits(read_only, Rights::NONE));
}

#[test]
fn rights_are_a_set_with_an_intersection_for_attenuation() {
    let held = Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER);
    let wanted = Rights::WRITE.union(Rights::TRANSFER).union(Rights::CONTROL);
    let granted = held.intersect(wanted);
    assert_eq!(granted, Rights::WRITE.union(Rights::TRANSFER));
    // A sender can never pass on a right it does not hold.
    assert!(!granted.contains(Rights::CONTROL));
    assert!(held.contains(Rights::READ));
    assert!(!Rights::NONE.contains(Rights::READ));
    assert!(Rights::ALL.contains(Rights::CONTROL));
    assert!(Rights::NONE.is_empty());
}

#[test]
fn closing_one_process_handle_leaves_the_other_holding_its_own() {
    // The property that makes the table per process rather than per thread: the
    // same number in two tables names two different things, and neither table
    // can reach into the other.
    let mut first = HandleTable::new();
    let mut second = HandleTable::new();
    let first_handle = first.insert(7, Rights::READ).expect("a free slot");
    let second_handle = second.insert(9, Rights::READ).expect("a free slot");
    assert_eq!(first_handle, second_handle);
    assert_eq!(first.resolve(second_handle), Some(7));
    assert_eq!(second.resolve(first_handle), Some(9));

    assert_eq!(first.remove(first_handle), Some(7));
    assert_eq!(first.resolve(first_handle), None);
    assert_eq!(second.resolve(second_handle), Some(9));
    assert_eq!(second.count(), 1);
}

#[test]
fn a_thread_that_closed_a_handle_has_closed_it_for_its_process() {
    // One table, two users of it, which is what two threads in one process are.
    // There is no per-thread copy to keep the second one working.
    let mut table = HandleTable::new();
    let handle = table.insert(4, Rights::READ).expect("a free slot");
    let seen_by_the_other_thread = table.resolve(handle);
    assert_eq!(seen_by_the_other_thread, Some(4));
    table.remove(handle).expect("the handle it holds");
    assert_eq!(table.resolve(handle), None);
}
