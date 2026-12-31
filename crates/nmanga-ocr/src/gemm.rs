//! The small bindings to `matrixmultiply`, which has the SIMD matrix multiplication kernels.
//!
//! This is the only unsafe code of the crate. Each call checks the lengths of the slices before it
//! hands their pointers to the crate.

use rayon::prelude::*;

/// A pointer to output that is shared by the column chunks. Each chunk writes its own columns,
/// which do not overlap, so the writes are safe to do at the same time.
#[derive(Clone, Copy)]
struct SendPtr(*mut f32);

// SAFETY: `gemm_columns_into` only hands it out for disjoint column ranges.
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

/// C = A * B, with row-major contiguous matrices.
pub fn gemm_into(m: usize, k: usize, n: usize, a: &[f32], b: &[f32], c: &mut [f32]) {
    assert!(a.len() >= m * k, "the first matrix is too short");
    assert!(b.len() >= k * n, "the second matrix is too short");
    assert!(c.len() >= m * n, "the output matrix is too short");
    if m == 0 || n == 0 {
        return;
    }
    if k == 0 {
        c[..m * n].fill(0.0);
        return;
    }
    // SAFETY: the lengths above cover the matrices, the slices do not overlap, and
    // matrixmultiply's row-major strides match the contiguous slices.
    unsafe {
        matrixmultiply::sgemm(
            m,
            k,
            n,
            1.0,
            a.as_ptr(),
            k as isize,
            1,
            b.as_ptr(),
            n as isize,
            1,
            0.0,
            c.as_mut_ptr(),
            n as isize,
            1,
        );
    }
}

/// Matrix multiplication split across the columns of the output, when it is large enough to use
/// more than one thread.
pub fn gemm_columns_into(m: usize, k: usize, n: usize, a: &[f32], b: &[f32], c: &mut [f32]) {
    let threads = rayon::current_num_threads();
    let work = m.saturating_mul(k).saturating_mul(n);
    if threads <= 1 || n < 8 || work < 400_000 {
        gemm_into(m, k, n, a, b, c);
        return;
    }
    assert!(a.len() >= m * k, "the first matrix is too short");
    assert!(b.len() >= k * n, "the second matrix is too short");
    assert!(c.len() >= m * n, "the output matrix is too short");
    let columns = n.div_ceil(threads).max(4);
    let chunks = n.div_ceil(columns);
    let c_ptr = SendPtr(c.as_mut_ptr());
    (0..chunks).into_par_iter().for_each(move |chunk| {
        let c_ptr = c_ptr;
        let start = chunk * columns;
        let count = columns.min(n - start);
        // SAFETY: the lengths were checked above. Each chunk writes columns `start..start + count`
        // of every row, so the writes of two chunks never touch the same element.
        unsafe {
            matrixmultiply::sgemm(
                m,
                k,
                count,
                1.0,
                a.as_ptr(),
                k as isize,
                1,
                b.as_ptr().add(start),
                n as isize,
                1,
                0.0,
                c_ptr.0.add(start),
                n as isize,
                1,
            );
        }
    });
}
