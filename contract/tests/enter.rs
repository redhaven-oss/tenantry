//! The future of `enter`: its size, its auto traits, and scopes nested deep.

#![recursion_limit = "1024"]

use std::hint::black_box;
use std::mem::size_of_val;

use redhaven_tenant_contract::{Current, Id, current, enter};

/// The bytes that `enter` may add to the future of `work`. They hold the state and what the scope
/// needs to put it back. Measured on `x86_64`: 40 bytes. An `async fn` adds the size of `work`.
const SCOPE_BYTES: usize = 64;

/// Work whose future holds 16 KiB across an await, and isn't `Unpin`.
async fn large_work() -> usize {
    let buffer = [7_u8; 16 * 1024];
    tokio::task::yield_now().await;
    black_box(&buffer).len()
}

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

#[test]
fn enter_adds_only_the_scope_to_the_future_of_its_work() {
    let work = large_work();
    let work_bytes = size_of_val(&work);
    let entered = enter(tenant("acme"), large_work());
    let entered_bytes = size_of_val(&entered);
    drop(entered);
    drop(work);

    assert!(
        entered_bytes <= work_bytes + SCOPE_BYTES,
        "\nThe future of `enter` is {entered_bytes} bytes, for work of {work_bytes} bytes. It may \
         add {SCOPE_BYTES}. An `async fn` holds `work` as its argument, and again inside the \
         scope's future, so it doubles the size, and scopes nested inside each other overflow \
         the stack. Return the scope's future itself, with no `async` around it.\n",
    );
}

#[tokio::test]
#[expect(clippy::large_futures, reason = "the work is large on purpose")]
async fn the_future_of_enter_runs_its_work_in_the_scope() {
    let returned = enter(tenant("acme"), async {
        let buffer = [7_u8; 16 * 1024];
        tokio::task::yield_now().await;
        assert_eq!(current(), tenant("acme"));
        black_box(&buffer).len()
    })
    .await;

    assert_eq!(returned, 16 * 1024);
}

#[test]
fn send_work_gives_a_send_future() {
    fn is_send<T: Send>(_: &T) {}

    is_send(&enter(tenant("acme"), large_work()));
}

/// Wraps `$work` in `enter` 2 to the power of the count of `x`s, each scope inside the next.
macro_rules! nest {
    ($work:ident, $state:expr,) => {
        let $work = enter($state, $work);
    };
    ($work:ident, $state:expr, x $($rest:tt)*) => {
        nest!($work, $state, $($rest)*);
        nest!($work, $state, $($rest)*);
    };
}

const NESTED: usize = 256;

/// The stack of the thread that polls the nested scopes. Measured for 257 scopes on `x86_64`: 63 KiB
/// in a release build, and 2283 KiB in a debug build. Tokio's scope future drops its work with
/// `Pin::set(None)`. A debug build keeps that `None`, as large as the work, in each poll frame,
/// so the stack grows with the square of the depth there. A release build doesn't keep it.
const SMALL_STACK: usize = if cfg!(debug_assertions) {
    4 * 1024 * 1024
} else {
    256 * 1024
};

#[test]
fn scopes_nested_deep_run_on_a_small_stack() {
    let build = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            let work = async {
                tokio::task::yield_now().await;
                current()
            };
            nest!(work, tenant("inner"), x x x x x x x x);
            let work = enter(tenant("outer"), work);
            let bytes = size_of_val(&work);
            (work, bytes)
        })
        .expect("a thread that builds the scopes");
    let (nested, bytes) = build.join().expect("the scopes build");

    assert!(
        bytes <= (NESTED + 1) * SCOPE_BYTES,
        "\n{} nested scopes take {bytes} bytes. Each may take {SCOPE_BYTES}. An `async fn` \
         doubles the size at each scope. Return the scope's future itself from `enter`.\n",
        NESTED + 1,
    );
    let run = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("a runtime");
            runtime.block_on(nested)
        })
        .expect("a thread with a small stack");

    assert_eq!(run.join().expect("no stack overflow"), tenant("inner"));
}
