//! M70: functions that an optimised build puts into their callers, to be told by their own names and lines. The body of the thread is put into a
//! function of the standard library, as a test's body is put into `FnOnce::call_once`. Built twice, `-g` and `-g -C opt-level=3`. The tests find
//! the lines by the marker comments.

use std::hint::black_box;

#[derive(Clone, Copy)]
pub struct Account { total: u64, fee: u64 }

#[inline(always)]
fn charge(a: &mut Account, n: u64) {
    a.total = a.total.wrapping_sub(n.wrapping_mul(3)); // CHARGE
}

#[inline(always)]
fn keep(to: &mut Account, from: &Account) {
    *to = *from; // KEEP
}

fn main() {
    let thread = std::thread::spawn(|| {
        let mut a = Account { total: black_box(500), fee: black_box(3) };
        charge(black_box(&mut a), black_box(7)); // CALL
        let mut kept = Account { total: 0, fee: 0 };
        keep(black_box(&mut kept), black_box(&a)); // CALL KEEP
        println!("total at {:p} {:p}", &a.total, &kept.total);
        assert_eq!(black_box(&kept).total, 480); // ASSERT
    });
    thread.join().unwrap();
}
