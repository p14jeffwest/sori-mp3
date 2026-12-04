//! Small in-place sorts for the encoder's total orders (task E-57, T-160 candidate 2).
//!
//! Every sort in the default encoder path compares with a **total order that breaks ties**
//! (integers, or `(key, index)` pairs), so its result is unique: any correct sort gives the
//! same slice. `core`'s `sort_unstable*` is generic and monomorphised per element type and
//! closure (pattern-defeating quicksort + heapsort + small sorts, ≈ 10 KB of wasm for the
//! three types used); these two plain sorts are a few hundred bytes each.
//!
//! - [`insertion_by`]: medians and quantiles over a few dozen values at most.
//! - [`heapify_first`] + [`pop_first`]: the in-band zero lines of
//!   `rate::energy_match_lines` (up to one band's width), taken in order only as far as the
//!   caller needs them.
//!
//! `lt(a, b)` must be a strict total order ("`a` sorts before `b`"). With ties possible the
//! result would depend on the algorithm — callers must keep the tie-break.

/// Insertion sort, ascending by `lt`. O(n²): only for short slices.
pub(crate) fn insertion_by<T: Copy>(v: &mut [T], mut lt: impl FnMut(&T, &T) -> bool) {
    for i in 1..v.len() {
        let x = v[i];
        let mut j = i;
        while j > 0 && lt(&x, &v[j - 1]) {
            v[j] = v[j - 1];
            j -= 1;
        }
        v[j] = x;
    }
}

/// Arrange `v` as a binary heap whose root is the **first** element in `lt` order (O(n)),
/// for [`pop_first`].
pub(crate) fn heapify_first<T: Copy>(v: &mut [T], mut lt: impl FnMut(&T, &T) -> bool) {
    for root in (0..v.len() / 2).rev() {
        sift_down(v, root, v.len(), &mut lt);
    }
}

/// Take the first element (in `lt` order) out of the heap `v[..*n]` made by
/// [`heapify_first`] (`*n > 0`); `*n` shrinks by one. Popping all `n` gives the sorted
/// order; popping only the `k` the caller needs costs O(n + k log n) instead of a full sort.
pub(crate) fn pop_first<T: Copy>(
    v: &mut [T],
    n: &mut usize,
    mut lt: impl FnMut(&T, &T) -> bool,
) -> T {
    let x = v[0];
    *n -= 1;
    v[0] = v[*n];
    sift_down(v, 0, *n, &mut lt);
    x
}

/// Restore the heap property of `v[..end]` below `root` (the earlier element on top).
fn sift_down<T: Copy>(
    v: &mut [T],
    mut root: usize,
    end: usize,
    lt: &mut impl FnMut(&T, &T) -> bool,
) {
    loop {
        let mut child = 2 * root + 1;
        if child >= end {
            return;
        }
        if child + 1 < end && lt(&v[child + 1], &v[child]) {
            child += 1;
        }
        if !lt(&v[child], &v[root]) {
            return;
        }
        v.swap(root, child);
        root = child;
    }
}

#[cfg(test)]
mod tests {
    use super::{heapify_first, insertion_by, pop_first};

    fn heap_by<T: Copy>(v: &mut [T], mut lt: impl FnMut(&T, &T) -> bool) {
        heapify_first(v, &mut lt);
        let mut n = v.len();
        let mut out = alloc::vec::Vec::with_capacity(n);
        while n > 0 {
            out.push(pop_first(v, &mut n, &mut lt));
        }
        v.copy_from_slice(&out);
    }

    /// Deterministic pseudo-random values with many ties in the key.
    fn data(n: usize, seed: u32) -> alloc::vec::Vec<(i32, u16)> {
        let mut s = seed;
        (0..n)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                ((s >> 27) as i32 - 16, i as u16)
            })
            .collect()
    }

    #[test]
    fn both_match_core_sort_on_total_orders() {
        let lt = |a: &(i32, u16), b: &(i32, u16)| (b.0, a.1) < (a.0, b.1);
        for n in [0usize, 1, 2, 3, 7, 16, 33, 100, 576] {
            for seed in 0..8 {
                let d = data(n, seed);
                let mut want = d.clone();
                want.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
                let mut a = d.clone();
                insertion_by(&mut a, lt);
                let mut h = d.clone();
                heap_by(&mut h, lt);
                assert_eq!(a, want, "insertion n={n} seed={seed}");
                assert_eq!(h, want, "heap n={n} seed={seed}");
            }
        }
        let mut f: alloc::vec::Vec<(f32, usize)> = [0.5f32, -0.0, 0.0, 0.5, f32::MIN, 3.0]
            .iter()
            .copied()
            .zip(0..)
            .collect();
        let mut w = f.clone();
        w.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        insertion_by(&mut f, |a, b| {
            a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_lt()
        });
        assert_eq!(
            f.iter()
                .map(|p| (p.0.to_bits(), p.1))
                .collect::<alloc::vec::Vec<_>>(),
            w.iter()
                .map(|p| (p.0.to_bits(), p.1))
                .collect::<alloc::vec::Vec<_>>()
        );
    }
}
