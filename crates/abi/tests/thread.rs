//! The run queue on its own. The switch cannot be tested here, but the choice
//! of who runs next can, and that is where an off-by-one in a ring hides.

use abi::thread::{RunQueue, MAX_THREADS};

#[test]
fn the_boot_thread_is_the_only_one_ready_to_begin_with() {
    let queue = RunQueue::with_boot_thread();
    assert_eq!(queue.ready_count(), 1);
    assert!(queue.is_ready(0));
    assert_eq!(queue.current(), 0);
}

#[test]
fn an_empty_queue_has_no_next() {
    let queue = RunQueue::new();
    assert_eq!(queue.next(), None);
    assert_eq!(queue.ready_count(), 0);
}

#[test]
fn one_runnable_thread_is_handed_back_to_itself() {
    let mut queue = RunQueue::new();
    queue.add(3);
    queue.set_current(3);
    assert_eq!(queue.next(), Some(3));
}

#[test]
fn the_ring_wraps_past_the_last_slot() {
    let mut queue = RunQueue::new();
    queue.add(0);
    queue.add(2);
    queue.set_current(2);
    assert_eq!(queue.next(), Some(0));
    queue.set_current(0);
    assert_eq!(queue.next(), Some(2));
}

#[test]
fn a_finished_thread_is_skipped() {
    let mut queue = RunQueue::with_boot_thread();
    queue.add(1);
    queue.add(2);
    queue.remove(1);
    queue.set_current(0);
    assert_eq!(queue.next(), Some(2));
    assert_eq!(queue.ready_count(), 2);
}

#[test]
fn a_slot_outside_the_table_changes_nothing() {
    let mut queue = RunQueue::new();
    queue.add(MAX_THREADS);
    queue.remove(MAX_THREADS + 4);
    assert_eq!(queue.ready_count(), 0);
    assert!(!queue.is_ready(MAX_THREADS));
}
