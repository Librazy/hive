//! Run `cargo run --example pinned --features pin-init` for both examples.

use hive::PinnedHive;
use std::future::Future;
use std::task::{Context, Poll, Waker};

async fn double(n: u32) -> u32 {
    n * 2
}

fn main() {
    let mut tasks = PinnedHive::new();
    let mut view = tasks.pinned_access();
    let mut task = view.insert(double(21));
    let cancelled = view.insert(double(9));
    view.erase(cancelled).unwrap();

    // This particular future completes on the first poll.
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(42));
    view.erase(task).unwrap();
    assert!(tasks.is_empty());

    #[cfg(feature = "pin-init")]
    self_reference();
}

#[cfg(feature = "pin-init")]
fn self_reference() {
    use pin_init::{init_from_closure, InitResult, PinUninit};
    use std::{convert::Infallible, marker::PhantomPinned, ptr};

    struct Node {
        address: *const Node,
        _pin: PhantomPinned,
    }

    impl Drop for Node {
        fn drop(&mut self) {
            assert!(ptr::eq(self, self.address));
        }
    }

    let mut nodes = PinnedHive::new();
    let init = init_from_closure(
        |mut slot: PinUninit<'_, Node>| -> InitResult<'_, Node, Infallible> {
            let address = slot.get_mut().as_mut_ptr();
            Ok(slot.init_with_value(Node {
                address,
                _pin: PhantomPinned,
            }))
        },
    );
    nodes.insert_pin_init(init).unwrap();
    nodes.reserve(512);
    let moved = nodes;
    let node = moved.iter_pin().next().unwrap();
    assert!(ptr::eq(node.get_ref(), node.address));
}
