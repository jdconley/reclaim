//! A minimal ordered parallel map over scoped threads. Workers pull the next index from a shared
//! counter, so one slow item (a huge repository) never holds up a pre-assigned chunk of others.

use std::sync::atomic::{AtomicUsize, Ordering};

pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

/// Apply `f` to every item using up to `threads` threads, returning results in input order.
/// A panic in `f` is propagated: losing a result silently would hide a candidate from the user.
pub fn map<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let workers = threads.clamp(1, items.len().max(1));
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            return local;
                        };
                        local.push((index, f(item)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| match handle.join() {
                Ok(local) => local,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order_and_handles_edge_sizes() {
        let items: Vec<usize> = (0..100).collect();
        let expected: Vec<usize> = items.iter().map(|n| n * 2).collect();
        assert_eq!(map(&items, 8, |n| n * 2), expected);
        assert_eq!(map(&items, 0, |n| n * 2), expected);
        assert!(map(&[] as &[usize], 4, |n| *n).is_empty());
    }
}
