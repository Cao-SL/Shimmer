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

/// 每一项单独算，连续的几项给同一个线程。适合项数少、每项都不小的情形。
pub fn parallel_each<T: Send>(items: &mut [T], f: impl Fn(usize, &mut T) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let each = items.len().div_ceil(threads).max(1);
    let run = |start: usize, part: &mut [T]| part.iter_mut().enumerate().for_each(|(i, t)| f(start + i, t));
    if items.len() <= each {
        return run(0, items);
    }
    std::thread::scope(|s| {
        for (i, part) in items.chunks_mut(each).enumerate() {
            let run = &run;
            s.spawn(move || run(i * each, part));
        }
    });
}
