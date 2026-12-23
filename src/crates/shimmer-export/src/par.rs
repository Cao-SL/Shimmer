//! 把一块数据按行分给多个线程。
pub fn parallel_rows<T: Send>(out: &mut [T], row_len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if row_len == 0 || out.is_empty() {
        return;
    }
    if out.len() < 1 << 15 || threads == 1 {
        return f(0, out);
    }
    let rows = (out.len() / row_len).div_ceil(threads);
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(rows * row_len).enumerate() {
            let f = &f;
            s.spawn(move || f(i * rows, part));
        }
    });
}
